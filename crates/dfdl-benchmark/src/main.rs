//! Command-line benchmark runner for AI-DFDL latency and throughput testing.
//!
//! Evaluates parse, unparse, and roundtrip latency on FakeTDL tactical data link assets,
//! validating byte accuracy and infoset conformance against reference XML datasets,
//! and comparing performance directly across Raw DFDL (interpreted engine)
//! and hand-written native Rust codecs.
//!
//! Standard reference: [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103), [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232), [FakeTDL DFDL Schema](https://github.com/DFDLSchemas/faketdl).

#![deny(missing_docs)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::process::ExitCode;
use std::sync::atomic::Ordering;

/// Lock-free pass-through allocator recording allocation counts and byte volume when tracking is active.
struct CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if dfdl_benchmark::workloads::ALLOC_TRACKING.load(Ordering::Relaxed) {
            dfdl_benchmark::workloads::ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            dfdl_benchmark::workloads::ALLOC_BYTES
                .fetch_add(layout.size() as u64, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if dfdl_benchmark::workloads::ALLOC_TRACKING.load(Ordering::Relaxed) {
            dfdl_benchmark::workloads::ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            dfdl_benchmark::workloads::ALLOC_BYTES
                .fetch_add(layout.size() as u64, Ordering::Relaxed);
        }
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if dfdl_benchmark::workloads::ALLOC_TRACKING.load(Ordering::Relaxed) {
            dfdl_benchmark::workloads::ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            dfdl_benchmark::workloads::ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

use dfdl_benchmark::{
    benchmark_fallible_op, benchmark_op, compile_faketdl_schema, data, format_benchmark_table,
    format_comparison_table, parse_faketdl, roundtrip_faketdl, unparse_faketdl, validate_infoset,
    workloads, FakeTdlFile, FakeTdlMessage,
};
use dfdl_core::kernel::{PortableValidator, ValidatorConfig, ValidatorPlan};
use dfdl_schema::SchemaCompiler;

const VALIDATOR_FAKETDL_TRACK_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format representation="binary" byteOrder="bigEndian" alignment="1"
                 alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                 encoding="US-ASCII" lengthUnits="bytes" binaryNumberRep="binary"
                 binaryFloatRep="ieee" binaryBooleanFalseRep="0" binaryBooleanTrueRep="1"
                 lengthKind="implicit"/>
    <xs:simpleType name="PointTypeEnum">
        <xs:restriction base="xs:string">
            <xs:enumeration value="S"/>
            <xs:enumeration value="W"/>
            <xs:enumeration value="E"/>
        </xs:restriction>
    </xs:simpleType>
    <xs:simpleType name="QualityEnum">
        <xs:restriction base="xs:string">
            <xs:enumeration value="E"/>
            <xs:enumeration value="A"/>
        </xs:restriction>
    </xs:simpleType>
    <xs:element name="fakeTDLTrack">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="msgType" type="xs:unsignedByte" fixed="84"/>
                <xs:element name="source" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5"/>
                <xs:element name="sendTime" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="3"/>
                <xs:element name="mustAck" type="xs:boolean" dfdl:lengthKind="explicit" dfdl:length="1"/>
                <xs:element name="messageID" type="xs:unsignedInt"/>
                <xs:element name="sourceLat" type="xs:float"/>
                <xs:element name="sourceLon" type="xs:float"/>
                <xs:element name="sourceElev" type="xs:short"/>
                <xs:element name="trackNum" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5"/>
                <xs:element name="time" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="3"/>
                <xs:element name="lat" type="xs:float"/>
                <xs:element name="lon" type="xs:float"/>
                <xs:element name="elev" type="xs:short"/>
                <xs:element name="pointType" type="PointTypeEnum" dfdl:lengthKind="explicit" dfdl:length="1"/>
                <xs:element name="quality" type="QualityEnum" dfdl:lengthKind="explicit" dfdl:length="1"/>
                <xs:element name="course" type="xs:unsignedShort"/>
                <xs:element name="speed" type="xs:unsignedShort"/>
                <xs:element name="padding" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="16"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

fn run() -> Result<(), String> {
    if std::env::args().any(|a| a == "--qualify") {
        let warmup = 500;
        let iterations = std::env::var("BENCH_ITERS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(5_000);
        return workloads::run_qualification(warmup, iterations);
    }

    println!("================================================================================");
    println!("                   AI-DFDL Tactical Messaging Latency Benchmark                  ");
    println!("                   Assets: OpenDFDL & DFDLSchemas / fakeTDL                     ");
    println!("================================================================================\n");

    println!("[1/5] Compiling FakeTDL schemas...");
    let t0 = std::time::Instant::now();
    let msg_schema =
        compile_faketdl_schema("fakeTDL").map_err(|e| format!("compile 'fakeTDL': {e}"))?;
    let file_schema = compile_faketdl_schema("fakeTDLFile")
        .map_err(|e| format!("compile 'fakeTDLFile': {e}"))?;
    println!(
        "      Compiled AST schemas in {:.2} ms\n",
        t0.elapsed().as_secs_f64() * 1000.0
    );

    println!("[2/5] Validating data roundtrips and reference XML infosets...");

    // Validate test_msg_01 (Raw DFDL)
    let (msg_doc, msg_bytes) = roundtrip_faketdl(&msg_schema, data::TEST_MSG_01_DAT)
        .map_err(|e| format!("roundtrip test_msg_01: {e}"))?;
    if msg_bytes.as_slice() != data::TEST_MSG_01_DAT {
        return Err(String::from("test_msg_01 binary roundtrip mismatch"));
    }
    validate_infoset(&msg_doc, data::TEST_MSG_01_XML)
        .map_err(|e| format!("test_msg_01 XML infoset validation: {e}"))?;
    println!("  [PASS] Raw DFDL: test_msg_01.dat (64B Track) roundtrip & XML verified");

    // Validate test_file_01 (Raw DFDL)
    let (file_doc, file_bytes) = roundtrip_faketdl(&file_schema, data::TEST_FILE_01_DAT)
        .map_err(|e| format!("roundtrip test_file_01: {e}"))?;
    if file_bytes.as_slice() != data::TEST_FILE_01_DAT {
        return Err(String::from("test_file_01 binary roundtrip mismatch"));
    }
    validate_infoset(&file_doc, data::TEST_FILE_01_XML)
        .map_err(|e| format!("test_file_01 XML infoset validation: {e}"))?;
    println!("  [PASS] Raw DFDL: test_file_01.dat (192B Multi-msg) roundtrip & XML verified");

    // Validate Native Rust codec
    let native_msg =
        FakeTdlMessage::decode(data::TEST_MSG_01_DAT).map_err(|e| format!("native test_msg_01: {e}"))?;
    if native_msg.encode().as_slice() != data::TEST_MSG_01_DAT {
        return Err(String::from("native test_msg_01 binary mismatch"));
    }

    let native_file =
        FakeTdlFile::decode(data::TEST_FILE_01_DAT).map_err(|e| format!("native test_file_01: {e}"))?;
    if native_file.encode().as_slice() != data::TEST_FILE_01_DAT {
        return Err(String::from("native test_file_01 binary mismatch"));
    }

    // Compile and verify Portable Binary Validator (Gate 7A) on exact 64-byte Track layout.
    let val_schema = SchemaCompiler::new()
        .compile_str(VALIDATOR_FAKETDL_TRACK_XSD)
        .map_err(|e| format!("compile validator Track schema: {e}"))?;
    let val_plan = ValidatorPlan::compile(&val_schema)
        .map_err(|rep| format!("validator capability rejected schema: {:?}", rep.first_reason()))?;
    let val_skipped = val_plan.skipped_field_count();
    let val_checked = val_plan.checked_field_count();
    let mut portable_validator = PortableValidator::new(val_plan, ValidatorConfig::default());
    let val_ok = portable_validator.validate(data::TEST_MSG_01_DAT);
    if !val_ok.is_valid || val_ok.consumed_bits != 512 {
        return Err(format!(
            "PortableValidator validation mismatch on test_msg_01: valid={}, consumed_bits={}",
            val_ok.is_valid, val_ok.consumed_bits
        ));
    }
    let mut bad_track = [0u8; 64];
    bad_track.copy_from_slice(data::TEST_MSG_01_DAT);
    bad_track[42] = b'Z'; // Invalid pointType enumeration byte
    if portable_validator.validate(&bad_track).is_valid {
        return Err(String::from("PortableValidator failed to reject invalid pointType byte"));
    }
    println!(
        "  [PASS] Portable Validator: 64B Track verified ({val_checked} checked, {val_skipped} skip-checked fields)"
    );
    println!("  [PASS] Native Rust Codec: byte-identical verification on all test assets\n");

    let warmup = 1_000;
    let iterations = std::env::var("BENCH_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10_000);

    println!("[3/5] Running Raw DFDL (Interpreted AST) benchmarks ({warmup} warmup, {iterations} iters)...");
    let b_raw_msg_parse = benchmark_fallible_op("Raw DFDL parse (64B Track)", 64, warmup, iterations, || {
        parse_faketdl(&msg_schema, data::TEST_MSG_01_DAT)
    })?;

    let b_raw_msg_unparse = benchmark_fallible_op("Raw DFDL unparse (64B Track)", 64, warmup, iterations, || {
        unparse_faketdl(&msg_schema, &msg_doc)
    })?;

    let b_raw_msg_rt = benchmark_fallible_op("Raw DFDL roundtrip (64B Track)", 64, warmup, iterations, || {
        roundtrip_faketdl(&msg_schema, data::TEST_MSG_01_DAT)
    })?;

    let b_raw_file_parse = benchmark_fallible_op("Raw DFDLFile parse (192B Multi)", 192, warmup, iterations, || {
        parse_faketdl(&file_schema, data::TEST_FILE_01_DAT)
    })?;

    let b_raw_file_unparse = benchmark_fallible_op("Raw DFDLFile unparse (192B Multi)", 192, warmup, iterations, || {
        unparse_faketdl(&file_schema, &file_doc)
    })?;

    let b_raw_file_rt = benchmark_fallible_op("Raw DFDLFile roundtrip (192B Multi)", 192, warmup, iterations, || {
        roundtrip_faketdl(&file_schema, data::TEST_FILE_01_DAT)
    })?;

    println!("\n[4/5] Running Portable Validator & Native Rust Codec benchmarks ({warmup} warmup, {iterations} iters)...");
    let b_val_msg = benchmark_fallible_op(
        "Portable Validator (64B Track)",
        64,
        warmup,
        iterations,
        || {
            let outcome = portable_validator.validate(data::TEST_MSG_01_DAT);
            if outcome.is_valid {
                Ok(outcome)
            } else {
                Err("PortableValidator returned invalid on TEST_MSG_01_DAT")
            }
        },
    )?;

    let b_native_msg_decode = benchmark_fallible_op("Native decode (64B Track)", 64, warmup, iterations, || {
        FakeTdlMessage::decode(data::TEST_MSG_01_DAT)
    })?;

    let b_native_msg_encode = benchmark_op("Native encode (64B Track)", 64, warmup, iterations, || {
        native_msg.encode()
    });

    let b_native_msg_rt = benchmark_fallible_op("Native roundtrip (64B Track)", 64, warmup, iterations, || {
        FakeTdlMessage::decode(data::TEST_MSG_01_DAT).map(|msg| msg.encode())
    })?;

    let b_native_file_decode = benchmark_fallible_op("NativeFile decode (192B Multi)", 192, warmup, iterations, || {
        FakeTdlFile::decode(data::TEST_FILE_01_DAT)
    })?;

    let b_native_file_encode = benchmark_op("NativeFile encode (192B Multi)", 192, warmup, iterations, || {
        native_file.encode()
    });

    let b_native_file_rt = benchmark_fallible_op("NativeFile roundtrip (192B Multi)", 192, warmup, iterations, || {
        FakeTdlFile::decode(data::TEST_FILE_01_DAT).map(|file| file.encode())
    })?;

    println!("\n[5/5] Benchmark Results & Performance Gap Summary:\n");

    println!("--- Raw DFDL (Interpreted AST Engine) Performance ---");
    let raw_results = [
        b_raw_msg_parse.clone(),
        b_raw_msg_unparse.clone(),
        b_raw_msg_rt.clone(),
        b_raw_file_parse.clone(),
        b_raw_file_unparse.clone(),
        b_raw_file_rt.clone(),
    ];
    print!("{}", format_benchmark_table(&raw_results));

    println!("\n--- Portable Binary Validator Performance (Zero Infoset Tree) ---");
    print!("{}", format_benchmark_table(std::slice::from_ref(&b_val_msg)));

    println!("\n--- Native Rust Codec Performance ---");
    let native_results = [
        b_native_msg_decode.clone(),
        b_native_msg_encode.clone(),
        b_native_msg_rt.clone(),
        b_native_file_decode.clone(),
        b_native_file_encode.clone(),
        b_native_file_rt.clone(),
    ];
    print!("{}", format_benchmark_table(&native_results));

    println!("\n--- Performance Gap Comparison (Raw DFDL vs Portable Validator / Native Rust) ---");
    let comparison_pairs = [
        ("Parse -> Portable Validator", &b_raw_msg_parse, &b_val_msg),
        ("Parse / Decode (64B Track)", &b_raw_msg_parse, &b_native_msg_decode),
        ("Unparse / Encode (64B Track)", &b_raw_msg_unparse, &b_native_msg_encode),
        ("Roundtrip (64B Track)", &b_raw_msg_rt, &b_native_msg_rt),
        ("File Parse / Decode (192B)", &b_raw_file_parse, &b_native_file_decode),
        ("File Unparse / Encode (192B)", &b_raw_file_unparse, &b_native_file_encode),
        ("File Roundtrip (192B)", &b_raw_file_rt, &b_native_file_rt),
    ];
    print!("{}", format_comparison_table(&comparison_pairs));

    println!("\nLatency testing, comparison, and data validation completed successfully.");
    Ok(())
}

fn main() -> ExitCode {
    if let Err(err) = run() {
        eprintln!("Benchmark failed: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
