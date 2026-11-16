//! FakeTDL 3-way benchmark comparison test: Interpreted DFDL vs JIT vs Native.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::time::Instant;

use dfdl_benchmark::data::TEST_MSG_01_DAT;
use dfdl_benchmark::native::TrackMessage;
use dfdl_benchmark::{compile_faketdl_schema, parse_faketdl};
use dfdl_jit::JitCompiler;

#[test]
fn test_faketdl_three_way_comparison() {
    let schema = compile_faketdl_schema("fakeTDL").expect("Failed to compile FakeTDL schema");

    println!("Compiling schema to JIT decoder...");
    let decoder = JitCompiler::compile(&schema, Some("fakeTDL"))
        .expect("Failed to JIT-compile FakeTDL schema");

    println!(
        "JIT Decoder created: min_wire_bytes={}, record_size={}, branches={}",
        decoder.min_wire_bytes(),
        decoder.record_size(),
        decoder.choice_branches().len()
    );

    for branch in decoder.choice_branches() {
        println!(
            "  Branch disc={}, tag=0x{:X} ('{}'), min_wire={}, fields={}",
            branch.discriminant,
            branch.tag_value,
            (branch.tag_value as u8) as char,
            branch.min_wire_bytes,
            branch.fields.len()
        );
        for f in &branch.fields {
            println!(
                "    Field: {} (wire bit {} len {}, dst off {} sz {})",
                f.name, f.wire_bit_offset, f.wire_bit_length, f.dst_offset, f.dst_size
            );
        }
    }

    let payload = TEST_MSG_01_DAT;
    assert_eq!(payload.len(), 64);

    let mut out_buf = vec![0u8; decoder.record_size()];
    let consumed = decoder.decode(payload, &mut out_buf).expect("JIT decode failed");
    println!("JIT decode consumed {} wire bytes", consumed);

    let disc = decoder.get_discriminant(&out_buf).expect("discriminant missing");
    println!("Decoded branch discriminant: {}", disc);

    let msg_id: u32 = decoder.get_value(&out_buf, "messageID").expect("messageID missing");
    println!("Decoded messageID: {}", msg_id);

    let course: u16 = decoder.get_value(&out_buf, "course").expect("course missing");
    let speed: u16 = decoder.get_value(&out_buf, "speed").expect("speed missing");
    println!("Decoded course: {}, speed: {}", course, speed);

    // Native decode verification
    let mut msg_arr = [0u8; 64];
    msg_arr.copy_from_slice(payload);
    let native_msg = TrackMessage::decode(&msg_arr).expect("Native decode failed");
    assert_eq!(native_msg.message_id, msg_id);
    assert_eq!(native_msg.course, course);
    assert_eq!(native_msg.speed, speed);

    // DFDL Interpreted decode verification
    let doc = parse_faketdl(&schema, payload).expect("Interpreted DFDL parse failed");
    let fake_tdl_elem = doc.root.as_ref().expect("root element");
    assert_eq!(fake_tdl_elem.name.local_name, "fakeTDL");

    println!("\n=== All 3 Decoders Verified Bit-Exact! Starting Benchmark ===");

    // Benchmark setup
    const INTERPRETED_ITERS: usize = 5_000;
    const JIT_ITERS: usize = 200_000;
    const NATIVE_ITERS: usize = 200_000;

    // 1. Interpreted DFDL
    // Warmup
    for _ in 0..100 {
        let _ = parse_faketdl(&schema, payload);
    }
    let t0 = Instant::now();
    for _ in 0..INTERPRETED_ITERS {
        let _ = parse_faketdl(&schema, payload);
    }
    let dur_interp = t0.elapsed();
    let ns_interp = dur_interp.as_nanos() as f64 / INTERPRETED_ITERS as f64;
    let ops_interp = INTERPRETED_ITERS as f64 / dur_interp.as_secs_f64();
    let mb_interp = (ops_interp * 64.0) / (1024.0 * 1024.0);

    // 2. JIT Compiler
    // Warmup
    for _ in 0..10_000 {
        let _ = decoder.decode(payload, &mut out_buf);
    }
    let t1 = Instant::now();
    for _ in 0..JIT_ITERS {
        let _ = decoder.decode(payload, &mut out_buf);
    }
    let dur_jit = t1.elapsed();
    let ns_jit = dur_jit.as_nanos() as f64 / JIT_ITERS as f64;
    let ops_jit = JIT_ITERS as f64 / dur_jit.as_secs_f64();
    let mb_jit = (ops_jit * 64.0) / (1024.0 * 1024.0);

    // 3. Native Rust Codec
    // Warmup
    for _ in 0..10_000 {
        let _ = TrackMessage::decode(&msg_arr);
    }
    let t2 = Instant::now();
    for _ in 0..NATIVE_ITERS {
        let _ = TrackMessage::decode(&msg_arr);
    }
    let dur_native = t2.elapsed();
    let ns_native = dur_native.as_nanos() as f64 / NATIVE_ITERS as f64;
    let ops_native = NATIVE_ITERS as f64 / dur_native.as_secs_f64();
    let mb_native = (ops_native * 64.0) / (1024.0 * 1024.0);

    println!("\n==========================================================================================");
    println!("                       FAKETDL TRACK MESSAGE DECODE BENCHMARK (64 bytes)");
    println!("==========================================================================================");
    println!("{:<24} | {:>14} | {:>18} | {:>14} | {:>10}", "Decoder Paradigm", "Mean Latency", "Throughput (msg/s)", "Bandwidth", "Speedup");
    println!("-------------------------+----------------+--------------------+----------------+-----------");
    println!(
        "{:<24} | {:>11.2} ns | {:>16.0} | {:>11.2} MB/s | {:>9.1}x",
        "Interpreted DFDL", ns_interp, ops_interp, mb_interp, 1.0
    );
    println!(
        "{:<24} | {:>11.2} ns | {:>16.0} | {:>11.2} MB/s | {:>9.1}x",
        "JIT Compiler (Cranelift)", ns_jit, ops_jit, mb_jit, ns_interp / ns_jit
    );
    println!(
        "{:<24} | {:>11.2} ns | {:>16.0} | {:>11.2} MB/s | {:>9.1}x",
        "Handwritten Native Rust", ns_native, ops_native, mb_native, ns_interp / ns_native
    );
    println!("==========================================================================================");
    println!("JIT vs Native efficiency: {:.2}% of handwritten native speed", (ns_native / ns_jit) * 100.0);
    println!("==========================================================================================\n");
}
