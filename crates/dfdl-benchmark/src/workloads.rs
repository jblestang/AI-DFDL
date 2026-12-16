//! Multi-workload benchmark suite and structural footprint profiler for Gate Q & Gate E.
//!
//! Covers six representative DFDL workload archetypes:
//! - W1: Fixed binary sequence (`fakeTDL` 64B Track)
//! - W2: Repeated fields (`fakeTDLFile` 192B + 64x `xs:unsignedInt` fixed binary array)
//! - W3: Delimited text records (20-field CSV row)
//! - W4: Dynamic expressions (`occursCount`, explicit expression length, `inputValueCalc`)
//! - W5: Speculative `xs:choice` backtracking (4 branches, discriminators, array of 4 choices)
//! - W6: Forward-dependent `dfdl:outputValueCalc` unparse suspension (`contentLength`)

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// Global flag enabling heap allocation counting in the binary `#[global_allocator]`.
pub static ALLOC_TRACKING: AtomicBool = AtomicBool::new(false);
/// Cumulative allocation call count observed while [`ALLOC_TRACKING`] is enabled.
pub static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
/// Cumulative allocated byte count observed while [`ALLOC_TRACKING`] is enabled.
pub static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);

/// Executes `f` while measuring heap allocation count and allocated byte volume.
pub fn with_alloc_tracking<F, R>(f: F) -> (R, u64, u64)
where
    F: FnOnce() -> R,
{
    ALLOC_COUNT.store(0, Ordering::SeqCst);
    ALLOC_BYTES.store(0, Ordering::SeqCst);
    ALLOC_TRACKING.store(true, Ordering::SeqCst);
    let out = f();
    ALLOC_TRACKING.store(false, Ordering::SeqCst);
    let count = ALLOC_COUNT.load(Ordering::Relaxed);
    let bytes = ALLOC_BYTES.load(Ordering::Relaxed);
    (out, count, bytes)
}

use dfdl_core::error::DFDLResult;
use dfdl_core::expr::properties::{PropertyBinding, PropertyStore};
use dfdl_core::infoset::tree::InfosetDocument;
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::{IndexedValueStore, ParserEngine, UnparserEngine};
use dfdl_core::schema::ir::{CompiledSchema, CompiledTerm, ResolvedProperties};
use dfdl_core::schema::semantic::{CompiledExprEntry, SemanticSchema, SemanticTerm, TermExprPlan};
use dfdl_schema::SchemaCompiler;

use crate::{benchmark_fallible_op, compile_faketdl_schema, data, BenchmarkResult};

const W2B_ARRAY_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" binaryNumberRep="binary"
                   alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                   lengthUnits="bytes" lengthKind="implicit" encoding="US-ASCII"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Array64">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="item" type="xs:unsignedInt" minOccurs="64" maxOccurs="64"
                    dfdl:occursCountKind="fixed"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

const W3_DELIMITED_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" encoding="UTF-8" lengthKind="delimited"
                   textNumberRep="standard" alignment="1" alignmentUnits="bytes"
                   leadingSkip="0" trailingSkip="0" textTrimKind="none"
                   initiatedContent="no" escapeSchemeRef=""/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="CsvRow">
    <xs:complexType>
      <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix"
                   dfdl:separatorSuppressionPolicy="never" dfdl:terminator="%NL;">
        <xs:element name="f01" type="xs:string"/><xs:element name="f02" type="xs:int"/>
        <xs:element name="f03" type="xs:string"/><xs:element name="f04" type="xs:int"/>
        <xs:element name="f05" type="xs:string"/><xs:element name="f06" type="xs:int"/>
        <xs:element name="f07" type="xs:string"/><xs:element name="f08" type="xs:int"/>
        <xs:element name="f09" type="xs:string"/><xs:element name="f10" type="xs:int"/>
        <xs:element name="f11" type="xs:string"/><xs:element name="f12" type="xs:int"/>
        <xs:element name="f13" type="xs:string"/><xs:element name="f14" type="xs:int"/>
        <xs:element name="f15" type="xs:string"/><xs:element name="f16" type="xs:int"/>
        <xs:element name="f17" type="xs:string"/><xs:element name="f18" type="xs:int"/>
        <xs:element name="f19" type="xs:string"/><xs:element name="f20" type="xs:int"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

const W4_DYNAMIC_EXPR_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" binaryNumberRep="binary"
                   alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                   lengthUnits="bytes" lengthKind="implicit" encoding="US-ASCII"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="DynMsg">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="len" type="xs:unsignedByte"/>
        <xs:element name="cnt" type="xs:unsignedByte"/>
        <xs:element name="doubleCnt" type="xs:int"
                    dfdl:inputValueCalc="{ xs:int(../cnt) * 2 }"/>
        <xs:element name="payload" type="xs:string"
                    dfdl:lengthKind="explicit" dfdl:length="{ ../len }"
                    minOccurs="0" maxOccurs="16"
                    dfdl:occursCountKind="expression" dfdl:occursCount="{ ../cnt }"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

const W5_CHOICE_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" binaryNumberRep="binary"
                   alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                   lengthUnits="bytes" lengthKind="implicit" encoding="US-ASCII"
                   initiatedContent="no"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="ChoiceBatch">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="item" minOccurs="4" maxOccurs="4" dfdl:occursCountKind="fixed">
          <xs:complexType>
            <xs:choice>
              <xs:element name="b1" type="xs:unsignedInt">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                  <dfdl:discriminator test="{ . eq 1 }"/>
                </xs:appinfo></xs:annotation>
              </xs:element>
              <xs:element name="b2" type="xs:unsignedInt">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                  <dfdl:discriminator test="{ . eq 2 }"/>
                </xs:appinfo></xs:annotation>
              </xs:element>
              <xs:element name="b3" type="xs:unsignedInt">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                  <dfdl:discriminator test="{ . eq 3 }"/>
                </xs:appinfo></xs:annotation>
              </xs:element>
              <xs:element name="b4" type="xs:unsignedInt">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                  <dfdl:discriminator test="{ . eq 4 }"/>
                </xs:appinfo></xs:annotation>
              </xs:element>
            </xs:choice>
          </xs:complexType>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

const W6_FORWARD_OVC_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" binaryNumberRep="binary"
                   alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                   lengthUnits="bytes" lengthKind="implicit" encoding="UTF-8"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="FramedPacket">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="bodyLen" type="xs:unsignedInt"
                    dfdl:outputValueCalc="{ dfdl:contentLength(../body, 'bytes') }"/>
        <xs:element name="body">
          <xs:complexType>
            <xs:sequence>
              <xs:element name="a" type="xs:unsignedInt"/>
              <xs:element name="b" type="xs:unsignedShort"/>
              <xs:element name="msg" type="xs:string"
                          dfdl:lengthKind="delimited" dfdl:terminator=";"
                          dfdl:encoding="UTF-8"/>
            </xs:sequence>
          </xs:complexType>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

/// Exact `core::mem::size_of` readings for core schema and runtime types.
#[derive(Debug, Clone, Copy)]
pub struct TypeSizeSnapshot {
    /// Name of the Rust type.
    pub name: &'static str,
    /// Size in bytes via `core::mem::size_of`.
    pub bytes: usize,
}

/// Structural sharing and arena counts for a compiled schema.
#[derive(Debug, Clone)]
pub struct SchemaFootprintSummary {
    /// Workload label.
    pub label: &'static str,
    /// Number of compiled IR terms.
    pub term_count: usize,
    /// Number of compiled expressions in `expr_inventory`.
    pub expr_inventory_len: usize,
    /// Distinct shared `Arc<ResolvedProperties>` pointers across `terms`.
    pub unique_props_arcs: usize,
}

/// Complete compiled workload fixture (schema + canonical binary payload + parsed infoset).
pub struct CompiledWorkload {
    /// Short identifier (e.g. `"W1 Fixed Binary"`).
    pub label: &'static str,
    /// Schema compilation duration in milliseconds.
    pub compile_ms: f64,
    /// Compiled immutable schema.
    pub schema: CompiledSchema,
    /// Canonical wire bytes for parse/roundtrip benchmarking.
    pub input: Vec<u8>,
    /// Pre-parsed infoset document for unparse benchmarking.
    pub doc: InfosetDocument,
}

fn parse_bytes_mode(
    schema: &CompiledSchema,
    bytes: &[u8],
    force_general: bool,
) -> DFDLResult<(InfosetDocument, (usize, usize))> {
    let source = SliceByteSource::new(bytes);
    let mut reader = BitReader::new(
        source,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine = ParserEngine::new(schema, &mut reader).with_force_general_exec(force_general);
    let doc = engine.parse_document()?;
    let stats = engine.fused_sequence_stats();
    Ok((doc, stats))
}

fn unparse_doc_mode(
    schema: &CompiledSchema,
    doc: &InfosetDocument,
    force_general: bool,
) -> DFDLResult<(Vec<u8>, (usize, usize))> {
    let sink = VecByteSink::with_capacity(128);
    let mut writer = BitWriter::new(
        sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine =
        UnparserEngine::new(schema, &mut writer).with_force_general_exec(force_general);
    engine.unparse_document(doc)?;
    let stats = engine.fused_sequence_stats();
    Ok((writer.into_sink().into_vec(), stats))
}

fn parse_bytes(schema: &CompiledSchema, bytes: &[u8]) -> DFDLResult<InfosetDocument> {
    parse_bytes_mode(schema, bytes, false).map(|(doc, _)| doc)
}

fn unparse_doc(schema: &CompiledSchema, doc: &InfosetDocument) -> DFDLResult<Vec<u8>> {
    unparse_doc_mode(schema, doc, false).map(|(bytes, _)| bytes)
}

fn build_w2b_payload() -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    for idx in 0u32..64 {
        out.extend_from_slice(&idx.saturating_add(1000).to_be_bytes());
    }
    out
}

fn build_w3_payload() -> Vec<u8> {
    b"alpha,1,bravo,2,charlie,3,delta,4,echo,5,foxtrot,6,golf,7,hotel,8,india,9,juliet,10\n"
        .to_vec()
}

fn build_w4_payload() -> Vec<u8> {
    let mut out = Vec::with_capacity(34);
    out.push(4); // len = 4
    out.push(8); // cnt = 8
    for i in 0u8..8 {
        out.push(b'A'.saturating_add(i));
        out.extend_from_slice(b"XYZ");
    }
    out
}

fn build_w5_payload() -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    for _ in 0..4 {
        // Branch 4 triggers 3 failed speculative discriminators + match on b4.
        out.extend_from_slice(&4u32.to_be_bytes());
    }
    out
}

fn build_w6_payload() -> Vec<u8> {
    let msg = b"FORWARD_OVC_PAYLOAD_WITH_DELIMITER;";
    let body_len = 4u32.saturating_add(2).saturating_add(msg.len() as u32);
    let mut out = Vec::with_capacity(4usize.saturating_add(body_len as usize));
    out.extend_from_slice(&body_len.to_be_bytes());
    out.extend_from_slice(&0x1122_3344u32.to_be_bytes());
    out.extend_from_slice(&0x5566u16.to_be_bytes());
    out.extend_from_slice(msg);
    out
}

/// Returns `size_of` measurements for key HIR, SIR, and runtime types.
#[must_use]
pub fn collect_type_sizes() -> Vec<TypeSizeSnapshot> {
    vec![
        TypeSizeSnapshot {
            name: "CompiledSchema",
            bytes: core::mem::size_of::<CompiledSchema>(),
        },
        TypeSizeSnapshot {
            name: "CompiledTerm",
            bytes: core::mem::size_of::<CompiledTerm>(),
        },
        TypeSizeSnapshot {
            name: "ResolvedProperties",
            bytes: core::mem::size_of::<ResolvedProperties>(),
        },
        TypeSizeSnapshot {
            name: "SemanticSchema",
            bytes: core::mem::size_of::<SemanticSchema>(),
        },
        TypeSizeSnapshot {
            name: "SemanticTerm",
            bytes: core::mem::size_of::<SemanticTerm>(),
        },
        TypeSizeSnapshot {
            name: "TermExprPlan",
            bytes: core::mem::size_of::<TermExprPlan>(),
        },
        TypeSizeSnapshot {
            name: "CompiledExprEntry",
            bytes: core::mem::size_of::<CompiledExprEntry>(),
        },
        TypeSizeSnapshot {
            name: "PropertyStore",
            bytes: core::mem::size_of::<PropertyStore>(),
        },
        TypeSizeSnapshot {
            name: "PropertyBinding",
            bytes: core::mem::size_of::<PropertyBinding>(),
        },
        TypeSizeSnapshot {
            name: "IndexedValueStore",
            bytes: core::mem::size_of::<IndexedValueStore>(),
        },
    ]
}

/// Computes term count, expression count, and `Arc<ResolvedProperties>` deduplication ratio.
#[must_use]
pub fn summarize_schema_footprint(
    label: &'static str,
    schema: &CompiledSchema,
) -> SchemaFootprintSummary {
    let mut unique_ptrs = BTreeSet::new();
    for term in schema.terms() {
        unique_ptrs.insert(Arc::as_ptr(&term.properties) as usize);
    }
    SchemaFootprintSummary {
        label,
        term_count: schema.terms().len(),
        expr_inventory_len: schema.expr_inventory().len(),
        unique_props_arcs: unique_ptrs.len(),
    }
}

enum WorkloadSource {
    FakeTdl(&'static str),
    Xsd(&'static str),
}

/// Builds and validates all W1–W6 benchmark workloads.
///
/// # Errors
/// Returns an error string if schema compilation, initial parse, or unparse sanity check fails.
pub fn build_all_workloads() -> Result<Vec<CompiledWorkload>, String> {
    let compiler = SchemaCompiler::new();
    let specs: [(&'static str, WorkloadSource, Vec<u8>); 7] = [
        (
            "W1 Fixed Binary (64B Track)",
            WorkloadSource::FakeTdl("fakeTDL"),
            data::TEST_MSG_01_DAT.to_vec(),
        ),
        (
            "W2a Repeated Multi-Msg (192B)",
            WorkloadSource::FakeTdl("fakeTDLFile"),
            data::TEST_FILE_01_DAT.to_vec(),
        ),
        (
            "W2b Repeated uint32x64 (256B)",
            WorkloadSource::Xsd(W2B_ARRAY_XSD),
            build_w2b_payload(),
        ),
        (
            "W3 Delimited Text CSV (85B)",
            WorkloadSource::Xsd(W3_DELIMITED_XSD),
            build_w3_payload(),
        ),
        (
            "W4 Dynamic Expr Msg (34B)",
            WorkloadSource::Xsd(W4_DYNAMIC_EXPR_XSD),
            build_w4_payload(),
        ),
        (
            "W5 Speculative Choice (16B)",
            WorkloadSource::Xsd(W5_CHOICE_XSD),
            build_w5_payload(),
        ),
        (
            "W6 Forward OVC Unparse (45B)",
            WorkloadSource::Xsd(W6_FORWARD_OVC_XSD),
            build_w6_payload(),
        ),
    ];

    let mut out = Vec::with_capacity(specs.len());
    for (label, src, input) in specs {
        let t0 = Instant::now();
        let schema = match src {
            WorkloadSource::FakeTdl(root) => {
                compile_faketdl_schema(root).map_err(|e| format!("{label} compile failed: {e}"))?
            }
            WorkloadSource::Xsd(xsd) => compiler
                .compile_str(xsd)
                .map_err(|e| format!("{label} compile failed: {e}"))?,
        };
        let compile_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let doc = parse_bytes(&schema, &input).map_err(|e| format!("{label} parse failed: {e}"))?;
        let roundtrip =
            unparse_doc(&schema, &doc).map_err(|e| format!("{label} unparse failed: {e}"))?;
        if roundtrip != input {
            return Err(format!(
                "{label} roundtrip byte mismatch: expected {} bytes, got {} bytes",
                input.len(),
                roundtrip.len()
            ));
        }
        out.push(CompiledWorkload {
            label,
            compile_ms,
            schema,
            input,
            doc,
        });
    }
    Ok(out)
}

struct ControlledComparisonRow {
    name: String,
    gen_mean: std::time::Duration,
    fused_mean: std::time::Duration,
    speedup: f64,
    gen_allocs: u64,
    fused_allocs: u64,
    fused_bytes: u64,
    hits: usize,
    fallbacks: usize,
}

/// Runs Gate Q/E qualification (footprint tables, compile times, W1–W6 throughput,
/// and controlled General vs Fused + heap allocation telemetry) and prints report.
///
/// # Errors
/// Returns an error message if any workload fails compilation, roundtrip verification, or timing.
pub fn run_qualification(warmup: usize, iterations: usize) -> Result<(), String> {
    println!("=== Gate Q — Core Memory Footprint & Multi-Workload Baseline ===");
    println!("\n[1/4] Type sizes (bytes):");
    println!("+-------------------------+-------+");
    println!("| Type                    | Bytes |");
    println!("+-------------------------+-------+");
    for row in collect_type_sizes() {
        println!("| {:<23} | {:>5} |", row.name, row.bytes);
    }
    println!("+-------------------------+-------+");

    let workloads = build_all_workloads()?;
    println!("\n[2/4] Compiled schema footprint, compile time & Arc<ResolvedProperties> sharing:");
    println!("+--------------------------------+-------+----------+------------+------------+");
    println!("| Workload                       | Terms | ExprInv  | UniqueArcs | Compile ms |");
    println!("+--------------------------------+-------+----------+------------+------------+");
    for w in &workloads {
        let s = summarize_schema_footprint(w.label, &w.schema);
        println!(
            "| {:<30} | {:>5} | {:>8} | {:>10} | {:>10.2} |",
            s.label, s.term_count, s.expr_inventory_len, s.unique_props_arcs, w.compile_ms
        );
    }
    println!("+--------------------------------+-------+----------+------------+------------+");

    println!("\n[3/4] Multi-workload latency & throughput ({warmup} warmup, {iterations} iters):");
    let mut results: Vec<BenchmarkResult> = Vec::with_capacity(workloads.len().saturating_mul(2));
    for w in &workloads {
        let parse_name = format!("Parse: {}", w.label);
        let unparse_name = format!("Unparse: {}", w.label);
        let b_parse = benchmark_fallible_op(
            &parse_name,
            w.input.len(),
            warmup,
            iterations,
            || parse_bytes(&w.schema, &w.input),
        )?;
        let b_unparse = benchmark_fallible_op(
            &unparse_name,
            w.input.len(),
            warmup,
            iterations,
            || unparse_doc(&w.schema, &w.doc),
        )?;
        results.push(b_parse);
        results.push(b_unparse);
    }
    print!("{}", format_wide_benchmark_table(&results));

    println!(
        "\n[4/4] Controlled General (force_general=true) vs Fused (force_general=false) & Allocation Telemetry:"
    );
    let mut cmp_rows: Vec<ControlledComparisonRow> =
        Vec::with_capacity(workloads.len().saturating_mul(2));
    for w in &workloads {
        let parse_name = format!("Parse: {}", w.label);
        let b_parse_gen = benchmark_fallible_op(
            &parse_name,
            w.input.len(),
            warmup,
            iterations,
            || parse_bytes_mode(&w.schema, &w.input, true).map(|(d, _)| d),
        )?;
        let b_parse_fused = benchmark_fallible_op(
            &parse_name,
            w.input.len(),
            warmup,
            iterations,
            || parse_bytes_mode(&w.schema, &w.input, false).map(|(d, _)| d),
        )?;
        let (p_gen_res, p_gen_allocs, _) =
            with_alloc_tracking(|| parse_bytes_mode(&w.schema, &w.input, true));
        let (p_fused_res, p_fused_allocs, p_fused_bytes) =
            with_alloc_tracking(|| parse_bytes_mode(&w.schema, &w.input, false));
        let (doc_gen, _) = p_gen_res.map_err(|e| format!("{parse_name} gen telemetry: {e}"))?;
        let (doc_fused, (p_hits, p_fallbacks)) =
            p_fused_res.map_err(|e| format!("{parse_name} fused telemetry: {e}"))?;
        if doc_gen != doc_fused {
            return Err(format!("{parse_name} differential infoset mismatch"));
        }
        let p_speedup = if b_parse_fused.mean.as_nanos() > 0 {
            b_parse_gen.mean.as_secs_f64() / b_parse_fused.mean.as_secs_f64()
        } else {
            1.0
        };
        cmp_rows.push(ControlledComparisonRow {
            name: parse_name,
            gen_mean: b_parse_gen.mean,
            fused_mean: b_parse_fused.mean,
            speedup: p_speedup,
            gen_allocs: p_gen_allocs,
            fused_allocs: p_fused_allocs,
            fused_bytes: p_fused_bytes,
            hits: p_hits,
            fallbacks: p_fallbacks,
        });

        let unparse_name = format!("Unparse: {}", w.label);
        let b_unparse_gen = benchmark_fallible_op(
            &unparse_name,
            w.input.len(),
            warmup,
            iterations,
            || unparse_doc_mode(&w.schema, &w.doc, true).map(|(b, _)| b),
        )?;
        let b_unparse_fused = benchmark_fallible_op(
            &unparse_name,
            w.input.len(),
            warmup,
            iterations,
            || unparse_doc_mode(&w.schema, &w.doc, false).map(|(b, _)| b),
        )?;
        let (u_gen_res, u_gen_allocs, _) =
            with_alloc_tracking(|| unparse_doc_mode(&w.schema, &w.doc, true));
        let (u_fused_res, u_fused_allocs, u_fused_bytes) =
            with_alloc_tracking(|| unparse_doc_mode(&w.schema, &w.doc, false));
        let (bytes_gen, _) =
            u_gen_res.map_err(|e| format!("{unparse_name} gen telemetry: {e}"))?;
        let (bytes_fused, (u_hits, u_fallbacks)) =
            u_fused_res.map_err(|e| format!("{unparse_name} fused telemetry: {e}"))?;
        if bytes_gen != bytes_fused {
            return Err(format!("{unparse_name} differential wire byte mismatch"));
        }
        let u_speedup = if b_unparse_fused.mean.as_nanos() > 0 {
            b_unparse_gen.mean.as_secs_f64() / b_unparse_fused.mean.as_secs_f64()
        } else {
            1.0
        };
        cmp_rows.push(ControlledComparisonRow {
            name: unparse_name,
            gen_mean: b_unparse_gen.mean,
            fused_mean: b_unparse_fused.mean,
            speedup: u_speedup,
            gen_allocs: u_gen_allocs,
            fused_allocs: u_fused_allocs,
            fused_bytes: u_fused_bytes,
            hits: u_hits,
            fallbacks: u_fallbacks,
        });
    }
    print!("{}", format_controlled_comparison_table(&cmp_rows));
    Ok(())
}

fn format_controlled_comparison_table(rows: &[ControlledComparisonRow]) -> String {
    let mut out = String::new();
    let sep = "+------------------------------------------+-----------+-----------+---------+------------+--------------+-------------+-------------+\n";
    out.push_str(sep);
    out.push_str("| Workload / Op                            | Gen Mean  | FusedMean | Speedup | Gen Allocs | Fused Allocs | Fused Bytes | Fused (H/F) |\n");
    out.push_str(sep);
    for r in rows {
        let hf = format!("{}/{}", r.hits, r.fallbacks);
        out.push_str(&format!(
            "| {:<40} | {:>9} | {:>9} | {:>6.2}x | {:>10} | {:>12} | {:>11} | {:>11} |\n",
            r.name,
            crate::format_duration(r.gen_mean),
            crate::format_duration(r.fused_mean),
            r.speedup,
            r.gen_allocs,
            r.fused_allocs,
            r.fused_bytes,
            hf,
        ));
    }
    out.push_str(sep);
    out
}

fn format_wide_benchmark_table(results: &[BenchmarkResult]) -> String {
    let mut out = String::new();
    let sep = "+------------------------------------------+--------+-----------+-----------+-----------+--------------+-------------+\n";
    out.push_str(sep);
    out.push_str("| Workload / Op                            | Iters  | Mean      | Median    | p95       | Throughput   | Bandwidth   |\n");
    out.push_str(sep);
    for r in results {
        out.push_str(&format!(
            "| {:<40} | {:>6} | {:>9} | {:>9} | {:>9} | {:>10.0} o/s | {:>7.2} MB/s |\n",
            r.name,
            r.iterations,
            crate::format_duration(r.mean),
            crate::format_duration(r.median),
            crate::format_duration(r.p95),
            r.ops_per_sec,
            r.mb_per_sec,
        ));
    }
    out.push_str(sep);
    out
}
