use super::*;

/// Verifies JIT compilation and bit-exact native decoding of a 256-bit telemetry packet.
///
/// Exercises unsigned (`u8`, `u16`, `u32`, `u64`) and signed two's-complement (`i16`, `i32`)
/// big-endian fields, confirming `min_wire_bytes() == 32`, exact wire consumption, and
/// unaligned host slot retrieval via [`JitDecoder::get_value`].
///
/// # Normative References
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Big-Endian Binary Integers)
#[test]
fn test_telemetry_256bit_jit_decode() {
    // Arrange: compile the 32-byte telemetry schema and emit an aggressively optimized JIT decoder.
    let compiler = SchemaCompiler::compat();
    let schema = compiler
        .compile_str(TELEMETRY_256BIT_XSD)
        .expect("schema compile failed");

    let decoder = JitCompiler::compile(&schema, None).expect("JIT compile failed");
    // All 11 fields pack into 32 bytes with zero padding gaps.
    assert_eq!(decoder.min_wire_bytes(), 32);

    // Act: allocate the host record buffer (`record_size()` rounded to 8B) and run native decode.
    let payload = TELEMETRY_256BIT_PAYLOAD;
    let mut out_buf = vec![0u8; decoder.record_size()];
    let consumed = decoder
        .decode(&payload, &mut out_buf)
        .expect("decode failed");
    assert_eq!(consumed, 32);

    // Decode `[0..32)` wire payload into host record slots:
    // `sync` [0..2) BE -> u16, `msgId` [2..3) -> u8, `sequence` [3..7) BE -> u32,
    // `timestamp` [7..15) BE -> u64, `latitude` [15..19) BE -> i32,
    // `longitude` [19..23) BE -> i32, `altitude` [23..25) BE -> i16,
    // `velocity` [25..27) BE -> i16, `heading` [27..29) BE -> u16,
    // `status` [29..30) -> u8, `checksum` [30..32) BE -> u16.
    // Assert 1: 16-bit sync word (`0xEB90` big-endian) and 8-bit message ID (`0x42`).
    let sync: u16 = decoder.get_value(&out_buf, "sync").expect("sync missing");
    assert_eq!(sync, 0xEB90);

    // Message identifier byte at wire offset 2 (no byte swap required for 1-byte scalar).
    let msg_id: u8 = decoder.get_value(&out_buf, "msgId").expect("msgId missing");
    assert_eq!(msg_id, 0x42);

    // Assert 2: 32-bit sequence counter (`123456`) and 64-bit timestamp (`0x0000_018C_1234_5678`).
    let sequence: u32 = decoder
        .get_value(&out_buf, "sequence")
        .expect("sequence missing");
    assert_eq!(sequence, 123456);

    // 8-byte big-endian timestamp at wire bytes `[7..15)` -> Cranelift `bswap.i64`.
    let timestamp: u64 = decoder
        .get_value(&out_buf, "timestamp")
        .expect("timestamp missing");
    assert_eq!(timestamp, 0x0000_018C_1234_5678);

    // Assert 3: signed 32-bit two's-complement coordinates (positive `latitude`, negative `longitude`).
    let lat: i32 = decoder
        .get_value(&out_buf, "latitude")
        .expect("latitude missing");
    assert_eq!(lat, 45513232);

    // Negative 32-bit value `0xFD49_85F0` confirms big-endian byte swap preserves sign bit.
    let lon: i32 = decoder
        .get_value(&out_buf, "longitude")
        .expect("longitude missing");
    assert_eq!(lon, -45513232);

    // Assert 4: signed 16-bit kinematics (`altitude`, `velocity`) and unsigned tail fields.
    // Altitude `+3000` (`0x0BB8` BE) and velocity `+500` (`0x01F4` BE) read as `i16`.
    let alt: i16 = decoder
        .get_value(&out_buf, "altitude")
        .expect("altitude missing");
    assert_eq!(alt, 3000);

    // 16-bit signed velocity at wire bytes `[25..27)`.
    let vel: i16 = decoder
        .get_value(&out_buf, "velocity")
        .expect("velocity missing");
    assert_eq!(vel, 500);

    // 16-bit unsigned heading at wire bytes `[27..29)` (`0x00B4` = 180 deg).
    let heading: u16 = decoder
        .get_value(&out_buf, "heading")
        .expect("heading missing");
    assert_eq!(heading, 180);

    // 8-bit status flag at wire byte 29.
    let status: u8 = decoder
        .get_value(&out_buf, "status")
        .expect("status missing");
    assert_eq!(status, 1);

    // 16-bit trailing checksum (`0x1234`) at wire bytes `[30..32)`, verifying end-of-record bounds.
    let checksum: u16 = decoder
        .get_value(&out_buf, "checksum")
        .expect("checksum missing");
    assert_eq!(checksum, 0x1234);
}

/// Ignored microbenchmark measuring native decode throughput on the 256-bit telemetry record.
///
/// Executes 100,000 back-to-back [`JitDecoder::decode`] calls into a pre-allocated host
/// buffer and reports latency (ns/op), message rate (msgs/sec), and wire bandwidth (MB/s).
///
/// # Measurement Scope
/// Excludes schema compilation and Cranelift JIT codegen; measures steady-state native
/// `extern "C"` decode call overhead + 32-byte unaligned endian-swap transfers.
#[test]
#[ignore = "microbenchmark; run with --ignored --release"]
fn bench_telemetry_256bit_jit_decode() {
    // Arrange: compile decoder once outside the timed loop and pre-size output storage.
    let compiler = SchemaCompiler::compat();
    let schema = compiler
        .compile_str(TELEMETRY_256BIT_XSD)
        .expect("schema compile failed");
    let decoder = JitCompiler::compile(&schema, None).expect("JIT compile failed");
    let payload = TELEMETRY_256BIT_PAYLOAD;
    let mut out_buf = vec![0u8; decoder.record_size()];

    // Act: run tight zero-allocation decode loop over 100k iterations.
    let iters = 100_000;
    let t0 = Instant::now();
    for _ in 0..iters {
        let _ = decoder.decode(&payload, &mut out_buf);
    }
    // Compute and print per-operation latency and sustained wire throughput (32 B/msg -> MiB/s).
    let elapsed = t0.elapsed();
    let nanos_per_op = elapsed.as_nanos() as f64 / iters as f64;
    let ops_per_sec = iters as f64 / elapsed.as_secs_f64();
    println!(
        "\n[JIT Benchmark] Telemetry 256-bit: {:.2} ns/op ({:.0} msgs/sec, {:.2} MB/s)",
        nanos_per_op,
        ops_per_sec,
        (ops_per_sec * 32.0) / (1024.0 * 1024.0)
    );
}

/// Verifies native decoding of cross-byte, sub-byte MSB-first bitfields under register fusion.
///
/// Checks that the 24-bit packet in [`SUB_BYTE_BITFIELDS_XSD`] lowers to a 3-byte
/// wire footprint and decodes fields of width 2, 5, 3, 1, and 13 bits accurately without
/// adjacent-field bit bleeding.
///
/// # MSB-First Wire Bit Layout (`[0x99, 0xD0, 0x01]` = `0b10011001_11010000_00000001`)
/// ```text
/// Field       | Bit Span | Bits (MSB->LSB) | Expected
/// ------------+----------+-----------------+---------
/// wordFormat  | 0..2     | 10              | 2 (u8)
/// label       | 2..7     | 01100           | 12 (u8)
/// sublabel    | 7..10    | 1_11            | 7 (u8)
/// indicator   | 10..11   | 0               | 0 (u8)
/// code        | 11..24   | 10000_00000001  | 4097 (u16)
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Bit Alignment)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Bit-Length Binary Integers)
#[test]
fn test_sub_byte_bitfields_jit_decode() {
    // Arrange: compile bitfield schema; aggressive mode fuses all five bitfields into a 3-byte window.
    let compiler = SchemaCompiler::compat();
    let schema = compiler
        .compile_str(SUB_BYTE_BITFIELDS_XSD)
        .expect("schema compile failed");

    let decoder = JitCompiler::compile(&schema, None).expect("JIT compile failed");
    // Verify exact bit-sum: 2 + 5 + 3 + 1 + 13 = 24 bits = 3 wire bytes.
    assert_eq!(decoder.min_wire_bytes(), 3); // 2 + 5 + 3 + 1 + 13 = 24 bits = 3 bytes

    // Act: decode the 3-byte payload `[0x99, 0xD0, 0x01]` into the host record buffer.
    let payload = SUB_BYTE_BITFIELDS_PAYLOAD;
    let mut out_buf = vec![0u8; decoder.record_size()];
    let consumed = decoder
        .decode(&payload, &mut out_buf)
        .expect("decode failed");
    assert_eq!(consumed, 3);

    // Assert: verify each extracted bit-slice against the manual MSB-first bit decomposition.
    // Bits [0..2) of byte 0 (`10` binary = 2).
    let wf: u8 = decoder
        .get_value(&out_buf, "wordFormat")
        .expect("wordFormat");
    assert_eq!(wf, 2);

    // Bits [2..7) of byte 0 (`01100` binary = 12).
    let lbl: u8 = decoder.get_value(&out_buf, "label").expect("label");
    assert_eq!(lbl, 12);

    // Cross-byte bits [7..10) spanning byte 0 LSB and byte 1 MSBs (`111` binary = 7).
    let sub: u8 = decoder.get_value(&out_buf, "sublabel").expect("sublabel");
    assert_eq!(sub, 7);

    // Bit 10 (`0` binary = 0).
    let ind: u8 = decoder.get_value(&out_buf, "indicator").expect("indicator");
    assert_eq!(ind, 0);

    // Cross-byte bits [11..24) spanning byte 1 and byte 2 (`0x1001` = 4097).
    let code: u16 = decoder.get_value(&out_buf, "code").expect("code");
    assert_eq!(code, 4097);
}

/// Ignored microbenchmark measuring native decode latency for 24-bit sub-byte bitfields.
///
/// Exercises the fused register bit-extraction path over 100,000 iterations.
///
/// # Measurement Scope
/// Times only the compiled native decode pass on `[0x99, 0xD0, 0x01]` with zero heap
/// allocation inside the measurement loop.
#[test]
#[ignore = "microbenchmark; run with --ignored --release"]
fn bench_sub_byte_bitfields_jit_decode() {
    // Arrange: compile the 24-bit bitfield decoder and allocate reusable host storage.
    let compiler = SchemaCompiler::compat();
    let schema = compiler
        .compile_str(SUB_BYTE_BITFIELDS_XSD)
        .expect("schema compile failed");
    let decoder = JitCompiler::compile(&schema, None).expect("JIT compile failed");
    let payload = SUB_BYTE_BITFIELDS_PAYLOAD;
    let mut out_buf = vec![0u8; decoder.record_size()];

    // Act: run 100k decode iterations to measure fused bitfield extraction overhead.
    let iters = 100_000;
    let t0 = Instant::now();
    for _ in 0..iters {
        let _ = decoder.decode(&payload, &mut out_buf);
    }
    // Report per-message latency and throughput.
    let elapsed = t0.elapsed();
    let nanos_per_op = elapsed.as_nanos() as f64 / iters as f64;
    let ops_per_sec = iters as f64 / elapsed.as_secs_f64();
    println!(
        "[JIT Benchmark] Sub-byte Bitfields (24 bits): {:.2} ns/op ({:.0} msgs/sec)",
        nanos_per_op, ops_per_sec
    );
}

/// Verifies runtime slice-length error reporting for both [`JitDecoder`] and [`JitEncoder`].
///
/// Ensures undersized wire input buffers return [`JitError::BufferTooShort`] and undersized
/// destination buffers (host record on decode, wire buffer on encode) return
/// [`JitError::DestinationTooSmall`] with exact expected/required vs actual byte counts.
///
/// # Safety Invariant
/// Both `decode` and `encode` enforce these slice-length checks in safe Rust before entering
/// the generated Cranelift `extern "C"` function pointer, preventing out-of-bounds reads or
/// writes on raw `(src_ptr, dst_ptr)` arguments.
///
/// # Verified Error Mappings
/// - Decode with `wire.len() < min_wire_bytes()` -> `BufferTooShort { expected: 4, actual: 2 }`.
/// - Decode with `dst.len() < record_size()` -> `DestinationTooSmall { required: 8, actual: 1 }`.
/// - Encode with `wire_out.len() < min_wire_bytes()` -> `DestinationTooSmall { required: 4, actual: 1 }`.
#[test]
fn test_error_handling_bounds() {
    // Arrange: build a minimal 4-byte unsignedInt schema (`min_wire_bytes = 4`, `record_size = 8`).
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="MiniPacket">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="val" type="xs:unsignedInt" dfdl:length="4"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

    let compiler = SchemaCompiler::compat();
    let schema = compiler.compile_str(xsd).expect("schema compile failed");
    let decoder = JitCompiler::compile(&schema, None).expect("compile");

    // Case 1: wire slice shorter than `min_wire_bytes()` (2 < 4) triggers `BufferTooShort`.
    let short_payload = [0x01, 0x02];
    let mut out_buf = vec![0u8; 8];
    let err = decoder.decode(&short_payload, &mut out_buf).unwrap_err();
    assert_eq!(
        err,
        JitError::BufferTooShort {
            expected: 4,
            actual: 2,
        }
    );

    // Case 2: host record slice shorter than `record_size()` (1 < 8) triggers `DestinationTooSmall`.
    let valid_payload = [0x01, 0x02, 0x03, 0x04];
    let mut small_out = vec![0u8; 1];
    let err2 = decoder.decode(&valid_payload, &mut small_out).unwrap_err();
    assert_eq!(
        err2,
        JitError::DestinationTooSmall {
            required: 8,
            actual: 1,
        }
    );

    // Case 3: encoder wire destination shorter than `min_wire_bytes()` (1 < 4) triggers `DestinationTooSmall`.
    let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile");
    let mut small_wire = vec![0u8; 1];
    let err3 = encoder.encode(&out_buf, &mut small_wire).unwrap_err();
    assert_eq!(
        err3,
        JitError::DestinationTooSmall {
            required: 4,
            actual: 1,
        }
    );
}

/// Verifies bit-exact decode-then-encode roundtrip on the 256-bit telemetry packet.
///
/// Confirms that [`JitEncoder::encode`] serializes a decoded host record back into the
/// exact 32-byte big-endian wire representation without data loss or endianness inversion.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parse/Unparse Symmetry)
#[test]
fn test_telemetry_256bit_jit_encode_roundtrip() {
    // Arrange: compile both native decoder and encoder for `TelemetryPacket`.
    let compiler = SchemaCompiler::compat();
    let schema = compiler
        .compile_str(TELEMETRY_256BIT_XSD)
        .expect("schema compile failed");

    // Verify both encoder and decoder share the identical 32-byte host-field slot contract,
    // enabling direct zero-conversion encode from a decoded host record buffer.
    let decoder = JitCompiler::compile(&schema, None).expect("decoder compile failed");
    let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile failed");

    // Act: decode wire payload to host record (performing BE -> host endian swap per field),
    // then re-encode back to wire bytes (performing host -> BE endian swap per field).
    let payload = TELEMETRY_256BIT_PAYLOAD;
    let mut record_buf = vec![0u8; decoder.record_size()];
    decoder
        .decode(&payload, &mut record_buf)
        .expect("decode failed");

    // Allocate an exact 32-byte wire output slice matching `encoder.min_wire_bytes()`.
    let mut wire_out = vec![0u8; encoder.min_wire_bytes()];
    let written = encoder
        .encode(&record_buf, &mut wire_out)
        .expect("encode failed");
    // Assert: encoded byte count and payload bytes match the original wire input bit-for-bit.
    assert_eq!(written, 32);
    assert_eq!(
        wire_out.as_slice(),
        payload.as_slice(),
        "Bit-exact roundtrip failed!"
    );
}

/// Ignored microbenchmark measuring native encode throughput on the 256-bit telemetry record.
///
/// Pre-populates the host record buffer via a single decode, then times 100,000
/// [`JitEncoder::encode`] invocations.
///
/// # Measurement Scope
/// Measures steady-state native unparsing into a reusable 32-byte wire slice.
#[test]
#[ignore = "microbenchmark; run with --ignored --release"]
fn bench_telemetry_256bit_jit_encode() {
    // Arrange: compile codecs and populate `record_buf` once before benchmarking encode.
    let compiler = SchemaCompiler::compat();
    let schema = compiler
        .compile_str(TELEMETRY_256BIT_XSD)
        .expect("schema compile failed");
    let decoder = JitCompiler::compile(&schema, None).expect("decoder compile failed");
    let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile failed");
    let payload = TELEMETRY_256BIT_PAYLOAD;
    let mut record_buf = vec![0u8; decoder.record_size()];
    decoder
        .decode(&payload, &mut record_buf)
        .expect("decode failed");
    let mut wire_out = vec![0u8; encoder.min_wire_bytes()];

    // Act: measure 100k back-to-back native encode calls.
    let iters = 100_000;
    let t0 = Instant::now();
    for _ in 0..iters {
        let _ = encoder.encode(&record_buf, &mut wire_out);
    }
    // Print encode latency, message rate, and MB/s wire output throughput.
    let elapsed = t0.elapsed();
    let nanos_per_op = elapsed.as_nanos() as f64 / iters as f64;
    let ops_per_sec = iters as f64 / elapsed.as_secs_f64();
    println!(
        "\n[JIT Benchmark] Telemetry 256-bit Encode: {:.2} ns/op ({:.0} msgs/sec, {:.2} MB/s)",
        nanos_per_op,
        ops_per_sec,
        (ops_per_sec * 32.0) / (1024.0 * 1024.0)
    );
}

/// Verifies bit-exact decode-then-encode roundtrip for 24-bit sub-byte bitfields.
///
/// Ensures [`JitEncoder`] shifts and ORs every unaligned bitfield back into the exact
/// 3-byte MSB-first wire layout without corrupting neighboring bit positions.
///
/// # Normative References
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Bit-Length Binary Integers)
#[test]
fn test_sub_byte_bitfields_jit_encode_roundtrip() {
    // Arrange: compile decoder and encoder for `BitfieldPacket`.
    let compiler = SchemaCompiler::compat();
    let schema = compiler
        .compile_str(SUB_BYTE_BITFIELDS_XSD)
        .expect("schema compile failed");

    let decoder = JitCompiler::compile(&schema, None).expect("decoder compile failed");
    let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile failed");

    // Act: decode the 3-byte bitfield payload and encode it back into `wire_out`.
    let payload = SUB_BYTE_BITFIELDS_PAYLOAD;
    let mut record_buf = vec![0u8; decoder.record_size()];
    decoder
        .decode(&payload, &mut record_buf)
        .expect("decode failed");

    // Encode host fields back into a fresh 3-byte slice using fused bitfield packing.
    let mut wire_out = vec![0u8; encoder.min_wire_bytes()];
    let written = encoder
        .encode(&record_buf, &mut wire_out)
        .expect("encode failed");
    // Assert: all 24 wire bits roundtrip identically.
    assert_eq!(written, 3);
    assert_eq!(
        wire_out.as_slice(),
        payload.as_slice(),
        "Sub-byte bit-exact roundtrip failed!"
    );
}

/// Ignored microbenchmark measuring native encode throughput for 24-bit sub-byte bitfields.
///
/// Exercises fused register bitfield packing over 100,000 iterations.
///
/// # Measurement Scope
/// Measures steady-state native unparsing of five sub-byte fields into 3 wire bytes.
#[test]
#[ignore = "microbenchmark; run with --ignored --release"]
fn bench_sub_byte_bitfields_jit_encode() {
    // Arrange: compile codecs and decode fixture payload once into `record_buf`.
    let compiler = SchemaCompiler::compat();
    let schema = compiler
        .compile_str(SUB_BYTE_BITFIELDS_XSD)
        .expect("schema compile failed");
    let decoder = JitCompiler::compile(&schema, None).expect("decoder compile failed");
    let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile failed");
    let payload = SUB_BYTE_BITFIELDS_PAYLOAD;
    let mut record_buf = vec![0u8; decoder.record_size()];
    decoder
        .decode(&payload, &mut record_buf)
        .expect("decode failed");
    let mut wire_out = vec![0u8; encoder.min_wire_bytes()];

    // Act: execute 100k native encode calls.
    let iters = 100_000;
    let t0 = Instant::now();
    for _ in 0..iters {
        let _ = encoder.encode(&record_buf, &mut wire_out);
    }
    // Print encode latency and messages-per-second throughput.
    let elapsed = t0.elapsed();
    let nanos_per_op = elapsed.as_nanos() as f64 / iters as f64;
    let ops_per_sec = iters as f64 / elapsed.as_secs_f64();
    println!(
        "[JIT Benchmark] Sub-byte Bitfields Encode (24 bits): {:.2} ns/op ({:.0} msgs/sec)",
        nanos_per_op, ops_per_sec
    );
}

/// Verifies multi-cycle decode/encode idempotence on the 256-bit telemetry packet across
/// both [`JitOptimizationLevel::Standard`] and [`JitOptimizationLevel::Aggressive`].
///
/// Runs three consecutive roundtrips (`wire -> rec1 -> wire1 -> rec2 -> wire2 -> rec3 -> wire3`)
/// and asserts that both host record buffers (`rec1 == rec2 == rec3`) and serialized wire
/// slices (`original_wire == wire1 == wire2 == wire3`) reach a fixed point on cycle 1.
///
/// # Why Three Cycles?
/// Cycle 1 validates initial wire-to-host-to-wire fidelity, cycle 2 verifies deterministic
/// host-buffer layout without uninitialized padding drift, and cycle 3 confirms fixed-point
/// convergence across repeated codecs.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Infoset Parse/Unparse Symmetry)
#[test]
fn test_idempotence_telemetry_packet() {
    // Inline 32-byte telemetry schema matching `TELEMETRY_256BIT_XSD`.
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="TelemetryPacket">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="sync" type="xs:unsignedShort" dfdl:length="2"/>
                <xs:element name="msgId" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="sequence" type="xs:unsignedInt" dfdl:length="4"/>
                <xs:element name="timestamp" type="xs:unsignedLong" dfdl:length="8"/>
                <xs:element name="latitude" type="xs:int" dfdl:length="4"/>
                <xs:element name="longitude" type="xs:int" dfdl:length="4"/>
                <xs:element name="altitude" type="xs:short" dfdl:length="2"/>
                <xs:element name="velocity" type="xs:short" dfdl:length="2"/>
                <xs:element name="heading" type="xs:unsignedShort" dfdl:length="2"/>
                <xs:element name="status" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="checksum" type="xs:unsignedShort" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

    // Arrange: compile semantic schema and prepare canonical 32-byte input payload.
    let compiler = SchemaCompiler::compat();
    let schema = compiler.compile_str(xsd).expect("schema compile failed");

    let original_wire: [u8; 32] = [
        0xEB, 0x90, 0x42, 0x00, 0x01, 0xE2, 0x40, 0x00, 0x00, 0x01, 0x8C, 0x12, 0x34, 0x56, 0x78,
        0x02, 0xB6, 0x7A, 0x10, 0xFD, 0x49, 0x85, 0xF0, 0x0B, 0xB8, 0x01, 0xF4, 0x00, 0xB4, 0x01,
        0x12, 0x34,
    ];

    // Exercise both optimization pipelines to ensure bitfield/word coalescing preserves idempotence.
    for opt_level in [
        JitOptimizationLevel::Standard,
        JitOptimizationLevel::Aggressive,
    ] {
        let decoder = JitCompiler::compile_with_options(&schema, None, opt_level)
            .expect("decoder compile failed");
        let encoder = JitCompiler::compile_encoder_with_options(&schema, None, opt_level)
            .expect("encoder compile failed");

        // Cycle 1: wire -> rec1 -> wire1
        // Verify initial wire-to-host-to-wire roundtrip produces identical 32 wire bytes.
        let mut rec1 = vec![0u8; decoder.record_size()];
        let d1 = decoder
            .decode(&original_wire, &mut rec1)
            .expect("decode cycle 1");
        assert_eq!(d1, 32);

        // Encode `rec1` back to `wire1` and assert exact match with `original_wire`.
        let mut wire1 = vec![0u8; encoder.min_wire_bytes()];
        let e1 = encoder.encode(&rec1, &mut wire1).expect("encode cycle 1");
        assert_eq!(e1, 32);
        assert_eq!(
            wire1.as_slice(),
            original_wire.as_slice(),
            "Cycle 1 wire mismatch for {:?}",
            opt_level
        );

        // Cycle 2: wire1 -> rec2 -> wire2
        // Verify second decode yields byte-identical host record buffer `rec2 == rec1`.
        let mut rec2 = vec![0u8; decoder.record_size()];
        let d2 = decoder.decode(&wire1, &mut rec2).expect("decode cycle 2");
        assert_eq!(d2, 32);
        assert_eq!(rec2, rec1, "Cycle 2 record mismatch for {:?}", opt_level);

        // Encode `rec2` back to `wire2` and assert exact match with `wire1`.
        let mut wire2 = vec![0u8; encoder.min_wire_bytes()];
        let e2 = encoder.encode(&rec2, &mut wire2).expect("encode cycle 2");
        assert_eq!(e2, 32);
        assert_eq!(wire2, wire1, "Cycle 2 wire mismatch for {:?}", opt_level);

        // Cycle 3: wire2 -> rec3 -> wire3
        // Confirm steady-state convergence with no residual padding or dirty-bit drift.
        let mut rec3 = vec![0u8; decoder.record_size()];
        let d3 = decoder.decode(&wire2, &mut rec3).expect("decode cycle 3");
        assert_eq!(d3, 32);
        assert_eq!(rec3, rec2, "Cycle 3 record mismatch for {:?}", opt_level);

        // Encode `rec3` back to `wire3` and assert exact match with `wire2`.
        let mut wire3 = vec![0u8; encoder.min_wire_bytes()];
        let e3 = encoder.encode(&rec3, &mut wire3).expect("encode cycle 3");
        assert_eq!(e3, 32);
        assert_eq!(wire3, wire2, "Cycle 3 wire mismatch for {:?}", opt_level);
    }
}

/// Verifies multi-cycle decode/encode idempotence on cross-byte sub-byte bitfields under
/// both [`JitOptimizationLevel::Standard`] and [`JitOptimizationLevel::Aggressive`].
///
/// Confirms that both unfused per-field shifts (`Standard`) and fused enclosing-word
/// register packing (`Aggressive`) preserve all 24 bits across repeated cycles without
/// leaking padding or sign bits into adjacent fields.
///
/// # Verified Invariants
/// - Unfused `Standard` shifts and fused `Aggressive` bitfield register loads yield
///   identical host record bytes (`rec1 == rec2`).
/// - Re-encoding masks each scalar to its declared bit width (`2`, `5`, `3`, `1`, `13`)
///   so host byte representation produces `wire1 == wire2 == original_wire`.
///
/// # Normative References
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Bit-Length Binary Integers)
#[test]
fn test_idempotence_bitfield_packet() {
    // 24-bit sub-byte bitfield packet matching `SUB_BYTE_BITFIELDS_XSD`.
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bits"
                 representation="binary" lengthUnits="bits" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="BitfieldPacket">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="wordFormat" type="xs:unsignedByte" dfdl:length="2"/>
                <xs:element name="label" type="xs:unsignedByte" dfdl:length="5"/>
                <xs:element name="sublabel" type="xs:unsignedByte" dfdl:length="3"/>
                <xs:element name="indicator" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="code" type="xs:unsignedShort" dfdl:length="13"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

    // Arrange: compile semantic schema and prepare the 3-byte bitfield payload.
    let compiler = SchemaCompiler::compat();
    let schema = compiler.compile_str(xsd).expect("schema compile failed");

    let original_wire: [u8; 3] = [0x99, 0xD0, 0x01];

    // Test both unfused (`Standard`) and fused (`Aggressive`) bitfield codegen paths.
    for opt_level in [
        JitOptimizationLevel::Standard,
        JitOptimizationLevel::Aggressive,
    ] {
        let decoder = JitCompiler::compile_with_options(&schema, None, opt_level)
            .expect("decoder compile failed");
        let encoder = JitCompiler::compile_encoder_with_options(&schema, None, opt_level)
            .expect("encoder compile failed");

        // Cycle 1: wire -> rec1 -> wire1
        // Decode 3-byte wire into host buffer and re-encode back to 3 wire bytes.
        let mut rec1 = vec![0u8; decoder.record_size()];
        let d1 = decoder
            .decode(&original_wire, &mut rec1)
            .expect("decode cycle 1");
        assert_eq!(d1, 3);

        // Re-encode `rec1` into `wire1` and confirm bit-exact match with `[0x99, 0xD0, 0x01]`.
        let mut wire1 = vec![0u8; encoder.min_wire_bytes()];
        let e1 = encoder.encode(&rec1, &mut wire1).expect("encode cycle 1");
        assert_eq!(e1, 3);
        assert_eq!(
            wire1.as_slice(),
            original_wire.as_slice(),
            "Bitfield cycle 1 wire mismatch for {:?}",
            opt_level
        );

        // Cycle 2: wire1 -> rec2 -> wire2
        // Verify host record stability (`rec2 == rec1`) and wire stability (`wire2 == wire1`).
        let mut rec2 = vec![0u8; decoder.record_size()];
        let d2 = decoder.decode(&wire1, &mut rec2).expect("decode cycle 2");
        assert_eq!(d2, 3);
        assert_eq!(
            rec2, rec1,
            "Bitfield cycle 2 record mismatch for {:?}",
            opt_level
        );

        // Second encode cycle must produce identical `[0x99, 0xD0, 0x01]` wire output.
        let mut wire2 = vec![0u8; encoder.min_wire_bytes()];
        let e2 = encoder.encode(&rec2, &mut wire2).expect("encode cycle 2");
        assert_eq!(e2, 3);
        assert_eq!(
            wire2, wire1,
            "Bitfield cycle 2 wire mismatch for {:?}",
            opt_level
        );
    }
}

/// Verifies Cranelift `br_table` and linear choice dispatch, per-branch bounds checks,
/// non-colliding `UnknownBranch` sentinel decoding, and unaligned host slice access.
///
/// Covers two choice topologies:
/// 1. A 5-branch dense choice (`choiceBranchKey` `0..=4`) whose heterogeneous branch
///    wire sizes (`2..=9` bytes) exercise Cranelift jump-table dispatch and branch-specific
///    buffer-short guards:
/// ```text
/// Branch | Key | Fields            | Wire Bytes
/// -------+-----+-------------------+-----------
/// b0     | 0   | tag (u8), v0 (u8) | 2
/// b1     | 1   | tag1 (u8), v1(u16)| 3
/// b2     | 2   | tag2 (u8), v2(u32)| 5
/// b3     | 3   | tag3 (u8), v3(u32)| 5
/// b4     | 4   | tag4 (u8), v4(u64)| 9
/// ```
/// 2. A 2-branch sparse choice (`choiceBranchKey` `10` and `20`) using linear dispatch,
///    ensuring unknown wire tags `0`, `1`, `2` and invalid host discriminant `99` return
///    exact [`JitError::UnknownBranch`] values without colliding with `-1`/`-2` ABI sentinels.
///
/// # Normative References
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Branch Selection)
#[test]
fn test_choice_bounds_and_unknown_tag_codes_and_br_table() {
    // 5 dense branches (tags 0..=4) triggers Cranelift `br_table` dispatch and tests
    // heterogeneous branch lengths (branch 0 = 2 bytes, branch 4 = 9 bytes).
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="ChoiceMsg">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="body">
                    <xs:complexType>
                        <xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
                            <xs:element name="b0" dfdl:choiceBranchKey="0">
                                <xs:complexType>
                                    <xs:sequence>
                                        <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
                                        <xs:element name="v0" type="xs:unsignedByte" dfdl:length="1"/>
                                    </xs:sequence>
                                </xs:complexType>
                            </xs:element>
                            <xs:element name="b1" dfdl:choiceBranchKey="1">
                                <xs:complexType>
                                    <xs:sequence>
                                        <xs:element name="tag1" type="xs:unsignedByte" dfdl:length="1"/>
                                        <xs:element name="v1" type="xs:unsignedShort" dfdl:length="2"/>
                                    </xs:sequence>
                                </xs:complexType>
                            </xs:element>
                            <xs:element name="b2" dfdl:choiceBranchKey="2">
                                <xs:complexType>
                                    <xs:sequence>
                                        <xs:element name="tag2" type="xs:unsignedByte" dfdl:length="1"/>
                                        <xs:element name="v2" type="xs:unsignedInt" dfdl:length="4"/>
                                    </xs:sequence>
                                </xs:complexType>
                            </xs:element>
                            <xs:element name="b3" dfdl:choiceBranchKey="3">
                                <xs:complexType>
                                    <xs:sequence>
                                        <xs:element name="tag3" type="xs:unsignedByte" dfdl:length="1"/>
                                        <xs:element name="v3" type="xs:unsignedInt" dfdl:length="4"/>
                                    </xs:sequence>
                                </xs:complexType>
                            </xs:element>
                            <xs:element name="b4" dfdl:choiceBranchKey="4">
                                <xs:complexType>
                                    <xs:sequence>
                                        <xs:element name="tag4" type="xs:unsignedByte" dfdl:length="1"/>
                                        <xs:element name="v4" type="xs:unsignedLong" dfdl:length="8"/>
                                    </xs:sequence>
                                </xs:complexType>
                            </xs:element>
                        </xs:choice>
                    </xs:complexType>
                </xs:element>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

    // Arrange: compile the 5-branch dense choice schema (`keys 0..=4`).
    let compiler = SchemaCompiler::compat();
    let schema = compiler.compile_str(xsd).expect("schema compile");

    // Verify both optimization levels handle `br_table` bounds, unknown tags, and unaligned slices.
    for opt in [
        JitOptimizationLevel::Standard,
        JitOptimizationLevel::Aggressive,
    ] {
        let dec = JitCompiler::compile_with_options(&schema, None, opt).expect("dec");
        let enc = JitCompiler::compile_encoder_with_options(&schema, None, opt).expect("enc");

        // Short buffer matching long branch (tag=4 requires 9 bytes, supply 3 bytes): must error, no OOB read.
        // Global `min_wire_bytes` is 2 (branch `b0`), so prologue dispatch enters branch 4 before checking 9 bytes.
        let mut dst = vec![0u8; dec.record_size()];
        assert!(matches!(
            dec.decode(&[4, 0x11, 0x22], &mut dst),
            Err(JitError::BufferTooShort { .. })
        ));

        // Unknown tags (5, 255) return exact tag code without colliding with 0/-1/-2.
        // Tag `5` exceeds the `[0..=4]` `br_table` range; tag `255` tests the high u8 bound.
        assert_eq!(
            dec.decode(&[5, 0x00], &mut dst),
            Err(JitError::UnknownBranch { tag: 5 })
        );
        assert_eq!(
            dec.decode(&[0xFF, 0x00], &mut dst),
            Err(JitError::UnknownBranch { tag: 255 })
        );

        // Valid long branch roundtrip through br_table dispatch
        // Tag `4` selects branch `b4` (`tag4: u8` + `v4: u64` = 9 wire bytes).
        let wire_b4 = [4u8, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
        assert_eq!(dec.decode(&wire_b4, &mut dst).expect("decode b4"), 9);
        assert_eq!(
            dec.get_value::<u64>(&dst, "v4"),
            Some(0x0102_0304_0506_0708)
        );

        // Unaligned destination slice offset test (&mut buf[1..])
        // Confirms Cranelift unaligned memory flags allow 1-byte-aligned host slices safely.
        let rec_sz = dec.record_size();
        let mut raw = vec![0xAAu8; rec_sz.saturating_add(3)];
        if let Some(unaligned_dst) = raw.get_mut(1..1usize.saturating_add(rec_sz)) {
            // Decode directly into odd-addressed `&mut raw[1..]` host slice.
            assert_eq!(
                dec.decode(&wire_b4, unaligned_dst)
                    .expect("unaligned decode"),
                9
            );
            assert_eq!(
                dec.get_value::<u64>(unaligned_dst, "v4"),
                Some(0x0102_0304_0506_0708)
            );
            // Mutate `v4` in-place via unaligned host setter and re-encode to wire.
            assert!(enc.set_value::<u64>(unaligned_dst, "v4", 0x1122_3344_5566_7788));
            let mut out_wire = vec![0u8; 9];
            assert_eq!(
                enc.encode(unaligned_dst, &mut out_wire).expect("encode b4"),
                9
            );
            assert_eq!(
                out_wire,
                [4, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]
            );
        }
    }

    // Also verify 2-branch non-zero tags (linear dispatch) do not collide with tag 0/1/2 on error
    // Sparse keys (`10`, `20`) bypass `br_table` and emit sequential compare-and-branch checks.
    let xsd_nonzero = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="TagCheck">
        <xs:complexType>
            <xs:sequence>
                <xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
                    <xs:element name="a" type="xs:unsignedShort" dfdl:length="2" dfdl:choiceBranchKey="10"/>
                    <xs:element name="b" type="xs:unsignedShort" dfdl:length="2" dfdl:choiceBranchKey="20"/>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    let schema_nz = compiler.compile_str(xsd_nonzero).expect("schema nz");
    let dec_nz = JitCompiler::compile(&schema_nz, None).expect("dec nz");
    let enc_nz = JitCompiler::compile_encoder(&schema_nz, None).expect("enc nz");
    let mut dst_nz = vec![0u8; dec_nz.record_size()];
    // Tags 0, 1, and 2 map to `-1000`, `-1001`, `-1002` in the C ABI, distinct from `-1` / `-2`.
    for bad_tag in [0u8, 1u8, 2u8] {
        assert_eq!(
            dec_nz.decode(&[bad_tag, 0], &mut dst_nz),
            Err(JitError::UnknownBranch {
                tag: u64::from(bad_tag)
            })
        );
    }
    // Bad discriminant in encoder (e.g., 99) also reports exact UnknownBranch without colliding
    // Overwrite `[0..4)` host discriminant slot directly with invalid discriminant `99`.
    if let Some(slot) = dst_nz.get_mut(..4) {
        slot.copy_from_slice(&99u32.to_ne_bytes());
    }
    let mut wire_nz = vec![0u8; 2];
    assert_eq!(
        enc_nz.encode(&dst_nz, &mut wire_nz),
        Err(JitError::UnknownBranch { tag: 99 })
    );
}
