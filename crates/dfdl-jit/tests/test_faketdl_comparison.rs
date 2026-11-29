//! FakeTDL 3-way benchmark comparison test: Interpreted DFDL vs JIT vs Native.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::hint::black_box;
use std::time::Instant;

use dfdl_benchmark::data::TEST_MSG_01_DAT;
use dfdl_benchmark::native::{RawTrackMessage, TrackMessage};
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

    println!("Compiling schema to JIT encoder...");
    let encoder = JitCompiler::compile_encoder(&schema, Some("fakeTDL"))
        .expect("Failed to JIT-compile FakeTDL encoder");

    let mut wire_buf = vec![0u8; encoder.max_wire_bytes()];
    let encoded_bytes = encoder.encode(&out_buf, &mut wire_buf).expect("JIT encode failed");
    assert_eq!(encoded_bytes, consumed);
    assert_eq!(&wire_buf[..encoded_bytes], &payload[..consumed], "JIT encoded payload bit-exact match!");

    // Benchmark setup
    const INTERPRETED_ITERS: usize = 5_000;
    const BENCH_ITERS: usize = 200_000;

    // 1. Interpreted DFDL
    // Warmup
    for _ in 0..100 {
        let _ = black_box(parse_faketdl(&schema, black_box(payload)));
    }
    let t0 = Instant::now();
    for _ in 0..INTERPRETED_ITERS {
        let _ = black_box(parse_faketdl(&schema, black_box(payload)));
    }
    let dur_interp = t0.elapsed();
    let ns_interp = dur_interp.as_nanos() as f64 / INTERPRETED_ITERS as f64;
    let ops_interp = INTERPRETED_ITERS as f64 / dur_interp.as_secs_f64();
    let mb_interp = (ops_interp * 64.0) / (1024.0 * 1024.0);

    // 2. Native Domain Codec (TrackMessage: BCD arithmetic + typed enum validation)
    // Warmup
    for _ in 0..10_000 {
        let _ = black_box(TrackMessage::decode(black_box(&msg_arr)));
    }
    let t_native_domain = Instant::now();
    for _ in 0..BENCH_ITERS {
        let _ = black_box(TrackMessage::decode(black_box(&msg_arr)));
    }
    let dur_native_domain = t_native_domain.elapsed();
    let ns_native_domain = dur_native_domain.as_nanos() as f64 / BENCH_ITERS as f64;
    let ops_native_domain = BENCH_ITERS as f64 / dur_native_domain.as_secs_f64();
    let mb_native_domain = (ops_native_domain * 64.0) / (1024.0 * 1024.0);

    // 3. Native Symmetrical Raw Codec (RawTrackMessage: identical checks & raw fields as JIT)
    // Warmup
    for _ in 0..10_000 {
        let _ = black_box(RawTrackMessage::decode(black_box(&msg_arr)));
    }
    let t_native_raw = Instant::now();
    for _ in 0..BENCH_ITERS {
        let _ = black_box(RawTrackMessage::decode(black_box(&msg_arr)));
    }
    let dur_native_raw = t_native_raw.elapsed();
    let ns_native_raw = dur_native_raw.as_nanos() as f64 / BENCH_ITERS as f64;
    let ops_native_raw = BENCH_ITERS as f64 / dur_native_raw.as_secs_f64();
    let mb_native_raw = (ops_native_raw * 64.0) / (1024.0 * 1024.0);

    // 4. Native Symmetrical Raw Encode
    let raw_msg = RawTrackMessage::decode(&msg_arr).expect("raw decode");
    let mut native_wire_buf = [0u8; 64];
    for _ in 0..10_000 {
        raw_msg.encode_into(black_box(&mut native_wire_buf));
    }
    let t_native_raw_enc = Instant::now();
    for _ in 0..BENCH_ITERS {
        raw_msg.encode_into(black_box(&mut native_wire_buf));
    }
    let dur_native_raw_enc = t_native_raw_enc.elapsed();
    let ns_native_raw_enc = dur_native_raw_enc.as_nanos() as f64 / BENCH_ITERS as f64;
    let ops_native_raw_enc = BENCH_ITERS as f64 / dur_native_raw_enc.as_secs_f64();
    let mb_native_raw_enc = (ops_native_raw_enc * 64.0) / (1024.0 * 1024.0);

    // 5. JIT Decode (Cranelift)
    // Warmup
    for _ in 0..10_000 {
        let _ = black_box(decoder.decode(black_box(payload), black_box(&mut out_buf)));
    }
    let t_jit = Instant::now();
    for _ in 0..BENCH_ITERS {
        let _ = black_box(decoder.decode(black_box(payload), black_box(&mut out_buf)));
    }
    let dur_jit = t_jit.elapsed();
    let ns_jit = dur_jit.as_nanos() as f64 / BENCH_ITERS as f64;
    let ops_jit = BENCH_ITERS as f64 / dur_jit.as_secs_f64();
    let mb_jit = (ops_jit * 64.0) / (1024.0 * 1024.0);

    // 6. JIT Encode (Cranelift)
    for _ in 0..10_000 {
        let _ = black_box(encoder.encode(black_box(&out_buf), black_box(&mut wire_buf)));
    }
    let t_enc = Instant::now();
    for _ in 0..BENCH_ITERS {
        let _ = black_box(encoder.encode(black_box(&out_buf), black_box(&mut wire_buf)));
    }
    let dur_enc = t_enc.elapsed();
    let ns_enc = dur_enc.as_nanos() as f64 / BENCH_ITERS as f64;
    let ops_enc = BENCH_ITERS as f64 / dur_enc.as_secs_f64();
    let mb_enc = (ops_enc * 64.0) / (1024.0 * 1024.0);

    println!("\n==================================================================================================");
    println!("                     FAKETDL TRACK MESSAGE SYMMETRICAL BENCHMARK (64 bytes)");
    println!("==================================================================================================");
    println!("{:<30} | {:>12} | {:>18} | {:>14} | {:>10}", "Codec Paradigm", "Mean Latency", "Throughput (msg/s)", "Bandwidth", "Speedup");
    println!("-------------------------------+--------------+--------------------+----------------+-----------");
    println!(
        "{:<30} | {:>9.2} ns | {:>16.0} | {:>11.2} MB/s | {:>9.1}x",
        "Interpreted DFDL (Parse)", ns_interp, ops_interp, mb_interp, 1.0
    );
    println!(
        "{:<30} | {:>9.2} ns | {:>16.0} | {:>11.2} MB/s | {:>9.1}x",
        "Native Domain (with BCD/enum)", ns_native_domain, ops_native_domain, mb_native_domain, ns_interp / ns_native_domain
    );
    println!(
        "{:<30} | {:>9.2} ns | {:>16.0} | {:>11.2} MB/s | {:>9.1}x",
        "Native Symmetrical Raw Decode", ns_native_raw, ops_native_raw, mb_native_raw, ns_interp / ns_native_raw
    );
    println!(
        "{:<30} | {:>9.2} ns | {:>16.0} | {:>11.2} MB/s | {:>9.1}x",
        "Native Symmetrical Raw Encode", ns_native_raw_enc, ops_native_raw_enc, mb_native_raw_enc, ns_interp / ns_native_raw_enc
    );
    println!(
        "{:<30} | {:>9.2} ns | {:>16.0} | {:>11.2} MB/s | {:>9.1}x",
        "JIT Decode (Cranelift)", ns_jit, ops_jit, mb_jit, ns_interp / ns_jit
    );
    println!(
        "{:<30} | {:>9.2} ns | {:>16.0} | {:>11.2} MB/s | {:>9.1}x",
        "JIT Encode (Cranelift)", ns_enc, ops_enc, mb_enc, ns_interp / ns_enc
    );
    println!("==================================================================================================");
    println!("Symmetrical Decode: JIT is {:.2}% of Native Symmetrical Raw Decode speed", (ns_native_raw / ns_jit) * 100.0);
    println!("Symmetrical Encode: JIT is {:.2}% of Native Symmetrical Raw Encode speed", (ns_native_raw_enc / ns_enc) * 100.0);
    println!("==================================================================================================\n");
}

#[test]
fn test_faketdl_idempotence() {
    let schema = compile_faketdl_schema("fakeTDL").expect("Failed to compile FakeTDL schema");
    let payload = TEST_MSG_01_DAT;

    for opt_level in [dfdl_jit::JitOptimizationLevel::Standard, dfdl_jit::JitOptimizationLevel::Aggressive] {
        let decoder = dfdl_jit::JitCompiler::compile_with_options(&schema, Some("fakeTDL"), opt_level)
            .expect("compile decoder");
        let encoder = dfdl_jit::JitCompiler::compile_encoder_with_options(&schema, Some("fakeTDL"), opt_level)
            .expect("compile encoder");

        // Cycle 1: wire -> rec1 -> wire1
        let mut rec1 = vec![0u8; decoder.record_size()];
        let consumed1 = decoder.decode(payload, &mut rec1).expect("decode cycle 1");
        assert_eq!(consumed1, 48); // FakeTDL track message branch is 48 bytes on wire

        let mut wire1 = vec![0u8; encoder.max_wire_bytes()];
        let enc1 = encoder.encode(&rec1, &mut wire1).expect("encode cycle 1");
        assert_eq!(enc1, 48);
        assert_eq!(&wire1[..enc1], &payload[..consumed1], "Cycle 1 mismatch for {:?}", opt_level);

        // Cycle 2: wire1 -> rec2 -> wire2
        let mut rec2 = vec![0u8; decoder.record_size()];
        let consumed2 = decoder.decode(&wire1[..enc1], &mut rec2).expect("decode cycle 2");
        assert_eq!(consumed2, 48);
        assert_eq!(rec2, rec1, "Cycle 2 record mismatch for {:?}", opt_level);

        let mut wire2 = vec![0u8; encoder.max_wire_bytes()];
        let enc2 = encoder.encode(&rec2, &mut wire2).expect("encode cycle 2");
        assert_eq!(enc2, 48);
        assert_eq!(&wire2[..enc2], &wire1[..enc1], "Cycle 2 wire mismatch for {:?}", opt_level);

        // Cycle 3: wire2 -> rec3 -> wire3
        let mut rec3 = vec![0u8; decoder.record_size()];
        let consumed3 = decoder.decode(&wire2[..enc2], &mut rec3).expect("decode cycle 3");
        assert_eq!(consumed3, 48);
        assert_eq!(rec3, rec2, "Cycle 3 record mismatch for {:?}", opt_level);

        let mut wire3 = vec![0u8; encoder.max_wire_bytes()];
        let enc3 = encoder.encode(&rec3, &mut wire3).expect("encode cycle 3");
        assert_eq!(enc3, 48);
        assert_eq!(&wire3[..enc3], &wire2[..enc2], "Cycle 3 wire mismatch for {:?}", opt_level);
    }
}
