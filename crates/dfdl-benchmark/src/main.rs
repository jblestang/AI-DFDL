//! Command-line benchmark runner for AI-DFDL latency and throughput testing.
//!
//! Evaluates parse, unparse, and roundtrip latency on FakeTDL tactical data link assets,
//! validating byte accuracy and infoset conformance against reference XML datasets,
//! and comparing performance directly across Raw DFDL (interpreted engine)
//! and hand-written native Rust codecs.
//!
//! Standard reference: [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103), [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232), [FakeTDL DFDL Schema](https://github.com/DFDLSchemas/faketdl).

#![deny(missing_docs)]

use std::process::ExitCode;

use dfdl_benchmark::{
    benchmark_op, compile_faketdl_schema, data, format_benchmark_table, format_comparison_table,
    parse_faketdl, roundtrip_faketdl, unparse_faketdl, validate_infoset, FakeTdlFile,
    FakeTdlMessage,
};

fn run() -> Result<(), String> {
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
    println!("  [PASS] Native Rust Codec: byte-identical verification on all test assets\n");

    let warmup = 1_000;
    let iterations = std::env::var("BENCH_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10_000);

    println!("[3/5] Running Raw DFDL (Interpreted AST) benchmarks ({warmup} warmup, {iterations} iters)...");
    let b_raw_msg_parse = benchmark_op("Raw DFDL parse (64B Track)", 64, warmup, iterations, || {
        let _ = parse_faketdl(&msg_schema, data::TEST_MSG_01_DAT);
    });

    let b_raw_msg_unparse = benchmark_op("Raw DFDL unparse (64B Track)", 64, warmup, iterations, || {
        let _ = unparse_faketdl(&msg_schema, &msg_doc);
    });

    let b_raw_msg_rt = benchmark_op("Raw DFDL roundtrip (64B Track)", 64, warmup, iterations, || {
        let _ = roundtrip_faketdl(&msg_schema, data::TEST_MSG_01_DAT);
    });

    let b_raw_file_parse = benchmark_op("Raw DFDLFile parse (192B Multi)", 192, warmup, iterations, || {
        let _ = parse_faketdl(&file_schema, data::TEST_FILE_01_DAT);
    });

    let b_raw_file_unparse = benchmark_op("Raw DFDLFile unparse (192B Multi)", 192, warmup, iterations, || {
        let _ = unparse_faketdl(&file_schema, &file_doc);
    });

    let b_raw_file_rt = benchmark_op("Raw DFDLFile roundtrip (192B Multi)", 192, warmup, iterations, || {
        let _ = roundtrip_faketdl(&file_schema, data::TEST_FILE_01_DAT);
    });

    println!("\n[4/5] Running Native Rust Codec benchmarks ({warmup} warmup, {iterations} iters)...");
    let b_native_msg_decode = benchmark_op("Native decode (64B Track)", 64, warmup, iterations, || {
        let _ = FakeTdlMessage::decode(data::TEST_MSG_01_DAT);
    });

    let b_native_msg_encode = benchmark_op("Native encode (64B Track)", 64, warmup, iterations, || {
        let _ = native_msg.encode();
    });

    let b_native_msg_rt = benchmark_op("Native roundtrip (64B Track)", 64, warmup, iterations, || {
        if let Ok(msg) = FakeTdlMessage::decode(data::TEST_MSG_01_DAT) {
            let _ = msg.encode();
        }
    });

    let b_native_file_decode = benchmark_op("NativeFile decode (192B Multi)", 192, warmup, iterations, || {
        let _ = FakeTdlFile::decode(data::TEST_FILE_01_DAT);
    });

    let b_native_file_encode = benchmark_op("NativeFile encode (192B Multi)", 192, warmup, iterations, || {
        let _ = native_file.encode();
    });

    let b_native_file_rt = benchmark_op("NativeFile roundtrip (192B Multi)", 192, warmup, iterations, || {
        if let Ok(file) = FakeTdlFile::decode(data::TEST_FILE_01_DAT) {
            let _ = file.encode();
        }
    });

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

    println!("\n--- Performance Gap Comparison (Raw DFDL vs Native Rust) ---");
    let comparison_pairs = [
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
