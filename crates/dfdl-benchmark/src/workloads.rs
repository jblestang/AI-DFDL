//! Multi-workload benchmark suite and structural footprint profiler for Gate Q & Gate E.
//!
//! # Architecture Role
//! This module drives two complementary qualification pipelines in `dfdl-benchmark`:
//! - **Gate Q (Memory Footprint & Baseline Throughput)**: reports `core::mem::size_of`
//!   snapshots of core HIR/SIR/runtime structs, compiled schema arena and pool sharing
//!   counts (`Arc<ResolvedProperties>` deduplication), and per-workload parse/unparse
//!   latency and bandwidth statistics.
//! - **Gate E (Fused vs. General Execution & Allocation Telemetry)**: compares the
//!   compiled fused semantic fast path (`force_general = false`) against member-by-member
//!   general execution (`force_general = true`), collecting speedup ratios, fused
//!   hit/fallback counts, global-allocator call/byte telemetry via `with_alloc_tracking`,
//!   and reusable `InfosetArena` steady-state zero-allocation verification.
//!
//! # Covered Workload Archetypes
//! - **W1**: Fixed binary sequence (`fakeTDL` 64-byte Track message)
//! - **W2a / W2b**: Repeated fields (`fakeTDLFile` 192-byte multi-message file and 64x `xs:unsignedInt` fixed binary array)
//! - **W3**: Delimited text records (20-field UTF-8 CSV row with infix `,` separator and `%NL;` terminator)
//! - **W4**: Dynamic expressions (`dfdl:occursCount`, explicit expression `dfdl:length`, and `dfdl:inputValueCalc`)
//! - **W5**: Speculative `xs:choice` backtracking (4 branches with `dfdl:discriminator` predicates across 4 occurrences)
//! - **W6**: Forward-dependent `dfdl:outputValueCalc` unparse suspension (`dfdl:contentLength(../body, 'bytes')`)
//!
//! # Key Invariants
//! - Every workload fixture compiled in `build_all_workloads` must satisfy strict
//!   parse-then-unparse wire byte identity (`roundtrip == input`).
//! - Controlled comparisons in `run_qualification` enforce differential equivalence
//!   between general, fused, and `InfosetArena` direct engines on both parsed
//!   `InfosetDocument` trees and unparsed byte streams before recording speedup or
//!   allocation metrics.
//! - Reusable `InfosetArena` execution on fixed-schema binary targets (`W1`, `W2a`, `W2b`)
//!   must exhibit zero steady-state heap allocations once buffers are warmed up.
//! - Allocation telemetry assumes single-threaded benchmark execution around
//!   `ALLOC_TRACKING`, because the global allocator counters are process-wide.
//!
//! # Normative References
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing and Unparsing Semantics)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Alignment, and Length)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups and Delimiters)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Optional Elements)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Value Properties)
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Conformance)

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

/// Global flag enabling heap allocation counting in the binary `#[global_allocator]`.
///
/// The `CountingAlloc` wrapper in the benchmark binary inspects this flag with
/// `Ordering::Relaxed` inside `alloc`, `alloc_zeroed`, and `realloc`. Callers using
/// [`with_alloc_tracking`] are serialized process-wide via `ALLOC_TRACKING_LOCK`.
pub static ALLOC_TRACKING: AtomicBool = AtomicBool::new(false);
/// Serializes concurrent calls to [`with_alloc_tracking`] so allocation counts do not interleave.
static ALLOC_TRACKING_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// Cumulative allocation call count observed while [`ALLOC_TRACKING`] is enabled.
///
/// Incremented by 1 on each `alloc`, `alloc_zeroed`, or `realloc` call while tracking
/// is active; deallocations (`dealloc`) do not decrement this counter.
pub static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
/// Cumulative allocated byte count observed while [`ALLOC_TRACKING`] is enabled.
///
/// Accumulates `layout.size()` on `alloc`/`alloc_zeroed` and `new_size` on `realloc`,
/// reflecting gross requested heap bytes rather than live peak resident set size.
pub static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);

/// RAII guard guaranteeing [`ALLOC_TRACKING`] is cleared even if the tracked closure panics.
struct TrackingGuard;

impl Drop for TrackingGuard {
    fn drop(&mut self) {
        // Clear tracking with SeqCst before releasing the mutex or reading final counters.
        ALLOC_TRACKING.store(false, Ordering::SeqCst);
    }
}

/// Executes `f` while measuring heap allocation count and allocated byte volume.
///
/// Serializes concurrent callers with a process-wide mutex (recovering cleanly from
/// mutex poisoning), resets [`ALLOC_COUNT`] and [`ALLOC_BYTES`] to zero before enabling
/// [`ALLOC_TRACKING`], runs `f` under an RAII guard that disables tracking on exit or
/// unwind, and returns the closure output alongside the recorded count and byte total.
///
/// # Arguments
/// - `f`: Closure to execute under active global-allocator telemetry.
///
/// # Returns
/// A tuple `(result, alloc_count, alloc_bytes)` where `result` is the value returned by `f`,
/// `alloc_count` is the number of allocation/reallocation calls, and `alloc_bytes` is the
/// cumulative requested byte count.
pub fn with_alloc_tracking<F, R>(f: F) -> (R, u64, u64)
where
    F: FnOnce() -> R,
{
    // Recover from a poisoned mutex so an earlier unwinding closure cannot wedge benchmarks.
    let _lock = ALLOC_TRACKING_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // Reset counters and publish the active flag with SeqCst ordering so all subsequent
    // allocations inside `f()` are strictly ordered after initialization.
    ALLOC_COUNT.store(0, Ordering::SeqCst);
    ALLOC_BYTES.store(0, Ordering::SeqCst);
    ALLOC_TRACKING.store(true, Ordering::SeqCst);
    let guard = TrackingGuard;
    let out = f();
    // Explicitly drop the guard before sampling counters so tracking stops immediately.
    drop(guard);
    let count = ALLOC_COUNT.load(Ordering::Relaxed);
    let bytes = ALLOC_BYTES.load(Ordering::Relaxed);
    (out, count, bytes)
}

use dfdl_core::error::DFDLResult;
use dfdl_core::expr::properties::PropertyBinding;
use dfdl_core::infoset::tree::InfosetDocument;
use dfdl_core::infoset::{ArenaNode, ArenaValue, InfosetArena};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::IndexedValueStore;
use dfdl_hir::ir::ResolvedProperties;
use dfdl_hir::properties::PropertyStore;
use dfdl_parser::ParserEngine;
use dfdl_schema::SchemaCompiler;
use dfdl_sir::semantic::{CompiledExprEntry, SemanticSchema, SemanticTerm, TermExprPlan};
use dfdl_unparser::UnparserEngine;

use crate::{benchmark_fallible_op, compile_faketdl_schema, data, BenchmarkResult};

/// Embedded DFDL schema for workload **W2b**: a fixed-count binary array of 64 `xs:unsignedInt` elements.
///
/// Exercises homogeneous fixed-occurrence array iteration (`dfdl:occursCountKind="fixed"`,
/// `minOccurs="64"`, `maxOccurs="64"`) over 256 bytes of big-endian 32-bit unsigned integers
/// with implicit 4-byte widths and byte alignment.
///
/// # Normative References
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Implicit lengthKind for binary numbers)
/// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Binary unsigned integer representation)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Fixed-count arrays)
const W2B_ARRAY_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                   alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                   initiator="" terminator="" separator="" fillByte="%#r00;"
                   sequenceKind="ordered" initiatedContent="no" floating="no"
                   encodingErrorPolicy="replace" ignoreCase="no" outputNewLine="%LF;"
                   textBidi="no" textPadKind="none" textTrimKind="none"
                   truncateSpecifiedLengthString="no" escapeSchemeRef=""
                   lengthUnits="bytes" lengthKind="implicit" encoding="US-ASCII"
                   occursCountKind="implicit"/>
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

/// Embedded DFDL schema for workload **W3**: a 20-field delimited UTF-8 CSV row.
///
/// Defines a root `CsvRow` element containing an alternating sequence of 10 `xs:string`
/// and 10 `xs:int` fields (`f01`..`f20`) separated by infix `,` (`separatorSuppressionPolicy="never"`)
/// and terminated by `%NL;`. Exercises text delimiter scanning, UTF-8 decoding, and standard
/// text integer parsing/unparsing without escape schemes.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (UTF-8 text representation)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`lengthKind="delimited"`)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence separators and terminators)
const W3_DELIMITED_XSD: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" encoding="UTF-8" encodingErrorPolicy="replace"
                   lengthKind="delimited" bitOrder="mostSignificantBitFirst"
                   textNumberRep="standard" textNumberCheckPolicy="lax"
                   textStandardBase="10" textNumberPattern="#,##0.###;-#,##0.###"
                   textStandardZeroRep="" textStandardDecimalSeparator="."
                   textStandardGroupingSeparator="," textStandardExponentRep="E"
                   textNumberRounding="explicit" textNumberRoundingMode="roundHalfEven"
                   textNumberRoundingIncrement="0"
                   alignment="1" alignmentUnits="bytes"
                   leadingSkip="0" trailingSkip="0" fillByte="%SP;"
                   initiator="" terminator="" separator="" ignoreCase="no"
                   outputNewLine="%LF;" textBidi="no" floating="no"
                   sequenceKind="ordered" separatorPosition="infix"
                   separatorSuppressionPolicy="anyEmpty"
                   documentFinalTerminatorCanBeMissing="no"
                   emptyValueDelimiterPolicy="both"
                   textPadKind="none" textTrimKind="none"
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
</xs:schema>"##;

/// Embedded DFDL schema for workload **W4**: a dynamically sized binary message driven by XPath expressions.
///
/// Models a `DynMsg` header (`len` and `cnt` as `xs:unsignedByte`), a computed infoset-only
/// field (`doubleCnt` via `dfdl:inputValueCalc="{ xs:int(../cnt) * 2 }"`), and a variable-count
/// `payload` array (`xs:string` in `US-ASCII`) whose byte length (`{ ../len }`) and occurrence
/// count (`{ ../cnt }`, bounded to `[0..16]`) are resolved dynamically at runtime.
///
/// # Normative References
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`lengthKind="explicit"` with expression)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind="expression"`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
const W4_DYNAMIC_EXPR_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                   alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                   initiator="" terminator="" separator="" fillByte="%#r00;"
                   sequenceKind="ordered" initiatedContent="no" floating="no"
                   encodingErrorPolicy="replace" ignoreCase="no" outputNewLine="%LF;"
                   textBidi="no" textPadKind="none" textTrimKind="none"
                   truncateSpecifiedLengthString="no" escapeSchemeRef=""
                   lengthUnits="bytes" lengthKind="implicit" encoding="US-ASCII"
                   occursCountKind="implicit"/>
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

/// Embedded DFDL schema for workload **W5**: speculative `xs:choice` backtracking with discriminators.
///
/// Defines a `ChoiceBatch` containing 4 fixed occurrences of `item`, each wrapping a 4-branch
/// `xs:choice` (`b1`..`b4` of `xs:unsignedInt`). With `initiatedContent="no"`, each branch
/// parses a 32-bit big-endian unsigned integer and evaluates `<dfdl:discriminator test="{ . eq N }"/>`
/// (`N` in `[1..4]`), forcing speculative parse/rollback on mismatched branches.
///
/// # Normative References
/// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Discriminators and points of uncertainty)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups and branch resolution)
const W5_CHOICE_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                   alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                   initiator="" terminator="" separator="" fillByte="%#r00;"
                   sequenceKind="ordered" choiceLengthKind="implicit" floating="no"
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

/// Embedded DFDL schema for workload **W6**: forward-dependent `dfdl:outputValueCalc` unparse suspension.
///
/// Models a length-prefixed `FramedPacket` where `bodyLen` (`xs:unsignedInt`) is computed
/// during unparsing via `dfdl:outputValueCalc="{ dfdl:contentLength(../body, 'bytes') }"`.
/// Because `body` follows `bodyLen` in document order and contains a variable-length delimited
/// UTF-8 string `msg` (`dfdl:terminator=";"`), the unparser must suspend writing `bodyLen`
/// until `body` has been serialized and measured.
///
/// # Normative References
/// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Unparser suspension and forward references)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (`dfdl:contentLength` function)
const W6_FORWARD_OVC_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                   alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                   initiator="" terminator="" separator="" fillByte="%#r00;"
                   sequenceKind="ordered" initiatedContent="no" floating="no"
                   encodingErrorPolicy="replace" ignoreCase="no" outputNewLine="%LF;"
                   textBidi="no" textPadKind="none" textTrimKind="none"
                   documentFinalTerminatorCanBeMissing="no"
                   emptyValueDelimiterPolicy="both"
                   truncateSpecifiedLengthString="no" escapeSchemeRef=""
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
///
/// Used in Gate Q reporting to track stack/inline struct bloat across HIR, SIR,
/// property-store, and infoset-store types.
#[derive(Debug, Clone, Copy)]
pub struct TypeSizeSnapshot {
    /// Unqualified Rust type name for tabular reporting.
    pub name: &'static str,
    /// Compile-time byte size reported by `core::mem::size_of::<T>()`.
    pub bytes: usize,
}

/// Structural sharing and arena counts for a compiled schema.
///
/// Summarizes the compiled [`SemanticSchema`] footprint so Gate Q can monitor term
/// expansion, compiled expression count, and format-property pool deduplication.
#[derive(Debug, Clone)]
pub struct SchemaFootprintSummary {
    /// Human-readable workload label (e.g., `"W1 Fixed Binary (64B Track)"`).
    pub label: &'static str,
    /// Total number of compiled IR terms in the semantic schema arena.
    pub term_count: usize,
    /// Number of compiled expressions stored in `expr_inventory`.
    pub expr_inventory_len: usize,
    /// Total deduplicated entries across SIR format and framing property pools.
    pub sir_pool_entries: usize,
}

/// Complete compiled workload fixture (schema + canonical binary payload + parsed infoset).
///
/// Bundles everything required to benchmark both parse and unparse paths without
/// repeating schema compilation inside timed loops.
pub struct CompiledWorkload {
    /// Short identifier (e.g. `"W1 Fixed Binary"`).
    pub label: &'static str,
    /// Schema compilation wall-clock duration in milliseconds.
    pub compile_ms: f64,
    /// Compiled immutable semantic schema ready for parser/unparser execution.
    pub schema: SemanticSchema,
    /// Canonical wire bytes (0-based slice) for parse and roundtrip benchmarking.
    pub input: Vec<u8>,
    /// Pre-parsed [`InfosetDocument`] matching `input` for unparse benchmarking.
    pub doc: InfosetDocument,
}

/// Parses raw wire bytes into an [`InfosetDocument`] under an explicit execution mode.
///
/// Wraps `bytes` in a [`SliceByteSource`] and MSB-first big-endian [`BitReader`], then
/// executes [`ParserEngine`] with `force_general` controlling whether fused sequence
/// fast paths are bypassed.
///
/// # Arguments
/// - `schema`: Compiled immutable [`SemanticSchema`] describing the wire format.
/// - `bytes`: Canonical input byte slice to parse from bit offset 0.
/// - `force_general`: When `true`, forces member-by-member general execution instead of
///   fused sequence fast paths (`Phase B`).
///
/// # Returns
/// A tuple `(doc, (hits, fallbacks))` containing the parsed [`InfosetDocument`] and the
/// parser's `(fused_sequence_hits, fused_sequence_fallbacks)` counters.
///
/// # Errors
/// Propagates any [`DFDLError`](dfdl_core::error::DFDLError) encountered while reading
/// or validating the input against `schema`.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing overview)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Bit order and byte order defaults)
fn parse_bytes_mode(
    schema: &SemanticSchema,
    bytes: &[u8],
    force_general: bool,
) -> DFDLResult<(InfosetDocument, (usize, usize))> {
    // Wrap the borrowed slice in an MSB-first big-endian BitReader matching DFDL schema defaults.
    let source = SliceByteSource::new(bytes);
    let mut reader = BitReader::new(
        source,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Configure general-vs-fused execution mode before running the root parse.
    let mut engine = ParserEngine::new(schema, &mut reader).with_force_general_exec(force_general);
    let doc = engine.parse_document()?;
    // Capture fused sequence hit/fallback telemetry for Gate E comparison tables.
    let stats = engine.fused_sequence_stats();
    Ok((doc, stats))
}

/// Unparses an [`InfosetDocument`] into wire bytes under an explicit execution mode.
///
/// Pre-allocates a 128-byte [`VecByteSink`] backed by an MSB-first big-endian [`BitWriter`],
/// runs [`UnparserEngine`] with `force_general` controlling fused sequence dispatch, and
/// returns the emitted byte buffer alongside fused-sequence telemetry.
///
/// # Arguments
/// - `schema`: Compiled immutable [`SemanticSchema`] governing serialization.
/// - `doc`: Source [`InfosetDocument`] to serialize.
/// - `force_general`: When `true`, disables fused sequence fast paths so every member
///   runs through the general unparser path.
///
/// # Returns
/// A tuple `(bytes, (hits, fallbacks))` containing the serialized wire bytes and the
/// unparser's `(fused_sequence_hits, fused_sequence_fallbacks)` counters.
///
/// # Errors
/// Propagates any [`DFDLError`](dfdl_core::error::DFDLError) if serialization, alignment,
/// or suspended `dfdl:outputValueCalc` evaluation fails.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Unparsing overview)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Bit order and byte order defaults)
fn unparse_doc_mode(
    schema: &SemanticSchema,
    doc: &InfosetDocument,
    force_general: bool,
) -> DFDLResult<(Vec<u8>, (usize, usize))> {
    // Pre-size sink to 128 bytes to minimize early reallocations across small fixtures (W1, W3-W6).
    let sink = VecByteSink::with_capacity(128);
    let mut writer = BitWriter::new(
        sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Configure general-vs-fused execution mode and unparse the entire infoset tree.
    let mut engine =
        UnparserEngine::new(schema, &mut writer).with_force_general_exec(force_general);
    engine.unparse_document(doc)?;
    // Collect fused sequence hit/fallback counters before consuming the sink.
    let stats = engine.fused_sequence_stats();
    Ok((writer.into_sink().into_vec(), stats))
}

/// Parses `bytes` directly into a reusable `InfosetArena` without building a heap `InfosetDocument`.
///
/// Wraps `bytes` in a `SliceByteSource` and an MSB-first big-endian `BitReader`, then
/// invokes `dfdl_parser::parse_into_arena` so repeated parses reuse `arena`'s existing
/// node and value slabs without per-parse tree allocations.
///
/// # Arguments
/// - `schema`: Compiled immutable `SemanticSchema` describing the input wire format.
/// - `bytes`: Canonical 0-based byte slice to parse from bit offset 0.
/// - `arena`: Pre-allocated mutable `InfosetArena` reset and populated in place.
///
/// # Returns
/// `Ok(())` when `bytes` is completely parsed into `arena` without errors.
///
/// # Errors
/// Propagates any `DFDLError` produced while decoding bit fields, evaluating expressions,
/// or populating `arena`.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing overview)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Bit order and byte order defaults)
fn parse_bytes_arena(
    schema: &SemanticSchema,
    bytes: &[u8],
    arena: &mut InfosetArena,
) -> DFDLResult<()> {
    // Wrap input bytes in an MSB-first big-endian BitReader matching DFDL schema defaults.
    let source = SliceByteSource::new(bytes);
    let mut reader = BitReader::new(
        source,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Reset and populate the caller-owned arena directly to avoid heap tree allocations.
    dfdl_parser::parse_into_arena(schema, &mut reader, arena)
}

/// Unparses directly from a populated `InfosetArena` into a cleared reusable `VecByteSink`.
///
/// Clears `sink` (retaining its existing heap capacity), wraps it in an MSB-first
/// big-endian `BitWriter`, and invokes `dfdl_unparser::unparse_arena` to serialize `arena`
/// without allocating a new output vector in steady state.
///
/// # Arguments
/// - `schema`: Compiled immutable `SemanticSchema` governing wire serialization.
/// - `arena`: Populated `InfosetArena` produced by a prior `parse_bytes_arena` call.
/// - `sink`: Caller-owned `VecByteSink` cleared to length 0 before writing emitted bytes.
///
/// # Returns
/// `Ok(())` once all nodes in `arena` have been serialized into `sink`.
///
/// # Errors
/// Propagates any `DFDLError` raised during field encoding, alignment, or suspension
/// resolution.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Unparsing overview)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Bit order and byte order defaults)
fn unparse_arena_reused(
    schema: &SemanticSchema,
    arena: &InfosetArena,
    sink: &mut VecByteSink,
) -> DFDLResult<()> {
    // Clear logical length while preserving backing Vec capacity for zero-alloc reuse.
    sink.clear();
    let mut writer = BitWriter::new(
        sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Serialize directly from the flat arena into the reused sink buffer.
    dfdl_unparser::unparse_arena(schema, &mut writer, arena)
}

/// Parses `bytes` using the default fused-enabled `ParserEngine` configuration.
///
/// # Arguments
/// - `schema`: Compiled `SemanticSchema` for the workload.
/// - `bytes`: Canonical 0-based input byte slice.
///
/// # Returns
/// The parsed `InfosetDocument`, discarding fused-sequence hit/fallback telemetry.
///
/// # Errors
/// Propagates any `DFDLError` returned by `parse_bytes_mode`.
fn parse_bytes(schema: &SemanticSchema, bytes: &[u8]) -> DFDLResult<InfosetDocument> {
    // Delegate to `parse_bytes_mode` with `force_general = false` and drop telemetry stats.
    parse_bytes_mode(schema, bytes, false).map(|(doc, _)| doc)
}

/// Unparses `doc` using the default fused-enabled `UnparserEngine` configuration.
///
/// # Arguments
/// - `schema`: Compiled `SemanticSchema` for the workload.
/// - `doc`: Pre-parsed `InfosetDocument` to serialize.
///
/// # Returns
/// The serialized wire bytes as a `Vec<u8>`, discarding fused-sequence hit/fallback telemetry.
///
/// # Errors
/// Propagates any `DFDLError` returned by `unparse_doc_mode`.
fn unparse_doc(schema: &SemanticSchema, doc: &InfosetDocument) -> DFDLResult<Vec<u8>> {
    // Delegate to `unparse_doc_mode` with `force_general = false` and drop telemetry stats.
    unparse_doc_mode(schema, doc, false).map(|(bytes, _)| bytes)
}

/// Builds the canonical 256-byte binary input payload for workload **W2b**.
///
/// Encodes 64 consecutive big-endian `u32` values (`1000..1064`) matching the fixed
/// 64-element `xs:unsignedInt` array declared in `W2B_ARRAY_XSD`.
///
/// # Returns
/// A 256-byte `Vec<u8>` (`64 * 4` bytes).
///
/// # Normative References
/// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Binary unsigned integer encoding)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Fixed-count arrays)
fn build_w2b_payload() -> Vec<u8> {
    // Pre-allocate exact 256-byte payload capacity (64 elements x 4 bytes each).
    let mut out = Vec::with_capacity(256);
    // Emit 64 deterministic 32-bit big-endian integers starting at 1000.
    for idx in 0u32..64 {
        out.extend_from_slice(&idx.saturating_add(1000).to_be_bytes());
    }
    out
}

/// Builds the canonical 85-byte UTF-8 CSV input payload for workload **W3**.
///
/// Contains 20 comma-separated fields alternating between NATO-phonetic strings
/// and decimal integers `1..=10`, terminated by a single `\n` (`%NL;`).
///
/// # Returns
/// An 85-byte `Vec<u8>` conforming to `W3_DELIMITED_XSD`.
///
/// # Normative References
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`lengthKind="delimited"`)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence separators and terminators)
fn build_w3_payload() -> Vec<u8> {
    b"alpha,1,bravo,2,charlie,3,delta,4,echo,5,foxtrot,6,golf,7,hotel,8,india,9,juliet,10\n"
        .to_vec()
}

/// Builds the canonical 34-byte dynamic-expression input payload for workload **W4**.
///
/// Wire layout (bytes):
/// - Offset `0`: `len = 4` (`xs:unsignedByte`, byte length of each `payload` item)
/// - Offset `1`: `cnt = 8` (`xs:unsignedByte`, occurrence count of `payload`)
/// - Offsets `2..34`: 8 items of 4 US-ASCII bytes each (`"AXYZ"` through `"HXYZ"`)
///
/// # Returns
/// A 34-byte `Vec<u8>` (`2 + 8 * 4` bytes) conforming to `W4_DYNAMIC_EXPR_XSD`.
///
/// # Normative References
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Expression-driven explicit length)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Expression-driven `occursCount`)
fn build_w4_payload() -> Vec<u8> {
    // Pre-allocate exact 34-byte payload capacity (2-byte header + 8 x 4-byte payloads).
    let mut out = Vec::with_capacity(34);
    out.push(4); // len = 4
    out.push(8); // cnt = 8
                 // Populate 8 distinct 4-byte ASCII payload entries ("AXYZ" .. "HXYZ").
    for i in 0u8..8 {
        out.push(b'A'.saturating_add(i));
        out.extend_from_slice(b"XYZ");
    }
    out
}

/// Builds the canonical 16-byte speculative-choice payload for workload **W5**.
///
/// Writes four big-endian `u32` words all equal to `4`. Against `W5_CHOICE_XSD`,
/// every `item` occurrence tries branches `b1` (`1`), `b2` (`2`), and `b3` (`3`),
/// fails each `<dfdl:discriminator>` check, backtracks, and finally resolves on `b4` (`4`)
/// — exercising worst-case branch speculation across all 4 array elements.
///
/// # Returns
/// A 16-byte `Vec<u8>` (`4 * 4` bytes).
///
/// # Normative References
/// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Discriminators and backtracking)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
fn build_w5_payload() -> Vec<u8> {
    // Pre-allocate exact 16-byte payload capacity (4 choice items x 4 bytes each).
    let mut out = Vec::with_capacity(16);
    for _ in 0..4 {
        // Branch 4 triggers 3 failed speculative discriminators + match on b4.
        out.extend_from_slice(&4u32.to_be_bytes());
    }
    out
}

/// Builds the canonical 45-byte framed packet payload for workload **W6**.
///
/// Wire layout (bytes):
/// - Offsets `0..4`: `bodyLen = 41` (`u32` big-endian, equals `4 + 2 + 35`)
/// - Offsets `4..8`: `a = 0x1122_3344` (`xs:unsignedInt`)
/// - Offsets `8..10`: `b = 0x5566` (`xs:unsignedShort`)
/// - Offsets `10..45`: `msg = "FORWARD_OVC_PAYLOAD_WITH_DELIMITER;"` (35 UTF-8 bytes including `;`)
///
/// # Returns
/// A 45-byte `Vec<u8>` conforming to `W6_FORWARD_OVC_XSD`.
///
/// # Normative References
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (`dfdl:contentLength`)
fn build_w6_payload() -> Vec<u8> {
    let msg = b"FORWARD_OVC_PAYLOAD_WITH_DELIMITER;";
    // Body content length in bytes: 4 (u32 a) + 2 (u16 b) + 35 (delimited msg with ';') = 41.
    let body_len = 4u32.saturating_add(2).saturating_add(msg.len() as u32);
    let mut out = Vec::with_capacity(4usize.saturating_add(body_len as usize));
    // Write 4-byte framing prefix followed by the body fields in big-endian order.
    out.extend_from_slice(&body_len.to_be_bytes());
    out.extend_from_slice(&0x1122_3344u32.to_be_bytes());
    out.extend_from_slice(&0x5566u16.to_be_bytes());
    out.extend_from_slice(msg);
    out
}

/// Returns `size_of` measurements for key HIR, SIR, and runtime types.
///
/// Captures compile-time sizes of schema IR, expression plan, property binding,
/// and runtime value-store types so Gate Q reports surface unexpected layout growth.
///
/// # Returns
/// A `Vec<TypeSizeSnapshot>` ordered from schema/IR containers to property and runtime stores.
#[must_use]
pub fn collect_type_sizes() -> Vec<TypeSizeSnapshot> {
    vec![
        // Resolved DFDL format/framing bundle shared via Arc across schema terms.
        TypeSizeSnapshot {
            name: "ResolvedProperties",
            bytes: core::mem::size_of::<ResolvedProperties>(),
        },
        // Top-level compiled schema container holding term arenas and pools.
        TypeSizeSnapshot {
            name: "SemanticSchema",
            bytes: core::mem::size_of::<SemanticSchema>(),
        },
        // Individual compiled element, sequence, or choice node in the SIR arena.
        TypeSizeSnapshot {
            name: "SemanticTerm",
            bytes: core::mem::size_of::<SemanticTerm>(),
        },
        // Per-term schedule of precompiled expression indices (length, occurs, calc).
        TypeSizeSnapshot {
            name: "TermExprPlan",
            bytes: core::mem::size_of::<TermExprPlan>(),
        },
        // Compiled expression bytecode/AST entry inside SemanticSchema::expr_inventory.
        TypeSizeSnapshot {
            name: "CompiledExprEntry",
            bytes: core::mem::size_of::<CompiledExprEntry>(),
        },
        // Scoped runtime/compile-time DFDL property map.
        TypeSizeSnapshot {
            name: "PropertyStore",
            bytes: core::mem::size_of::<PropertyStore>(),
        },
        // Individual resolved property binding entry within a PropertyStore.
        TypeSizeSnapshot {
            name: "PropertyBinding",
            bytes: core::mem::size_of::<PropertyBinding>(),
        },
        // Runtime indexed storage backing expression path and variable lookups.
        TypeSizeSnapshot {
            name: "IndexedValueStore",
            bytes: core::mem::size_of::<IndexedValueStore>(),
        },
        // Compact Copy scalar stored inline in Reusable `InfosetArena` nodes.
        TypeSizeSnapshot {
            name: "ArenaValue",
            bytes: core::mem::size_of::<ArenaValue>(),
        },
        // Contiguous flat element node stored inside `InfosetArena::nodes`.
        TypeSizeSnapshot {
            name: "ArenaNode",
            bytes: core::mem::size_of::<ArenaNode>(),
        },
    ]
}

/// Computes term count, expression count, and `Arc<ResolvedProperties>` deduplication ratio.
///
/// Inspects the compiled [`SemanticSchema`] arena to extract the total compiled term count,
/// expression inventory size, and deduplicated format/framing pool entry count.
///
/// # Arguments
/// - `label`: Display label identifying the benchmark workload.
/// - `schema`: Compiled immutable [`SemanticSchema`] to profile.
///
/// # Returns
/// A populated [`SchemaFootprintSummary`] for Gate Q reporting.
#[must_use]
pub fn summarize_schema_footprint(
    label: &'static str,
    schema: &SemanticSchema,
) -> SchemaFootprintSummary {
    SchemaFootprintSummary {
        label,
        term_count: schema.term_count(),
        expr_inventory_len: schema.expr_inventory().len(),
        sir_pool_entries: schema.unique_format_pool_entries(),
    }
}

/// Source specification used by `build_all_workloads` to compile a benchmark schema.
///
/// Distinguishes multi-file embedded FakeTDL schemas (resolved by root element name)
/// from self-contained inline DFDL XML Schema documents.
enum WorkloadSource {
    /// Embedded multi-file FakeTDL schema compiled with the named root element (`fakeTDL` or `fakeTDLFile`).
    FakeTdl(&'static str),
    /// Self-contained inline DFDL XSD string compiled via `SchemaCompiler::compile_str`.
    Xsd(&'static str),
}

/// Builds and validates all W1–W6 benchmark workloads.
///
/// Compiles all 7 workload schemas (`W1`, `W2a`, `W2b`, `W3`, `W4`, `W5`, `W6`), records
/// each schema's compilation latency in milliseconds, parses its canonical payload, and
/// verifies strict parse-then-unparse wire byte identity (`roundtrip == input`) before
/// returning the ready-to-benchmark [`CompiledWorkload`] fixtures.
///
/// # Returns
/// A `Vec<CompiledWorkload>` containing all 7 validated workloads in `W1..=W6` order.
///
/// # Errors
/// Returns an error string if schema compilation, initial parse, or unparse sanity check fails,
/// or if the roundtripped byte vector differs in content or length from `input`.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parse and unparse lifecycle)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Roundtrip conformance)
pub fn build_all_workloads() -> Result<Vec<CompiledWorkload>, String> {
    let compiler = SchemaCompiler::new();
    // Define the 7 canonical workload tuples: (display label, schema source, canonical wire bytes).
    let specs: [(&'static str, WorkloadSource, Vec<u8>); 7] = [
        // W1: Single 64-byte FakeTDL Track message with bit-packed BCD/binary fields.
        (
            "W1 Fixed Binary (64B Track)",
            WorkloadSource::FakeTdl("fakeTDL"),
            data::TEST_MSG_01_DAT.to_vec(),
        ),
        // W2a: 192-byte FakeTDLFile containing 3 sequential messages (Track, Identity, Ack).
        (
            "W2a Repeated Multi-Msg (192B)",
            WorkloadSource::FakeTdl("fakeTDLFile"),
            data::TEST_FILE_01_DAT.to_vec(),
        ),
        // W2b: Homogeneous 64-element fixed-count big-endian xs:unsignedInt array (256B).
        (
            "W2b Repeated uint32x64 (256B)",
            WorkloadSource::Xsd(W2B_ARRAY_XSD),
            build_w2b_payload(),
        ),
        // W3: Delimited UTF-8 CSV row with 20 alternating string/int fields (85B).
        (
            "W3 Delimited Text CSV (85B)",
            WorkloadSource::Xsd(W3_DELIMITED_XSD),
            build_w3_payload(),
        ),
        // W4: Expression-driven dynamic length, occursCount, and inputValueCalc (34B).
        (
            "W4 Dynamic Expr Msg (34B)",
            WorkloadSource::Xsd(W4_DYNAMIC_EXPR_XSD),
            build_w4_payload(),
        ),
        // W5: Fixed array of 4 xs:choice groups forcing discriminator backtracking (16B).
        (
            "W5 Speculative Choice (16B)",
            WorkloadSource::Xsd(W5_CHOICE_XSD),
            build_w5_payload(),
        ),
        // W6: Forward-dependent outputValueCalc using dfdl:contentLength suspension (45B).
        (
            "W6 Forward OVC Unparse (45B)",
            WorkloadSource::Xsd(W6_FORWARD_OVC_XSD),
            build_w6_payload(),
        ),
    ];

    // Pre-allocate output buffer for all 7 compiled and roundtrip-verified workloads.
    let mut out = Vec::with_capacity(specs.len());
    for (label, src, input) in specs {
        // Measure schema compilation latency before parsing so compile_ms excludes execution time.
        let t0 = Instant::now();
        let schema = match src {
            WorkloadSource::FakeTdl(root) => {
                compile_faketdl_schema(root).map_err(|e| format!("{label} compile failed: {e}"))?
            }
            WorkloadSource::Xsd(xsd) => compiler
                .compile_str(xsd)
                .map_err(|e| format!("{label} compile failed: {e}"))?,
        };
        // Convert elapsed compilation time to floating-point milliseconds for Gate Q tables.
        let compile_ms = t0.elapsed().as_secs_f64() * 1000.0;
        // Parse the canonical input to obtain the fixture InfosetDocument for unparse benchmarks.
        let doc = parse_bytes(&schema, &input).map_err(|e| format!("{label} parse failed: {e}"))?;
        // Verify immediate parse-unparse roundtrip byte identity before accepting the fixture.
        let roundtrip =
            unparse_doc(&schema, &doc).map_err(|e| format!("{label} unparse failed: {e}"))?;
        // Fail fast if unparsing the parsed infoset does not reproduce the canonical wire bytes.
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

/// Aggregated Gate E comparison row contrasting General vs. Fused execution for one operation.
///
/// Latency means (`gen_mean`, `fused_mean`) are measured in dedicated timing loops without
/// allocator instrumentation, while allocation counts/bytes (`gen_allocs`, `fused_allocs`,
/// `fused_bytes`) and fused-sequence counters (`hits`, `fallbacks`) are captured in isolated
/// single-invocation runs.
struct ControlledComparisonRow {
    /// Operation-prefixed workload label (e.g., `"Parse: W1 Fixed Binary (64B Track)"`).
    name: String,
    /// Mean iteration latency with `force_general = true`.
    gen_mean: std::time::Duration,
    /// Mean iteration latency with `force_general = false` (fused fast path enabled).
    fused_mean: std::time::Duration,
    /// Latency speedup ratio (`gen_mean / fused_mean`), defaulting to `1.0` if `fused_mean` is 0 ns.
    speedup: f64,
    /// Gross heap allocation calls recorded during one `force_general = true` invocation.
    gen_allocs: u64,
    /// Gross heap allocation calls recorded during one `force_general = false` invocation.
    fused_allocs: u64,
    /// Gross allocated bytes recorded during one `force_general = false` invocation.
    fused_bytes: u64,
    /// Number of fused sequence fast-path hits observed in the fused run.
    hits: usize,
    /// Number of fused sequence fallbacks to general execution observed in the fused run.
    fallbacks: usize,
}

/// Runs Gate Q/E qualification (footprint tables, compile times, W1–W6 throughput,
/// controlled General vs Fused comparison, and `InfosetArena` telemetry) and prints report.
///
/// Executes five sequential reporting stages to `stdout`:
/// 1. `[1/5]` Compile-time `size_of` table for core HIR/SIR/runtime types.
/// 2. `[2/5]` Compiled schema term count, expression inventory size, pool deduplication, and compile time.
/// 3. `[3/5]` Wide latency/throughput table (`mean`, `median`, `p95`, ops/s, MB/s) for parse and unparse.
/// 4. `[4/5]` Controlled differential comparison between `force_general = true` and `force_general = false`,
///    verifying exact infoset equality (parse) and wire-byte equality (unparse) alongside allocation telemetry.
/// 5. `[5/5]` Reusable `InfosetArena` direct parse/unparse benchmark comparing `ArenaMean` against
///    `FusedMean`, verifying arena-to-document/wire equivalence and enforcing zero steady-state
///    heap allocations on fixed-schema binary targets (`W1`, `W2a`, `W2b`).
///
/// # Arguments
/// - `warmup`: Number of unmeasured warmup iterations executed before each timed loop.
/// - `iterations`: Number of measured iterations used to compute mean, median, and `p95` statistics.
///
/// # Returns
/// `Ok(())` once all five report sections succeed, differential checks pass, and zero-allocation
/// targets meet steady-state bounds.
///
/// # Errors
/// Returns an error message if any workload fails compilation, roundtrip verification, timing,
/// differential infoset/wire equivalence, or steady-state `InfosetArena` allocation assertions.
///
/// # Normative References
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Information Set equivalence)
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing and unparsing lifecycle)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Conformance)
pub fn run_qualification(warmup: usize, iterations: usize) -> Result<(), String> {
    // Stage [1/5]: Print compile-time memory footprint of key schema and runtime structs.
    println!("=== Gate Q — Core Memory Footprint & Multi-Workload Baseline ===");
    println!("\n[1/5] Type sizes (bytes):");
    println!("+-------------------------+-------+");
    println!("| Type                    | Bytes |");
    println!("+-------------------------+-------+");
    for row in collect_type_sizes() {
        println!("| {:<23} | {:>5} |", row.name, row.bytes);
    }
    println!("+-------------------------+-------+");

    // Stage [2/5]: Compile and roundtrip-validate W1-W6, then print arena/pool footprint summary.
    let workloads = build_all_workloads()?;
    println!("\n[2/5] Compiled schema footprint, compile time & Arc<ResolvedProperties> sharing:");
    println!("+--------------------------------+-------+----------+-------------+------------+");
    println!("| Workload                       | Terms | ExprInv  | PoolEntries | Compile ms |");
    println!("+--------------------------------+-------+----------+-------------+------------+");
    for w in &workloads {
        let s = summarize_schema_footprint(w.label, &w.schema);
        println!(
            "| {:<30} | {:>5} | {:>8} | {:>11} | {:>10.2} |",
            s.label, s.term_count, s.expr_inventory_len, s.sir_pool_entries, w.compile_ms
        );
    }
    println!("+--------------------------------+-------+----------+-------------+------------+");

    // Stage [3/5]: Benchmark default (fused-enabled) parse and unparse across every workload,
    // normalizing MB/s throughput by each workload's canonical wire payload byte length.
    println!("\n[3/5] Multi-workload latency & throughput ({warmup} warmup, {iterations} iters):");
    let mut results: Vec<BenchmarkResult> = Vec::with_capacity(workloads.len().saturating_mul(2));
    for w in &workloads {
        let parse_name = format!("Parse: {}", w.label);
        let unparse_name = format!("Unparse: {}", w.label);
        let b_parse =
            benchmark_fallible_op(&parse_name, w.input.len(), warmup, iterations, || {
                parse_bytes(&w.schema, &w.input)
            })?;
        let b_unparse =
            benchmark_fallible_op(&unparse_name, w.input.len(), warmup, iterations, || {
                unparse_doc(&w.schema, &w.doc)
            })?;
        results.push(b_parse);
        results.push(b_unparse);
    }
    print!("{}", format_wide_benchmark_table(&results));

    // Stage [4/5]: Run controlled General vs. Fused timing, allocation tracking, and differential checks.
    println!(
        "\n[4/5] Controlled General (force_general=true) vs Fused (force_general=false) & Allocation Telemetry:"
    );
    let mut cmp_rows: Vec<ControlledComparisonRow> =
        Vec::with_capacity(workloads.len().saturating_mul(2));
    for w in &workloads {
        // Measure parse latency under forced-general and fused execution modes.
        let parse_name = format!("Parse: {}", w.label);
        let b_parse_gen =
            benchmark_fallible_op(&parse_name, w.input.len(), warmup, iterations, || {
                parse_bytes_mode(&w.schema, &w.input, true).map(|(d, _)| d)
            })?;
        let b_parse_fused =
            benchmark_fallible_op(&parse_name, w.input.len(), warmup, iterations, || {
                parse_bytes_mode(&w.schema, &w.input, false).map(|(d, _)| d)
            })?;
        // Measure single-invocation heap allocations and fused hit/fallback stats outside timing loops.
        let (p_gen_res, p_gen_allocs, _) =
            with_alloc_tracking(|| parse_bytes_mode(&w.schema, &w.input, true));
        let (p_fused_res, p_fused_allocs, p_fused_bytes) =
            with_alloc_tracking(|| parse_bytes_mode(&w.schema, &w.input, false));
        let (doc_gen, _) = p_gen_res.map_err(|e| format!("{parse_name} gen telemetry: {e}"))?;
        let (doc_fused, (p_hits, p_fallbacks)) =
            p_fused_res.map_err(|e| format!("{parse_name} fused telemetry: {e}"))?;
        // Differential check: fused fast path must produce an identical InfosetDocument tree.
        if doc_gen != doc_fused {
            return Err(format!("{parse_name} differential infoset mismatch"));
        }
        // Guard against division by zero if fused mean rounds to 0 nanoseconds.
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

        // Measure unparse latency under forced-general and fused execution modes.
        let unparse_name = format!("Unparse: {}", w.label);
        let b_unparse_gen =
            benchmark_fallible_op(&unparse_name, w.input.len(), warmup, iterations, || {
                unparse_doc_mode(&w.schema, &w.doc, true).map(|(b, _)| b)
            })?;
        let b_unparse_fused =
            benchmark_fallible_op(&unparse_name, w.input.len(), warmup, iterations, || {
                unparse_doc_mode(&w.schema, &w.doc, false).map(|(b, _)| b)
            })?;
        // Measure single-invocation heap allocations and fused hit/fallback stats for unparsing.
        let (u_gen_res, u_gen_allocs, _) =
            with_alloc_tracking(|| unparse_doc_mode(&w.schema, &w.doc, true));
        let (u_fused_res, u_fused_allocs, u_fused_bytes) =
            with_alloc_tracking(|| unparse_doc_mode(&w.schema, &w.doc, false));
        let (bytes_gen, _) = u_gen_res.map_err(|e| format!("{unparse_name} gen telemetry: {e}"))?;
        let (bytes_fused, (u_hits, u_fallbacks)) =
            u_fused_res.map_err(|e| format!("{unparse_name} fused telemetry: {e}"))?;
        // Differential check: fused unparsing must emit byte-for-byte identical wire output.
        if bytes_gen != bytes_fused {
            return Err(format!("{unparse_name} differential wire byte mismatch"));
        }
        // Guard against division by zero if fused mean rounds to 0 nanoseconds.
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

    // Stage [5/5]: Measure Reusable `InfosetArena` direct execution and steady-state heap allocations.
    println!("\n[5/5] Reusable InfosetArena Direct Execution & Steady-State Allocation Telemetry:");
    // Pre-size shared arena (256 nodes, 4 KiB value slab) and 4 KiB output sink once before
    // iterating across workloads so steady-state runs do not trigger capacity growth.
    let mut arena = InfosetArena::with_capacity(256, 4096);
    let mut arena_sink = VecByteSink::with_capacity(4096);
    let sep = "+------------------------------------------+-----------+-----------+---------+--------------+-------------+\n";
    print!("{sep}");
    println!("| Workload / Op                            | FusedMean | ArenaMean | Speedup | Arena Allocs | Arena Bytes |");
    print!("{sep}");
    for (idx, w) in workloads.iter().enumerate() {
        // Warm up arena parse and assert that materializing the arena reproduces `w.doc` exactly.
        let parse_name = format!("Parse: {}", w.label);
        parse_bytes_arena(&w.schema, &w.input, &mut arena)
            .map_err(|e| format!("{parse_name} arena warmup: {e}"))?;
        let mat_doc = arena
            .to_document()
            .map_err(|e| format!("{parse_name} arena to_document: {e}"))?;
        if mat_doc != w.doc {
            return Err(format!("{parse_name} arena differential infoset mismatch"));
        }
        // Benchmark steady-state arena parsing and separately sample single-run heap allocations.
        let b_arena_parse =
            benchmark_fallible_op(&parse_name, w.input.len(), warmup, iterations, || {
                parse_bytes_arena(&w.schema, &w.input, &mut arena)
            })?;
        let (p_res, p_allocs, p_bytes) =
            with_alloc_tracking(|| parse_bytes_arena(&w.schema, &w.input, &mut arena));
        p_res.map_err(|e| format!("{parse_name} arena telemetry: {e}"))?;

        // Warm up arena unparse (using the arena populated above) and verify wire byte identity.
        let unparse_name = format!("Unparse: {}", w.label);
        unparse_arena_reused(&w.schema, &arena, &mut arena_sink)
            .map_err(|e| format!("{unparse_name} arena warmup: {e}"))?;
        if arena_sink.as_slice() != w.input.as_slice() {
            return Err(format!(
                "{unparse_name} arena differential wire byte mismatch"
            ));
        }
        // Benchmark steady-state arena unparsing and separately sample single-run heap allocations.
        let b_arena_unparse =
            benchmark_fallible_op(&unparse_name, w.input.len(), warmup, iterations, || {
                unparse_arena_reused(&w.schema, &arena, &mut arena_sink)
            })?;
        let (u_res, u_allocs, u_bytes) =
            with_alloc_tracking(|| unparse_arena_reused(&w.schema, &arena, &mut arena_sink));
        u_res.map_err(|e| format!("{unparse_name} arena telemetry: {e}"))?;

        // Enforce strict zero steady-state heap allocations on fixed-schema binary workloads (W1, W2a, W2b).
        let is_direct_target = w.label.starts_with("W1 ")
            || w.label.starts_with("W2a ")
            || w.label.starts_with("W2b ");
        if is_direct_target && (p_allocs != 0 || u_allocs != 0) {
            return Err(format!(
                "Expected 0 steady-state InfosetArena allocations on {}, got parse={} allocs ({} B), unparse={} allocs ({} B)",
                w.label, p_allocs, p_bytes, u_allocs, u_bytes
            ));
        }

        // Look up the corresponding Stage [4/5] fused parse mean (even index `2 * idx`) for speedup ratio.
        let fused_parse = cmp_rows
            .get(idx.saturating_mul(2))
            .map(|r| r.fused_mean)
            .unwrap_or(b_arena_parse.mean);
        // Guard against division by zero if arena parse mean rounds to 0 nanoseconds.
        let p_speedup = if b_arena_parse.mean.as_nanos() > 0 {
            fused_parse.as_secs_f64() / b_arena_parse.mean.as_secs_f64()
        } else {
            1.0
        };
        println!(
            "| {:<40} | {:>9} | {:>9} | {:>6.2}x | {:>12} | {:>11} |",
            parse_name,
            crate::format_duration(fused_parse),
            crate::format_duration(b_arena_parse.mean),
            p_speedup,
            p_allocs,
            p_bytes
        );

        // Look up the corresponding Stage [4/5] fused unparse mean (odd index `2 * idx + 1`) for speedup ratio.
        let fused_unparse = cmp_rows
            .get(idx.saturating_mul(2).saturating_add(1))
            .map(|r| r.fused_mean)
            .unwrap_or(b_arena_unparse.mean);
        // Guard against division by zero if arena unparse mean rounds to 0 nanoseconds.
        let u_speedup = if b_arena_unparse.mean.as_nanos() > 0 {
            fused_unparse.as_secs_f64() / b_arena_unparse.mean.as_secs_f64()
        } else {
            1.0
        };
        println!(
            "| {:<40} | {:>9} | {:>9} | {:>6.2}x | {:>12} | {:>11} |",
            unparse_name,
            crate::format_duration(fused_unparse),
            crate::format_duration(b_arena_unparse.mean),
            u_speedup,
            u_allocs,
            u_bytes
        );
    }
    print!("{sep}");

    // Stage [5b]: Cranelift `JitLinearCodec` comparison on fixed binary workloads (W1, W2a, W2b).
    println!(
        "\n[5b] Cranelift JitLinearCodec vs InfosetArena (W1, W2a, W2b, batched {iterations} ops):"
    );
    let jsep = "+------------------------------------------+-----------+-----------+-----------+-----------+-----------+\n";
    print!("{jsep}");
    println!("| Workload / Op                            | Arena     | JIT ns/op | Speedup   | Parse B   | Unparse B |");
    print!("{jsep}");
    let mut jit_arena = InfosetArena::with_capacity(256, 2048);
    let mut jit_out = Vec::with_capacity(512);
    for w in &workloads {
        let is_jit_target = w.label.starts_with("W1 ")
            || w.label.starts_with("W2a ")
            || w.label.starts_with("W2b ");
        if !is_jit_target {
            continue;
        }
        let codec = dfdl_jit::JitLinearCodec::compile(&w.schema)
            .map_err(|e| format!("JitLinearCodec compile {}: {e}", w.label))?;
        let p_code_len = codec.parse_machine_code().len();
        let u_code_len = codec.unparse_machine_code().len();
        let Some(_) = codec.try_parse_jit_only(&w.input, &mut jit_arena) else {
            return Err(format!("JitLinearCodec parse bailout on {}", w.label));
        };
        let Some(_) = codec.try_unparse_jit_only(&jit_arena, &mut jit_out) else {
            return Err(format!("JitLinearCodec unparse bailout on {}", w.label));
        };
        if jit_out.as_slice() != w.input.as_slice() {
            return Err(format!("JitLinearCodec wire mismatch on {}", w.label));
        }
        for _ in 0..warmup {
            let _ = std::hint::black_box(codec.try_parse_jit_only(&w.input, &mut jit_arena));
        }
        let t0 = Instant::now();
        for _ in 0..iterations {
            let _ = std::hint::black_box(codec.try_parse_jit_only(&w.input, &mut jit_arena));
        }
        let p_ns = t0.elapsed().as_secs_f64() * 1e9 / (iterations as f64);
        let t1 = Instant::now();
        for _ in 0..iterations {
            let _ = std::hint::black_box(codec.try_unparse_jit_only(&jit_arena, &mut jit_out));
        }
        let u_ns = t1.elapsed().as_secs_f64() * 1e9 / (iterations as f64);
        let mut a_p_arena = InfosetArena::with_capacity(256, 2048);
        let ta0 = Instant::now();
        for _ in 0..iterations {
            let mut reader = BitReader::new(
                SliceByteSource::new(&w.input),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let _ = std::hint::black_box(dfdl_parser::parse_into_arena(
                &w.schema,
                &mut reader,
                &mut a_p_arena,
            ));
        }
        let ap_ns = ta0.elapsed().as_secs_f64() * 1e9 / (iterations as f64);
        let mut a_sink = VecByteSink::with_capacity(512);
        let ta1 = Instant::now();
        for _ in 0..iterations {
            let _ = std::hint::black_box(unparse_arena_reused(&w.schema, &a_p_arena, &mut a_sink));
        }
        let au_ns = ta1.elapsed().as_secs_f64() * 1e9 / (iterations as f64);
        println!(
            "| {:<40} | {:>6.1} ns | {:>6.1} ns | {:>6.2}x   | {:>9} | {:>9} |",
            format!("{} parse", w.label),
            ap_ns,
            p_ns,
            ap_ns / p_ns.max(0.1),
            p_code_len,
            u_code_len,
        );
        println!(
            "| {:<40} | {:>6.1} ns | {:>6.1} ns | {:>6.2}x   | {:>9} | {:>9} |",
            format!("{} unparse", w.label),
            au_ns,
            u_ns,
            au_ns / u_ns.max(0.1),
            p_code_len,
            u_code_len,
        );
    }
    print!("{jsep}");
    Ok(())
}

/// Formats Gate E General-vs-Fused comparison rows into an ASCII table.
///
/// Renders columns for workload/op name, general mean latency, fused mean latency,
/// speedup factor (`Nx`), general/fused allocation counts, fused allocated bytes,
/// and `hits/fallbacks` fused-sequence counters.
///
/// # Arguments
/// - `rows`: Slice of `ControlledComparisonRow` telemetry entries to render.
///
/// # Returns
/// A newline-terminated ASCII table string ready for terminal output.
fn format_controlled_comparison_table(rows: &[ControlledComparisonRow]) -> String {
    let mut out = String::new();
    let sep = "+------------------------------------------+-----------+-----------+---------+------------+--------------+-------------+-------------+\n";
    out.push_str(sep);
    out.push_str("| Workload / Op                            | Gen Mean  | FusedMean | Speedup | Gen Allocs | Fused Allocs | Fused Bytes | Fused (H/F) |\n");
    out.push_str(sep);
    // Format each comparison row using fixed-width right-aligned numeric columns.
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

/// Formats Gate Q multi-workload latency and throughput results into a wide ASCII table.
///
/// Renders columns for workload/op name, measured iteration count, `mean`, `median`,
/// and `p95` latencies, operations per second (`o/s`), and byte bandwidth (`MB/s`).
///
/// # Arguments
/// - `results`: Slice of `BenchmarkResult` summaries produced by `benchmark_fallible_op`.
///
/// # Returns
/// A newline-terminated ASCII table string ready for terminal output.
fn format_wide_benchmark_table(results: &[BenchmarkResult]) -> String {
    let mut out = String::new();
    let sep = "+------------------------------------------+--------+-----------+-----------+-----------+--------------+-------------+\n";
    out.push_str(sep);
    out.push_str("| Workload / Op                            | Iters  | Mean      | Median    | p95       | Throughput   | Bandwidth   |\n");
    out.push_str(sep);
    // Emit one fixed-width table row per parse/unparse BenchmarkResult.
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

#[cfg(test)]
#[allow(clippy::panic)]
mod aud022_tests {
    use super::*;

    /// Verifies `AUD-022`: `with_alloc_tracking` clears `ALLOC_TRACKING` even on unwind and
    /// subsequent calls still run cleanly without mutex poisoning deadlocks.
    #[test]
    fn test_aud022_with_alloc_tracking_resets_flag_on_panic() {
        let panicked = std::panic::catch_unwind(|| {
            let _ = with_alloc_tracking(|| {
                assert!(ALLOC_TRACKING.load(Ordering::SeqCst));
                panic!("simulated workload panic");
            });
        });
        assert!(panicked.is_err());
        assert!(!ALLOC_TRACKING.load(Ordering::SeqCst));

        // Follow-up call must succeed cleanly despite the prior poisoned mutex.
        let (val, _, _) = with_alloc_tracking(|| 42usize);
        assert_eq!(val, 42);
        assert!(!ALLOC_TRACKING.load(Ordering::SeqCst));
    }
}
