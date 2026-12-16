//! JIT compiler for DFDL binary formats powered by Cranelift.
//!
//! Provides near-native, zero-heap-allocation decoding for fixed and structured binary
//! protocols by compiling DFDL schema layouts directly into native machine code.
//!
//! Normative reference: [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168), [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170).

#![deny(missing_docs)]

pub mod compiler;
pub mod error;
pub mod hybrid;
pub mod layout;
pub mod optimizer;

pub use compiler::{
    compile_encoder, compile_encoder_with_options, compile_record, compile_record_with_options,
    JitDecoder, JitEncoder, JitScalar,
};
pub use error::{JitError, JitResult};
pub use hybrid::{HybridRuntime, JitEligibility, SubtreeEligibility};
pub use layout::{JitArrayMeta, JitBranchLayout, JitFieldMeta, JitRecordLayout};
pub use optimizer::{JitOptimizationLevel, JitOptimizer, OptimizedOp, OptimizedPlan};

use dfdl_core::schema::semantic::SemanticSchema;

/// High-level JIT compiler interface.
pub struct JitCompiler;

impl JitCompiler {
    /// Compiles a binary [`SemanticSchema`] into an executable native [`JitDecoder`] with aggressive optimizations.
    ///
    /// # Errors
    /// Returns [`JitError`] if schema analysis or machine code compilation fails.
    pub fn compile(schema: &SemanticSchema, root_name: Option<&str>) -> JitResult<JitDecoder> {
        Self::compile_with_options(schema, root_name, JitOptimizationLevel::Aggressive)
    }

    /// Compiles a binary [`SemanticSchema`] into an executable native [`JitDecoder`] with specified optimization level.
    ///
    /// # Errors
    /// Returns [`JitError`] if schema analysis or machine code compilation fails.
    pub fn compile_with_options(
        schema: &SemanticSchema,
        root_name: Option<&str>,
        opt_level: JitOptimizationLevel,
    ) -> JitResult<JitDecoder> {
        let layout = JitRecordLayout::from_schema(schema, root_name)?;
        compile_record_with_options(layout, opt_level)
    }

    /// Compiles a binary [`SemanticSchema`] into an executable native [`JitEncoder`] with aggressive optimizations.
    ///
    /// # Errors
    /// Returns [`JitError`] if schema analysis or machine code compilation fails.
    pub fn compile_encoder(
        schema: &SemanticSchema,
        root_name: Option<&str>,
    ) -> JitResult<JitEncoder> {
        Self::compile_encoder_with_options(schema, root_name, JitOptimizationLevel::Aggressive)
    }

    /// Compiles a binary [`SemanticSchema`] into an executable native [`JitEncoder`] with specified optimization level.
    ///
    /// # Errors
    /// Returns [`JitError`] if schema analysis or machine code compilation fails.
    pub fn compile_encoder_with_options(
        schema: &SemanticSchema,
        root_name: Option<&str>,
        opt_level: JitOptimizationLevel,
    ) -> JitResult<JitEncoder> {
        let layout = JitRecordLayout::from_schema(schema, root_name)?;
        compile_encoder_with_options(layout, opt_level)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use dfdl_schema::SchemaCompiler;
    use std::time::Instant;

    const TELEMETRY_256BIT_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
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

    const TELEMETRY_256BIT_PAYLOAD: [u8; 32] = [
        0xEB, 0x90,             // sync = 0xEB90 (60304)
        0x42,                   // msgId = 0x42 (66)
        0x00, 0x01, 0xE2, 0x40, // sequence = 123456
        0x00, 0x00, 0x01, 0x8C, 0x12, 0x34, 0x56, 0x78, // timestamp = 0x18C12345678
        0x02, 0xB6, 0x7A, 0x10, // latitude = 45513232
        0xFD, 0x49, 0x85, 0xF0, // longitude = -45513232
        0x0B, 0xB8,             // altitude = 3000
        0x01, 0xF4,             // velocity = 500
        0x00, 0xB4,             // heading = 180
        0x01,                   // status = 1
        0x12, 0x34,             // checksum = 0x1234 (4660)
    ];

    const SUB_BYTE_BITFIELDS_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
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

    const SUB_BYTE_BITFIELDS_PAYLOAD: [u8; 3] = [0x99, 0xD0, 0x01];

    #[test]
    fn test_telemetry_256bit_jit_decode() {
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(TELEMETRY_256BIT_XSD).expect("schema compile failed");

        let decoder = JitCompiler::compile(&schema, None).expect("JIT compile failed");
        assert_eq!(decoder.min_wire_bytes(), 32);

        let payload = TELEMETRY_256BIT_PAYLOAD;
        let mut out_buf = vec![0u8; decoder.record_size()];
        let consumed = decoder.decode(&payload, &mut out_buf).expect("decode failed");
        assert_eq!(consumed, 32);

        // Verify values decoded bit-exact
        let sync: u16 = decoder.get_value(&out_buf, "sync").expect("sync missing");
        assert_eq!(sync, 0xEB90);

        let msg_id: u8 = decoder.get_value(&out_buf, "msgId").expect("msgId missing");
        assert_eq!(msg_id, 0x42);

        let sequence: u32 = decoder.get_value(&out_buf, "sequence").expect("sequence missing");
        assert_eq!(sequence, 123456);

        let timestamp: u64 = decoder.get_value(&out_buf, "timestamp").expect("timestamp missing");
        assert_eq!(timestamp, 0x0000_018C_1234_5678);

        let lat: i32 = decoder.get_value(&out_buf, "latitude").expect("latitude missing");
        assert_eq!(lat, 45513232);

        let lon: i32 = decoder.get_value(&out_buf, "longitude").expect("longitude missing");
        assert_eq!(lon, -45513232);

        let alt: i16 = decoder.get_value(&out_buf, "altitude").expect("altitude missing");
        assert_eq!(alt, 3000);

        let vel: i16 = decoder.get_value(&out_buf, "velocity").expect("velocity missing");
        assert_eq!(vel, 500);

        let heading: u16 = decoder.get_value(&out_buf, "heading").expect("heading missing");
        assert_eq!(heading, 180);

        let status: u8 = decoder.get_value(&out_buf, "status").expect("status missing");
        assert_eq!(status, 1);

        let checksum: u16 = decoder.get_value(&out_buf, "checksum").expect("checksum missing");
        assert_eq!(checksum, 0x1234);
    }

    #[test]
    #[ignore = "microbenchmark; run with --ignored --release"]
    fn bench_telemetry_256bit_jit_decode() {
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(TELEMETRY_256BIT_XSD).expect("schema compile failed");
        let decoder = JitCompiler::compile(&schema, None).expect("JIT compile failed");
        let payload = TELEMETRY_256BIT_PAYLOAD;
        let mut out_buf = vec![0u8; decoder.record_size()];

        let iters = 100_000;
        let t0 = Instant::now();
        for _ in 0..iters {
            let _ = decoder.decode(&payload, &mut out_buf);
        }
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

    #[test]
    fn test_sub_byte_bitfields_jit_decode() {
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(SUB_BYTE_BITFIELDS_XSD).expect("schema compile failed");

        let decoder = JitCompiler::compile(&schema, None).expect("JIT compile failed");
        assert_eq!(decoder.min_wire_bytes(), 3); // 2 + 5 + 3 + 1 + 13 = 24 bits = 3 bytes

        let payload = SUB_BYTE_BITFIELDS_PAYLOAD;
        let mut out_buf = vec![0u8; decoder.record_size()];
        let consumed = decoder.decode(&payload, &mut out_buf).expect("decode failed");
        assert_eq!(consumed, 3);

        let wf: u8 = decoder.get_value(&out_buf, "wordFormat").expect("wordFormat");
        assert_eq!(wf, 2);

        let lbl: u8 = decoder.get_value(&out_buf, "label").expect("label");
        assert_eq!(lbl, 12);

        let sub: u8 = decoder.get_value(&out_buf, "sublabel").expect("sublabel");
        assert_eq!(sub, 7);

        let ind: u8 = decoder.get_value(&out_buf, "indicator").expect("indicator");
        assert_eq!(ind, 0);

        let code: u16 = decoder.get_value(&out_buf, "code").expect("code");
        assert_eq!(code, 4097);
    }

    #[test]
    #[ignore = "microbenchmark; run with --ignored --release"]
    fn bench_sub_byte_bitfields_jit_decode() {
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(SUB_BYTE_BITFIELDS_XSD).expect("schema compile failed");
        let decoder = JitCompiler::compile(&schema, None).expect("JIT compile failed");
        let payload = SUB_BYTE_BITFIELDS_PAYLOAD;
        let mut out_buf = vec![0u8; decoder.record_size()];

        let iters = 100_000;
        let t0 = Instant::now();
        for _ in 0..iters {
            let _ = decoder.decode(&payload, &mut out_buf);
        }
        let elapsed = t0.elapsed();
        let nanos_per_op = elapsed.as_nanos() as f64 / iters as f64;
        let ops_per_sec = iters as f64 / elapsed.as_secs_f64();
        println!(
            "[JIT Benchmark] Sub-byte Bitfields (24 bits): {:.2} ns/op ({:.0} msgs/sec)",
            nanos_per_op,
            ops_per_sec
        );
    }

    #[test]
    fn test_error_handling_bounds() {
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

        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).expect("schema compile failed");
        let decoder = JitCompiler::compile(&schema, None).expect("compile");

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

    #[test]
    fn test_telemetry_256bit_jit_encode_roundtrip() {
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(TELEMETRY_256BIT_XSD).expect("schema compile failed");

        let decoder = JitCompiler::compile(&schema, None).expect("decoder compile failed");
        let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile failed");

        let payload = TELEMETRY_256BIT_PAYLOAD;
        let mut record_buf = vec![0u8; decoder.record_size()];
        decoder.decode(&payload, &mut record_buf).expect("decode failed");

        let mut wire_out = vec![0u8; encoder.min_wire_bytes()];
        let written = encoder.encode(&record_buf, &mut wire_out).expect("encode failed");
        assert_eq!(written, 32);
        assert_eq!(wire_out.as_slice(), payload.as_slice(), "Bit-exact roundtrip failed!");
    }

    #[test]
    #[ignore = "microbenchmark; run with --ignored --release"]
    fn bench_telemetry_256bit_jit_encode() {
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(TELEMETRY_256BIT_XSD).expect("schema compile failed");
        let decoder = JitCompiler::compile(&schema, None).expect("decoder compile failed");
        let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile failed");
        let payload = TELEMETRY_256BIT_PAYLOAD;
        let mut record_buf = vec![0u8; decoder.record_size()];
        decoder.decode(&payload, &mut record_buf).expect("decode failed");
        let mut wire_out = vec![0u8; encoder.min_wire_bytes()];

        let iters = 100_000;
        let t0 = Instant::now();
        for _ in 0..iters {
            let _ = encoder.encode(&record_buf, &mut wire_out);
        }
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

    #[test]
    fn test_sub_byte_bitfields_jit_encode_roundtrip() {
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(SUB_BYTE_BITFIELDS_XSD).expect("schema compile failed");

        let decoder = JitCompiler::compile(&schema, None).expect("decoder compile failed");
        let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile failed");

        let payload = SUB_BYTE_BITFIELDS_PAYLOAD;
        let mut record_buf = vec![0u8; decoder.record_size()];
        decoder.decode(&payload, &mut record_buf).expect("decode failed");

        let mut wire_out = vec![0u8; encoder.min_wire_bytes()];
        let written = encoder.encode(&record_buf, &mut wire_out).expect("encode failed");
        assert_eq!(written, 3);
        assert_eq!(wire_out.as_slice(), payload.as_slice(), "Sub-byte bit-exact roundtrip failed!");
    }

    #[test]
    #[ignore = "microbenchmark; run with --ignored --release"]
    fn bench_sub_byte_bitfields_jit_encode() {
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(SUB_BYTE_BITFIELDS_XSD).expect("schema compile failed");
        let decoder = JitCompiler::compile(&schema, None).expect("decoder compile failed");
        let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile failed");
        let payload = SUB_BYTE_BITFIELDS_PAYLOAD;
        let mut record_buf = vec![0u8; decoder.record_size()];
        decoder.decode(&payload, &mut record_buf).expect("decode failed");
        let mut wire_out = vec![0u8; encoder.min_wire_bytes()];

        let iters = 100_000;
        let t0 = Instant::now();
        for _ in 0..iters {
            let _ = encoder.encode(&record_buf, &mut wire_out);
        }
        let elapsed = t0.elapsed();
        let nanos_per_op = elapsed.as_nanos() as f64 / iters as f64;
        let ops_per_sec = iters as f64 / elapsed.as_secs_f64();
        println!(
            "[JIT Benchmark] Sub-byte Bitfields Encode (24 bits): {:.2} ns/op ({:.0} msgs/sec)",
            nanos_per_op,
            ops_per_sec
        );
    }

    #[test]
    fn test_idempotence_telemetry_packet() {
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

        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).expect("schema compile failed");

        let original_wire: [u8; 32] = [
            0xEB, 0x90, 0x42, 0x00, 0x01, 0xE2, 0x40, 0x00,
            0x00, 0x01, 0x8C, 0x12, 0x34, 0x56, 0x78, 0x02,
            0xB6, 0x7A, 0x10, 0xFD, 0x49, 0x85, 0xF0, 0x0B,
            0xB8, 0x01, 0xF4, 0x00, 0xB4, 0x01, 0x12, 0x34,
        ];

        for opt_level in [JitOptimizationLevel::Standard, JitOptimizationLevel::Aggressive] {
            let decoder = JitCompiler::compile_with_options(&schema, None, opt_level)
                .expect("decoder compile failed");
            let encoder = JitCompiler::compile_encoder_with_options(&schema, None, opt_level)
                .expect("encoder compile failed");

            // Cycle 1: wire -> rec1 -> wire1
            let mut rec1 = vec![0u8; decoder.record_size()];
            let d1 = decoder.decode(&original_wire, &mut rec1).expect("decode cycle 1");
            assert_eq!(d1, 32);

            let mut wire1 = vec![0u8; encoder.min_wire_bytes()];
            let e1 = encoder.encode(&rec1, &mut wire1).expect("encode cycle 1");
            assert_eq!(e1, 32);
            assert_eq!(wire1.as_slice(), original_wire.as_slice(), "Cycle 1 wire mismatch for {:?}", opt_level);

            // Cycle 2: wire1 -> rec2 -> wire2
            let mut rec2 = vec![0u8; decoder.record_size()];
            let d2 = decoder.decode(&wire1, &mut rec2).expect("decode cycle 2");
            assert_eq!(d2, 32);
            assert_eq!(rec2, rec1, "Cycle 2 record mismatch for {:?}", opt_level);

            let mut wire2 = vec![0u8; encoder.min_wire_bytes()];
            let e2 = encoder.encode(&rec2, &mut wire2).expect("encode cycle 2");
            assert_eq!(e2, 32);
            assert_eq!(wire2, wire1, "Cycle 2 wire mismatch for {:?}", opt_level);

            // Cycle 3: wire2 -> rec3 -> wire3
            let mut rec3 = vec![0u8; decoder.record_size()];
            let d3 = decoder.decode(&wire2, &mut rec3).expect("decode cycle 3");
            assert_eq!(d3, 32);
            assert_eq!(rec3, rec2, "Cycle 3 record mismatch for {:?}", opt_level);

            let mut wire3 = vec![0u8; encoder.min_wire_bytes()];
            let e3 = encoder.encode(&rec3, &mut wire3).expect("encode cycle 3");
            assert_eq!(e3, 32);
            assert_eq!(wire3, wire2, "Cycle 3 wire mismatch for {:?}", opt_level);
        }
    }

    #[test]
    fn test_idempotence_bitfield_packet() {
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

        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).expect("schema compile failed");

        let original_wire: [u8; 3] = [0x99, 0xD0, 0x01];

        for opt_level in [JitOptimizationLevel::Standard, JitOptimizationLevel::Aggressive] {
            let decoder = JitCompiler::compile_with_options(&schema, None, opt_level)
                .expect("decoder compile failed");
            let encoder = JitCompiler::compile_encoder_with_options(&schema, None, opt_level)
                .expect("encoder compile failed");

            // Cycle 1: wire -> rec1 -> wire1
            let mut rec1 = vec![0u8; decoder.record_size()];
            let d1 = decoder.decode(&original_wire, &mut rec1).expect("decode cycle 1");
            assert_eq!(d1, 3);

            let mut wire1 = vec![0u8; encoder.min_wire_bytes()];
            let e1 = encoder.encode(&rec1, &mut wire1).expect("encode cycle 1");
            assert_eq!(e1, 3);
            assert_eq!(wire1.as_slice(), original_wire.as_slice(), "Bitfield cycle 1 wire mismatch for {:?}", opt_level);

            // Cycle 2: wire1 -> rec2 -> wire2
            let mut rec2 = vec![0u8; decoder.record_size()];
            let d2 = decoder.decode(&wire1, &mut rec2).expect("decode cycle 2");
            assert_eq!(d2, 3);
            assert_eq!(rec2, rec1, "Bitfield cycle 2 record mismatch for {:?}", opt_level);

            let mut wire2 = vec![0u8; encoder.min_wire_bytes()];
            let e2 = encoder.encode(&rec2, &mut wire2).expect("encode cycle 2");
            assert_eq!(e2, 3);
            assert_eq!(wire2, wire1, "Bitfield cycle 2 wire mismatch for {:?}", opt_level);
        }
    }

    #[test]
    fn test_choice_bounds_and_unknown_tag_codes_and_br_table() {
        // 5 dense branches (tags 0..=4) triggers Cranelift `br_table` dispatch and tests
        // heterogeneous branch lengths (branch 0 = 2 bytes, branch 4 = 9 bytes).
        let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="ChoiceMsg">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="body">
                    <xs:complexType>
                        <xs:choice>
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

        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).expect("schema compile");

        for opt in [JitOptimizationLevel::Standard, JitOptimizationLevel::Aggressive] {
            let dec = JitCompiler::compile_with_options(&schema, None, opt).expect("dec");
            let enc = JitCompiler::compile_encoder_with_options(&schema, None, opt).expect("enc");

            // Short buffer matching long branch (tag=4 requires 9 bytes, supply 3 bytes): must error, no OOB read.
            let mut dst = vec![0u8; dec.record_size()];
            assert!(matches!(
                dec.decode(&[4, 0x11, 0x22], &mut dst),
                Err(JitError::BufferTooShort { .. })
            ));

            // Unknown tags (5, 255) return exact tag code without colliding with 0/-1/-2.
            assert_eq!(dec.decode(&[5, 0x00], &mut dst), Err(JitError::UnknownBranch { tag: 5 }));
            assert_eq!(dec.decode(&[0xFF, 0x00], &mut dst), Err(JitError::UnknownBranch { tag: 255 }));

            // Valid long branch roundtrip through br_table dispatch
            let wire_b4 = [4u8, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
            assert_eq!(dec.decode(&wire_b4, &mut dst).expect("decode b4"), 9);
            assert_eq!(dec.get_value::<u64>(&dst, "v4"), Some(0x0102_0304_0506_0708));

            // Unaligned destination slice offset test (&mut buf[1..])
            let rec_sz = dec.record_size();
            let mut raw = vec![0xAAu8; rec_sz.saturating_add(3)];
            if let Some(unaligned_dst) = raw.get_mut(1..1usize.saturating_add(rec_sz)) {
                assert_eq!(dec.decode(&wire_b4, unaligned_dst).expect("unaligned decode"), 9);
                assert_eq!(dec.get_value::<u64>(unaligned_dst, "v4"), Some(0x0102_0304_0506_0708));
                assert!(enc.set_value::<u64>(unaligned_dst, "v4", 0x1122_3344_5566_7788));
                let mut out_wire = vec![0u8; 9];
                assert_eq!(enc.encode(unaligned_dst, &mut out_wire).expect("encode b4"), 9);
                assert_eq!(out_wire, [4, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]);
            }
        }

        // Also verify 2-branch non-zero tags (linear dispatch) do not collide with tag 0/1/2 on error
        let xsd_nonzero = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="TagCheck">
        <xs:complexType>
            <xs:sequence>
                <xs:choice>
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
        for bad_tag in [0u8, 1u8, 2u8] {
            assert_eq!(
                dec_nz.decode(&[bad_tag, 0], &mut dst_nz),
                Err(JitError::UnknownBranch { tag: u64::from(bad_tag) })
            );
        }
        // Bad discriminant in encoder (e.g., 99) also reports exact UnknownBranch without colliding
        if let Some(slot) = dst_nz.get_mut(..4) {
            slot.copy_from_slice(&99u32.to_ne_bytes());
        }
        let mut wire_nz = vec![0u8; 2];
        assert_eq!(
            enc_nz.encode(&dst_nz, &mut wire_nz),
            Err(JitError::UnknownBranch { tag: 99 })
        );
    }

    #[test]
    fn test_jit_rejects_unsupported_dfdl_properties_fail_closed() {
        let compiler = SchemaCompiler::new();
        let rejected_schemas = [
            // Assert statement on sequence member
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence>
        <xs:element name="x" type="xs:unsignedInt" dfdl:length="4">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:assert>{ . gt 0 }</dfdl:assert></xs:appinfo></xs:annotation>
        </xs:element>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
            // Discriminator on element
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence>
        <xs:element name="x" type="xs:unsignedInt" dfdl:length="4">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:discriminator testKind="expression">{ . gt 0 }</dfdl:discriminator></xs:appinfo></xs:annotation>
        </xs:element>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
            // Sequence separator
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence dfdl:separator=",">
        <xs:element name="x" type="xs:unsignedInt" dfdl:length="4"/>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
            // Non-choice-branch initiator framing
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence>
        <xs:element name="x" type="xs:unsignedInt" dfdl:length="4" dfdl:initiator="H"/>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
            // Delimited lengthKind
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence>
        <xs:element name="s" type="xs:string" dfdl:lengthKind="delimited"/>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
            // Multi-byte UTF-16 string encoding
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" lengthUnits="bytes" encoding="UTF-16BE" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence>
        <xs:element name="s" type="xs:string" dfdl:length="4"/>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
        ];

        for (idx, xsd) in rejected_schemas.iter().enumerate() {
            let schema = compiler.compile_str(xsd).expect("schema should compile");
            let dec_res = JitCompiler::compile(&schema, None);
            assert!(
                matches!(dec_res, Err(JitError::UnsupportedSchema(_))),
                "schema #{idx} unexpectedly accepted by JIT: {:?}",
                dec_res.err()
            );
        }
    }

    #[test]
    fn test_jit_choice_active_discriminant_guards_field_access() {
        let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="ChoiceFrame">
        <xs:complexType>
            <xs:sequence>
                <xs:choice>
                    <xs:element name="b0" dfdl:choiceBranchKey="1">
                        <xs:complexType>
                            <xs:sequence>
                                <xs:element name="tag0" type="xs:unsignedByte" dfdl:length="1"/>
                                <xs:element name="a_only" type="xs:unsignedByte" dfdl:length="1"/>
                                <xs:element name="payload" type="xs:unsignedShort" dfdl:length="2"/>
                                <xs:element name="raw_data" type="xs:string" dfdl:representation="text" dfdl:length="2"/>
                            </xs:sequence>
                        </xs:complexType>
                    </xs:element>
                    <xs:element name="b1" dfdl:choiceBranchKey="2">
                        <xs:complexType>
                            <xs:sequence>
                                <xs:element name="tag1" type="xs:unsignedByte" dfdl:length="1"/>
                                <xs:element name="payload" type="xs:unsignedInt" dfdl:length="4"/>
                                <xs:element name="b_only" type="xs:unsignedByte" dfdl:length="1"/>
                                <xs:element name="raw_data" type="xs:string" dfdl:representation="text" dfdl:length="2"/>
                            </xs:sequence>
                        </xs:complexType>
                    </xs:element>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).expect("schema compile");
        let dec = JitCompiler::compile(&schema, None).expect("dec");
        let enc = JitCompiler::compile_encoder(&schema, None).expect("enc");

        // Decode branch 0 (tag = 1): a_only=0x2A, payload=0x1234 (u16), raw_data=[0xAA, 0xBB]
        let mut dst = vec![0u8; dec.record_size()];
        let wire0 = [1u8, 0x2A, 0x12, 0x34, b'A', b'B'];
        assert_eq!(dec.decode(&wire0, &mut dst).expect("decode b0"), 6);
        assert_eq!(dec.get_value::<u8>(&dst, "a_only"), Some(0x2A));
        assert_eq!(dec.get_value::<u8>(&dst, "b_only"), None);
        assert_eq!(dec.get_value::<u16>(&dst, "payload"), Some(0x1234));
        assert_eq!(dec.get_bytes(&dst, "raw_data"), Some(&b"AB"[..]));
        assert_eq!(dec.get_bytes(&dst, "b_only"), None);

        // Decode branch 1 (tag = 2): payload=0xCAFEBABE (u32), b_only=0x7F, raw_data="CD"
        dst.fill(0);
        let wire1 = [2u8, 0xCA, 0xFE, 0xBA, 0xBE, 0x7F, b'C', b'D'];
        assert_eq!(dec.decode(&wire1, &mut dst).expect("decode b1"), 8);
        assert_eq!(dec.get_value::<u8>(&dst, "a_only"), None);
        assert_eq!(dec.get_value::<u8>(&dst, "b_only"), Some(0x7F));
        assert_eq!(dec.get_value::<u32>(&dst, "payload"), Some(0xCAFE_BABE));
        assert_eq!(dec.get_bytes(&dst, "raw_data"), Some(&b"CD"[..]));
        assert_eq!(dec.get_bytes(&dst, "a_only"), None);

        // Encoder: setting discriminant first selects branch 1's `payload` (u32) cleanly
        let mut enc_buf = vec![0u8; enc.record_size()];
        let branch1_disc = dec
            .choice_branches()
            .iter()
            .find(|b| b.tag_value == 2)
            .expect("branch 1")
            .discriminant;
        assert!(enc.set_discriminant(&mut enc_buf, branch1_disc));
        assert!(enc.set_value::<u8>(&mut enc_buf, "tag1", 2));
        assert!(enc.set_value::<u32>(&mut enc_buf, "payload", 0xDEADBEEF));
        assert!(enc.set_value::<u8>(&mut enc_buf, "b_only", 0x55));
        assert!(enc.set_bytes(&mut enc_buf, "raw_data", b"XY"));
        let mut out = vec![0u8; 8];
        assert_eq!(enc.encode(&enc_buf, &mut out).expect("encode b1"), 8);
        assert_eq!(out, [2u8, 0xDE, 0xAD, 0xBE, 0xEF, 0x55, b'X', b'Y']);
    }

    #[test]
    fn test_non_power_of_two_field_alignment() {
        let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         lengthKind="explicit" lengthUnits="bytes" encoding="US-ASCII"
                         alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                         textTrimKind="none" textPadKind="none"/>
        </xs:appinfo>
    </xs:annotation>
    <xs:element name="pkt">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="s5" type="xs:string" dfdl:representation="text" dfdl:length="5"/>
                <xs:element name="h7" type="xs:hexBinary" dfdl:length="7"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).expect("schema compile");
        let layout = crate::layout::JitRecordLayout::from_schema(&schema, None).expect("layout");
        let offsets: Vec<(&str, usize)> = layout
            .fields
            .iter()
            .map(|f| (f.name.as_str(), f.dst_offset))
            .collect();
        assert_eq!(offsets, vec![("tag", 4), ("s5", 5), ("h7", 10)]);

        let dec = JitCompiler::compile(&schema, None).expect("dec");
        let enc = JitCompiler::compile_encoder(&schema, None).expect("enc");

        // Tight byte packing without non-power-of-two masking waste:
        // 4B discriminant + 1B tag + 5B s5 + 7B h7 = 17B -> rounded up to 8B boundary = 24B
        assert_eq!(dec.record_size(), 24);
        assert_eq!(enc.record_size(), 24);

        let wire = b"\x2Ahello\x01\x02\x03\x04\x05\x06\x07";
        let mut dst = vec![0u8; dec.record_size()];
        assert_eq!(dec.decode(wire, &mut dst).expect("decode"), 13);
        assert_eq!(dec.get_value::<u8>(&dst, "tag"), Some(0x2A));
        assert_eq!(dec.get_bytes(&dst, "s5"), Some(&b"hello"[..]));
        assert_eq!(
            dec.get_bytes(&dst, "h7"),
            Some(&[1u8, 2, 3, 4, 5, 6, 7][..])
        );

        let mut enc_buf = vec![0u8; enc.record_size()];
        assert!(enc.set_value::<u8>(&mut enc_buf, "tag", 0x2A));
        assert!(enc.set_bytes(&mut enc_buf, "s5", b"hello"));
        assert!(enc.set_bytes(&mut enc_buf, "h7", &[1, 2, 3, 4, 5, 6, 7]));
        let mut out = vec![0u8; 13];
        assert_eq!(enc.encode(&enc_buf, &mut out).expect("encode"), 13);
        assert_eq!(&out[..], &wire[..]);
    }

    #[test]
    fn test_p0_jit_boolean_subbyte_oob_signed_and_fail_closed_guards() {
        let compiler = SchemaCompiler::new();

        // P0-11 (Boolean 32-bit implicit length + safe dst_size=1 store/load) + P0-13 (signed 5-bit negative integer)
        // + P0-11 (exact 3-byte record with 17-bit bitfield crossing byte 0..3 -> no OOB read/write past byte 2).
        let xsd_bool = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                 alignment="1" alignmentUnits="bits" representation="binary"
                 lengthUnits="bits" encoding="US-ASCII" lengthKind="explicit"
                 leadingSkip="0" trailingSkip="0" binaryBooleanTrueRep="1" binaryBooleanFalseRep="0"/>
    <xs:element name="Rec">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="flag" type="xs:boolean" dfdl:lengthKind="implicit"/>
                <xs:element name="guard" type="xs:unsignedByte" dfdl:length="8"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        let schema_bool = compiler.compile_str(xsd_bool).expect("bool schema");
        let dec_bool = JitCompiler::compile(&schema_bool, None).expect("dec bool");
        let enc_bool = JitCompiler::compile_encoder(&schema_bool, None).expect("enc bool");
        assert_eq!(dec_bool.min_wire_bytes(), 5);
        let mut dst = vec![0xAAu8; dec_bool.record_size()];
        let wire_true = [0x12, 0x34, 0x56, 0x78, 0x55];
        assert_eq!(dec_bool.decode(&wire_true, &mut dst).expect("decode"), 5);
        assert_eq!(dec_bool.get_value::<u8>(&dst, "flag"), Some(1));
        assert_eq!(dec_bool.get_value::<u8>(&dst, "guard"), Some(0x55));

        let mut out_wire = vec![0u8; 5];
        assert_eq!(enc_bool.encode(&dst, &mut out_wire).expect("encode"), 5);
        assert_eq!(out_wire, [0, 0, 0, 1, 0x55]);

        // Signed 5-bit (-1) + 17-bit sub-byte bitfield + 2-bit tail = 24 bits = exact 3 bytes
        let xsd_bits = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                 alignment="1" alignmentUnits="bits" representation="binary"
                 lengthUnits="bits" encoding="US-ASCII" lengthKind="explicit"
                 leadingSkip="0" trailingSkip="0"/>
    <xs:element name="BitsRec">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="s5" type="xs:byte" dfdl:length="5"/>
                <xs:element name="mid17" type="xs:unsignedInt" dfdl:length="17"/>
                <xs:element name="tail2" type="xs:unsignedByte" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        let schema_bits = compiler.compile_str(xsd_bits).expect("bits schema");
        for opt in [JitOptimizationLevel::Standard, JitOptimizationLevel::Aggressive] {
            let dec_bits = JitCompiler::compile_with_options(&schema_bits, None, opt).expect("dec bits");
            let enc_bits = JitCompiler::compile_encoder_with_options(&schema_bits, None, opt).expect("enc bits");
            assert_eq!(dec_bits.min_wire_bytes(), 3);
            // Wire bits: 11111 (s5=-1) | 1_0101_0101_0101_0101 (0x15555) | 10 (2)
            // Byte 0: 11111_101 = 0xFD, Byte 1: 01010101 = 0x55, Byte 2: 010101_10 = 0x56
            let wire_bits = [0xFDu8, 0x55, 0x56];
            let mut dst_bits = vec![0u8; dec_bits.record_size()];
            assert_eq!(dec_bits.decode(&wire_bits, &mut dst_bits).expect("decode bits"), 3);
            assert_eq!(dec_bits.get_value::<i8>(&dst_bits, "s5"), Some(-1));
            assert_eq!(dec_bits.get_value::<u32>(&dst_bits, "mid17"), Some(0x15555));
            assert_eq!(dec_bits.get_value::<u8>(&dst_bits, "tail2"), Some(2));

            let mut out_bits = vec![0u8; 3];
            assert_eq!(enc_bits.encode(&dst_bits, &mut out_bits).expect("encode bits"), 3);
            assert_eq!(out_bits, wire_bits);
        }

        // P0-12: Choice with missing choiceBranchKey/initiator must be rejected with UnsupportedSchema.
        let xsd_bad_choice = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="BadChoice">
        <xs:complexType>
            <xs:sequence>
                <xs:choice>
                    <xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/>
                    <xs:element name="b" type="xs:unsignedShort" dfdl:length="2"/>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        let schema_bad_choice = compiler.compile_str(xsd_bad_choice).expect("bad choice compile");
        assert!(matches!(
            JitCompiler::compile(&schema_bad_choice, None),
            Err(JitError::UnsupportedSchema(_))
        ));

        // P0-12: Choice with sibling field must be rejected with UnsupportedSchema.
        let xsd_sibling_choice = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="SiblingChoice">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="hdr" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:choice>
                    <xs:element name="a" type="xs:unsignedByte" dfdl:length="1" dfdl:choiceBranchKey="1"/>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        let schema_sibling_choice = compiler.compile_str(xsd_sibling_choice).expect("sibling compile");
        assert!(matches!(
            JitCompiler::compile(&schema_sibling_choice, None),
            Err(JitError::UnsupportedSchema(_))
        ));

        // P0-14: Dynamic dfdl:length="{ ../len }" must be rejected with UnsupportedSchema.
        let xsd_dyn_len = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="DynLen">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="len" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="payload" type="xs:hexBinary" dfdl:length="{ ../len }"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        let schema_dyn_len = compiler.compile_str(xsd_dyn_len).expect("dyn len compile");
        assert!(matches!(
            JitCompiler::compile(&schema_dyn_len, None),
            Err(JitError::UnsupportedSchema(_))
        ));

        // P0-12: Arbitrary non-lookAhead(0, 8) choiceDispatchKey must be rejected with UnsupportedSchema.
        let xsd_bad_dispatch = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="BadDispatch">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:choice dfdl:choiceDispatchKey="{ xs:string(./tag) }">
                    <xs:element name="a" type="xs:unsignedByte" dfdl:length="1" dfdl:choiceBranchKey="1"/>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        let schema_bad_dispatch = compiler.compile_str(xsd_bad_dispatch).expect("bad dispatch compile");
        assert!(matches!(
            JitCompiler::compile(&schema_bad_dispatch, None),
            Err(JitError::UnsupportedSchema(_))
        ));

        let xsd_bad_lookahead = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="BadLookAheadDispatch">
        <xs:complexType>
            <xs:sequence>
                <xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 16)) }">
                    <xs:element name="a" type="xs:unsignedByte" dfdl:length="1" dfdl:choiceBranchKey="1"/>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        let schema_bad_lookahead = compiler
            .compile_str(xsd_bad_lookahead)
            .expect("bad lookahead compile");
        assert!(matches!(
            JitCompiler::compile(&schema_bad_lookahead, None),
            Err(JitError::UnsupportedSchema(ref msg)) if msg.contains("choiceDispatchKey")
        ));
    }

    #[test]
    fn test_p1_jit_framing_fill_byte_group_alignment_and_fail_closed() {
        let compiler = SchemaCompiler::new();

        // P1-18: leadingSkip BEFORE alignment + group alignment + fillByte pre-initialization.
        // b1 (1 byte, offset 0..1), then group with alignment=2 adds 1 fill byte (0xAA at byte 1)
        // then elem b2 with leadingSkip=1 & alignment=4 adds skip byte at offset 2, pads to byte 4
        // (bytes 2..4 filled with 0xAA), then b2 at byte 4..5. Total 5 bytes.
        let xsd_frame = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
    <dfdl:format byteOrder="bigEndian" alignment="1" dfdlx:alignmentKind="automatic"
                 alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                 representation="binary" lengthUnits="bytes"
                 encoding="US-ASCII" lengthKind="explicit" fillByte="%#rAA;"/>
    <xs:element name="FrameTest">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="b1" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:sequence dfdl:alignment="2">
                    <xs:element name="b2" type="xs:unsignedByte" dfdl:leadingSkip="1" dfdl:alignment="4" dfdl:length="1"/>
                </xs:sequence>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        let schema_frame = compiler.compile_str(xsd_frame).expect("frame schema");
        let layout = JitRecordLayout::from_schema(&schema_frame, None).expect("frame layout");
        assert_eq!(layout.fields.get(1).map(|f| f.wire_bit_offset), Some(32));
        let dec = JitCompiler::compile(&schema_frame, None).expect("dec frame");
        let enc = JitCompiler::compile_encoder(&schema_frame, None).expect("enc frame");
        assert_eq!(dec.min_wire_bytes(), 5);

        let mut dst = vec![0u8; dec.record_size()];
        let wire = [0x11u8, 0xFF, 0xFF, 0xFF, 0x22];
        assert_eq!(dec.decode(&wire, &mut dst).expect("decode"), 5);
        assert_eq!(dec.get_value::<u8>(&dst, "b1"), Some(0x11));
        assert_eq!(dec.get_value::<u8>(&dst, "b2"), Some(0x22));

        let mut out = vec![0x00u8; 5];
        assert_eq!(enc.encode(&dst, &mut out).expect("encode"), 5);
        assert_eq!(out, [0x11, 0xAA, 0xAA, 0xAA, 0x22]);

        // P1-18: alignmentKind="manual" with unaligned offset must be rejected fail-closed.
        let xsd_manual = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
    <dfdl:format byteOrder="bigEndian" alignment="1" dfdlx:alignmentKind="manual"
                 alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                 representation="binary" lengthUnits="bytes"
                 encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="ManualAlign">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="b" type="xs:unsignedShort" dfdl:alignment="2" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        let schema_manual = compiler.compile_str(xsd_manual).expect("manual schema");
        assert!(matches!(
            JitCompiler::compile(&schema_manual, None),
            Err(JitError::UnsupportedSchema(_))
        ));

        // P1-19: All unsafe DFDL properties/types must fail closed with UnsupportedSchema.
        let unsupported_schemas = [
            // ibm390Hex float
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryFloatRep="ibm390Hex" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="f" type="xs:float" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // ISO-8859-1 raw bytes
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="ISO-8859-1" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // UTF-8 with lengthUnits="characters"
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="UTF-8" lengthKind="explicit" lengthUnits="characters"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // textTrimKind != none
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes" textTrimKind="padChar" textStringPadCharacter="%SP;"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // textPadKind != none
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes" textPadKind="padChar" textStringPadCharacter="%SP;" textStringJustification="left"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // encodingErrorPolicy="error"
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes" encodingErrorPolicy="error"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // truncateSpecifiedLengthString="yes"
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes" truncateSpecifiedLengthString="yes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // calendar type
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="d" type="xs:date" dfdl:length="4" dfdl:binaryCalendarRep="bcd" dfdl:calendarPatternKind="explicit" dfdl:calendarPattern="yyyyMMdd"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // dfdlx:repType
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:simpleType name="repByte" dfdl:length="1"><xs:restriction base="xs:unsignedByte"/></xs:simpleType>
                <xs:simpleType name="enumType" dfdlx:repType="repByte"><xs:restriction base="xs:string"><xs:enumeration value="A" dfdlx:repValues="1"/></xs:restriction></xs:simpleType>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="e" type="enumType"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // sequenceKind="unordered"
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence dfdl:sequenceKind="unordered"><xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // parseUnparsePolicy="parseOnly"
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes" dfdlx:parseUnparsePolicy="parseOnly"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // hiddenGroupRef
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:group name="hg"><xs:sequence><xs:element name="h" type="xs:unsignedByte" dfdl:length="1" dfdl:outputValueCalc="{ 1 }"/></xs:sequence></xs:group>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:sequence dfdl:hiddenGroupRef="hg"/><xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        ];
        for (idx, xsd) in unsupported_schemas.iter().enumerate() {
            let compiled = compiler.compile_str(xsd).expect("compile unsupported");
            assert!(
                matches!(
                    JitCompiler::compile(&compiled, None),
                    Err(JitError::UnsupportedSchema(_))
                ),
                "expected UnsupportedSchema for case {idx}"
            );
        }
    }

    #[test]
    fn test_p0_jit_layout_validation_rejects_forged_oob_layouts() {
        use dfdl_core::infoset::DfdlSimpleType;
        use dfdl_core::io::traits::ByteOrder;

        let valid_field = JitFieldMeta {
            name: "a".to_string(),
            simple_type: DfdlSimpleType::UnsignedByte,
            wire_bit_offset: 0,
            wire_bit_length: 8,
            byte_order: ByteOrder::BigEndian,
            dst_offset: 0,
            dst_size: 1,
            is_signed: false,
            is_float: false,
        };

        let forged_layouts = [
            // OOB dst_offset
            JitRecordLayout {
                root_name: "OobDst".to_string(),
                fields: vec![JitFieldMeta {
                    dst_offset: 1_000_000,
                    ..valid_field.clone()
                }],
                arrays: vec![],
                choice_branches: vec![],
                record_size: 8,
                min_wire_bytes: 1,
                fill_byte: 0,
            },
            // OOB wire_bit_offset
            JitRecordLayout {
                root_name: "OobWire".to_string(),
                fields: vec![JitFieldMeta {
                    wire_bit_offset: 64,
                    ..valid_field.clone()
                }],
                arrays: vec![],
                choice_branches: vec![],
                record_size: 8,
                min_wire_bytes: 1,
                fill_byte: 0,
            },
            // Non-power-of-two dst_size = 3
            JitRecordLayout {
                root_name: "BadDstSize".to_string(),
                fields: vec![JitFieldMeta {
                    simple_type: DfdlSimpleType::Int,
                    wire_bit_length: 24,
                    dst_size: 3,
                    is_signed: true,
                    ..valid_field.clone()
                }],
                arrays: vec![],
                choice_branches: vec![],
                record_size: 8,
                min_wire_bytes: 3,
                fill_byte: 0,
            },
            // Choice with record_size = 0
            JitRecordLayout {
                root_name: "ChoiceZeroRecord".to_string(),
                fields: vec![],
                arrays: vec![],
                choice_branches: vec![JitBranchLayout {
                    discriminant: 0,
                    tag_value: 1,
                    tag_bit_offset: 0,
                    tag_bit_length: 8,
                    fields: vec![],
                    arrays: vec![],
                    min_wire_bytes: 1,
                }],
                record_size: 0,
                min_wire_bytes: 1,
                fill_byte: 0,
            },
            // 0-byte choice branch (OOB tag store)
            JitRecordLayout {
                root_name: "ZeroByteBranch".to_string(),
                fields: vec![],
                arrays: vec![],
                choice_branches: vec![JitBranchLayout {
                    discriminant: 0,
                    tag_value: 1,
                    tag_bit_offset: 0,
                    tag_bit_length: 8,
                    fields: vec![],
                    arrays: vec![],
                    min_wire_bytes: 0,
                }],
                record_size: 8,
                min_wire_bytes: 0,
                fill_byte: 0,
            },
            // Exceeds MAX_JIT_RECORD_BYTES
            JitRecordLayout {
                root_name: "TooLarge".to_string(),
                fields: vec![],
                arrays: vec![],
                choice_branches: vec![],
                record_size: layout::MAX_JIT_RECORD_BYTES + 8,
                min_wire_bytes: 1,
                fill_byte: 0,
            },
        ];

        for forged in forged_layouts {
            let name = forged.root_name.clone();
            assert!(
                compile_record_with_options(forged.clone(), JitOptimizationLevel::Standard).is_err(),
                "decoder must reject forged layout {name}"
            );
            assert!(
                compile_encoder_with_options(forged, JitOptimizationLevel::Standard).is_err(),
                "encoder must reject forged layout {name}"
            );
        }
    }

    #[test]
    fn test_p0_jit_rejects_arbitrary_precision_and_unaligned_raw_types() {
        let compiler = SchemaCompiler::new();
        let rejected_xsds = [
            // xs:decimal
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="d" type="xs:decimal" dfdl:length="8"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // xs:integer
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="i" type="xs:integer" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // xs:nonNegativeInteger
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="u" type="xs:nonNegativeInteger" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // Unaligned 20-bit xs:hexBinary
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bits"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="h" type="xs:hexBinary" dfdl:length="20"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // Unaligned 20-bit xs:string
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bits"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="20"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // 0-byte choice branch (tag via choiceBranchKey on empty sequence)
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:choice>
                    <xs:sequence dfdl:choiceBranchKey="1"/>
                </xs:choice></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        ];

        for (idx, xsd) in rejected_xsds.iter().enumerate() {
            let compiled = compiler.compile_str(xsd).expect("compile rejected schema");
            assert!(
                matches!(
                    JitCompiler::compile(&compiled, None),
                    Err(JitError::UnsupportedSchema(_))
                ),
                "expected UnsupportedSchema for case {idx}"
            );
        }
    }

    #[test]
    fn test_p0_jit_fused_long_bitfield_large_loop_and_branch_short_errors() {
        let compiler = SchemaCompiler::new();

        // 1. Fused 2-byte word containing a 4-bit unsignedByte and a 12-bit xs:long (dst_size = 8).
        let xsd_long_bf = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bits" representation="binary" lengthKind="explicit" lengthUnits="bits"/>
            <xs:element name="BF">
                <xs:complexType><xs:sequence>
                    <xs:element name="hdr" type="xs:unsignedByte" dfdl:length="4"/>
                    <xs:element name="val" type="xs:long" dfdl:length="12"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let schema_bf = compiler.compile_str(xsd_long_bf).expect("bf schema");
        let dec_bf = JitCompiler::compile(&schema_bf, None).expect("dec bf");
        let enc_bf = JitCompiler::compile_encoder(&schema_bf, None).expect("enc bf");

        let wire_bf = [0xAFu8, 0xFE]; // hdr = 0xA, val = -2 (0xFFE sign-extended 12-bit)
        let mut dst_bf = vec![0u8; dec_bf.record_size()];
        assert_eq!(dec_bf.decode(&wire_bf, &mut dst_bf).expect("decode bf"), 2);
        assert_eq!(dec_bf.get_value::<u8>(&dst_bf, "hdr"), Some(0xA));
        assert_eq!(dec_bf.get_value::<i64>(&dst_bf, "val"), Some(-2));

        let mut out_bf = vec![0u8; 2];
        assert_eq!(enc_bf.encode(&dst_bf, &mut out_bf).expect("encode bf"), 2);
        assert_eq!(out_bf, wire_bf);

        // 2. Large 2048-byte field exercises Cranelift loop path without IR explosion.
        let xsd_large = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
            <xs:element name="Big">
                <xs:complexType><xs:sequence>
                    <xs:element name="blob" type="xs:hexBinary" dfdl:length="2048"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let schema_big = compiler.compile_str(xsd_large).expect("big schema");
        let dec_big = JitCompiler::compile(&schema_big, None).expect("dec big");
        let enc_big = JitCompiler::compile_encoder(&schema_big, None).expect("enc big");

        let wire_big: Vec<u8> = (0..2048).map(|i| (i % 251) as u8).collect();
        let mut dst_big = vec![0u8; dec_big.record_size()];
        assert_eq!(dec_big.decode(&wire_big, &mut dst_big).expect("dec big"), 2048);
        assert_eq!(dec_big.get_bytes(&dst_big, "blob"), Some(wire_big.as_slice()));

        let mut out_big = vec![0u8; 2048];
        assert_eq!(enc_big.encode(&dst_big, &mut out_big).expect("enc big"), 2048);
        assert_eq!(out_big, wire_big);

        // 3. Choice branch short-buffer errors must report the matched/selected branch's min_wire_bytes.
        let xsd_choice = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
            <xs:element name="Ch">
                <xs:complexType><xs:sequence><xs:choice>
                    <xs:element name="shortBranch" type="xs:unsignedByte" dfdl:length="1" dfdl:initiator="S"/>
                    <xs:element name="longBranch" type="xs:unsignedLong" dfdl:length="8" dfdl:initiator="L"/>
                </xs:choice></xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let schema_ch = compiler.compile_str(xsd_choice).expect("choice schema");
        let dec_ch = JitCompiler::compile(&schema_ch, None).expect("dec ch");
        let enc_ch = JitCompiler::compile_encoder(&schema_ch, None).expect("enc ch");
        assert_eq!(dec_ch.min_wire_bytes(), 2);

        let mut dst_ch = vec![0u8; dec_ch.record_size()];
        let err_dec = dec_ch.decode(b"L\x01\x02", &mut dst_ch).expect_err("short longBranch");
        assert_eq!(
            err_dec,
            JitError::BufferTooShort {
                expected: 9,
                actual: 3,
            }
        );

        assert!(enc_ch.set_discriminant(&mut dst_ch, 1));
        let mut out_ch = vec![0u8; 3];
        let err_enc = enc_ch.encode(&dst_ch, &mut out_ch).expect_err("small out for longBranch");
        assert_eq!(
            err_enc,
            JitError::DestinationTooSmall {
                required: 9,
                actual: 3,
            }
        );
    }

    #[test]
    fn test_gate1_codec_plan_parity_and_non_jit_rejections() {
        let compiler = SchemaCompiler::new();

        // Exhaustively verify non-JIT PhysicalCodecPlan variants fail closed with UnsupportedSchema.
        let non_jit_xsds = [
            // BinaryPacked
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryNumberRep="packed" binaryPackedSignCodes="C D F C" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="p" type="xs:int" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // BinaryBcd
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryNumberRep="bcd" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="b" type="xs:unsignedInt" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // BinaryFloat (ibm390Hex)
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryFloatRep="ibm390Hex" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="f" type="xs:float" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // BinaryDecimalOrBigInt
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" decimalSigned="yes" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="d" type="xs:decimal" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // BinaryBoolean with custom true rep
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryBooleanTrueRep="7" binaryBooleanFalseRep="0" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="z" type="xs:boolean" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // BinaryCalendar
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryCalendarRep="binarySeconds" binaryCalendarEpoch="1970-01-01T00:00:00" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="ts" type="xs:dateTime" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // Text number (Text variant on non-string scalar)
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="n" type="xs:int" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        ];

        for (idx, xsd) in non_jit_xsds.iter().enumerate() {
            let compiled = compiler.compile_str(xsd).expect("compile non-jit schema");
            assert!(
                matches!(
                    JitRecordLayout::from_schema(&compiled, None),
                    Err(JitError::UnsupportedSchema(_))
                ),
                "case {idx} must be rejected by JIT layout"
            );
        }

        // Verify supported PhysicalCodecPlan variants match ParserEngine and UnparserEngine byte-for-byte.
        let supported_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="littleEndian" alignment="1" representation="binary" lengthKind="implicit" encoding="US-ASCII" binaryFloatRep="ieee" binaryBooleanTrueRep="1" binaryBooleanFalseRep="0"/>
            <xs:element name="Rec">
                <xs:complexType><xs:sequence>
                    <xs:element name="b" type="xs:boolean"/>
                    <xs:element name="i" type="xs:int"/>
                    <xs:element name="f" type="xs:float"/>
                    <xs:element name="s" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="3"/>
                    <xs:element name="h" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="2"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let compiled = compiler.compile_str(supported_xsd).expect("supported schema");
        let dec = JitCompiler::compile(&compiled, None).expect("dec");
        let enc = JitCompiler::compile_encoder(&compiled, None).expect("enc");

        let mut wire = Vec::new();
        wire.extend_from_slice(&1u32.to_le_bytes()); // b = true
        wire.extend_from_slice(&(-42i32).to_le_bytes()); // i = -42
        wire.extend_from_slice(&3.5f32.to_le_bytes()); // f = 3.5
        wire.extend_from_slice(b"XYZ"); // s = "XYZ"
        wire.extend_from_slice(&[0xDE, 0xAD]); // h = DEAD

        let mut dst = vec![0u8; dec.record_size()];
        assert_eq!(dec.decode(&wire, &mut dst).expect("jit decode"), wire.len());
        assert_eq!(dec.get_value::<u8>(&dst, "b"), Some(1));
        assert_eq!(dec.get_value::<i32>(&dst, "i"), Some(-42));
        assert_eq!(dec.get_value::<f32>(&dst, "f"), Some(3.5));
        assert_eq!(dec.get_bytes(&dst, "s"), Some(b"XYZ".as_slice()));
        assert_eq!(dec.get_bytes(&dst, "h"), Some([0xDE, 0xAD].as_slice()));

        let mut reader = dfdl_core::io::bitstream::BitReader::new(
            dfdl_core::io::source::SliceByteSource::new(&wire),
            dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
            dfdl_core::io::traits::ByteOrder::BigEndian,
        );
        let doc = dfdl_core::kernel::parser::ParserEngine::new(&compiled, &mut reader)
            .parse_document()
            .expect("interpreter parse");

        let mut unparser_writer = dfdl_core::io::bitstream::BitWriter::new(
            dfdl_core::io::sink::VecByteSink::new(),
            dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
            dfdl_core::io::traits::ByteOrder::BigEndian,
        );
        dfdl_core::kernel::unparser::UnparserEngine::new(&compiled, &mut unparser_writer)
            .unparse_document(&doc)
            .expect("interpreter unparse");
        unparser_writer.flush().expect("flush");
        let unparser_wire = unparser_writer.into_sink().into_vec();

        let mut jit_wire = vec![0u8; wire.len()];
        assert_eq!(enc.encode(&dst, &mut jit_wire).expect("jit encode"), wire.len());
        assert_eq!(jit_wire, wire);
        assert_eq!(unparser_wire, wire);
    }

    #[test]
    fn test_gate2_framing_choice_and_group_ref_jit_parity() {
        let compiler = SchemaCompiler::new();

        // 1. Transparent GroupRef + FramingPlan leadingSkip & alignment parity.
        let group_framing_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bits" leadingSkip="0" trailingSkip="0" fillByte="%#r00;" representation="binary" lengthKind="implicit"/>
            <xs:group name="Hdr">
                <xs:sequence>
                    <xs:element name="tag" type="xs:unsignedByte"/>
                    <xs:element name="val" type="xs:unsignedShort" dfdl:leadingSkip="8" dfdl:alignment="16"/>
                </xs:sequence>
            </xs:group>
            <xs:element name="Msg">
                <xs:complexType><xs:sequence>
                    <xs:group ref="Hdr"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let compiled_gf = compiler.compile_str(group_framing_xsd).expect("group framing xsd");
        let dec_gf = JitCompiler::compile(&compiled_gf, None).expect("dec_gf");
        let enc_gf = JitCompiler::compile_encoder(&compiled_gf, None).expect("enc_gf");
        // tag (8 bits) + leadingSkip 8 bits -> bit 16 -> aligned to 16 -> val (16 bits) = 4 bytes
        let wire_gf = [0xAA, 0x00, 0x12, 0x34];
        let mut dst_gf = vec![0u8; dec_gf.record_size()];
        assert_eq!(dec_gf.decode(&wire_gf, &mut dst_gf).expect("decode gf"), 4);
        assert_eq!(dec_gf.get_value::<u8>(&dst_gf, "tag"), Some(0xAA));
        assert_eq!(dec_gf.get_value::<u16>(&dst_gf, "val"), Some(0x1234));
        let mut rt_gf = vec![0u8; 4];
        assert_eq!(enc_gf.encode(&dst_gf, &mut rt_gf).expect("encode gf"), 4);
        assert_eq!(rt_gf, wire_gf);

        // 2. ChoicePlan single-byte lookAhead dispatch parity.
        let choice_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
            <xs:element name="Pkt">
                <xs:complexType><xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
                    <xs:element name="small" type="xs:unsignedShort" dfdl:choiceBranchKey="1"/>
                    <xs:element name="wide" type="xs:unsignedInt" dfdl:choiceBranchKey="2"/>
                </xs:choice></xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let compiled_ch = compiler.compile_str(choice_xsd).expect("choice xsd");
        let dec_ch = JitCompiler::compile(&compiled_ch, None).expect("dec_ch");
        let w1 = [0x01, 0x2A];
        let mut d1 = vec![0u8; dec_ch.record_size()];
        assert_eq!(dec_ch.decode(&w1, &mut d1).expect("decode branch 0"), 2);
        let w2 = [0x02, 0x00, 0x00, 0x99];
        let mut d2 = vec![0u8; dec_ch.record_size()];
        assert_eq!(dec_ch.decode(&w2, &mut d2).expect("decode branch 1"), 4);

        // 3. Reject choiceBranchKeyRanges, duplicate single-byte tags, and explicit choiceLength.
        let reject_xsds = [
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
                <xs:element name="R"><xs:complexType><xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
                    <xs:element name="a" type="xs:unsignedShort" dfdlx:choiceBranchKeyRanges="1 3"/>
                </xs:choice></xs:complexType></xs:element>
            </xs:schema>"#,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
                <xs:element name="R"><xs:complexType><xs:choice dfdl:choiceLengthKind="explicit" dfdl:choiceLength="4">
                    <xs:element name="a" type="xs:unsignedShort" dfdl:choiceBranchKey="1"/>
                </xs:choice></xs:complexType></xs:element>
            </xs:schema>"#,
        ];
        for (i, xsd) in reject_xsds.iter().enumerate() {
            let compiled = compiler.compile_str(xsd).expect("compile reject choice");
            assert!(
                matches!(
                    JitRecordLayout::from_schema(&compiled, None),
                    Err(JitError::UnsupportedSchema(_))
                ),
                "choice reject case {i} must fail closed"
            );
        }
    }

    #[test]
    fn test_gate5_fixed_count_arrays_loop_and_unrolled() {
        use dfdl_core::infoset::DfdlSimpleType;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        let compiler = dfdl_schema::SchemaCompiler::new();
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bits" representation="binary" lengthKind="implicit"/>
            <xs:element name="TelemetryArray">
                <xs:complexType>
                    <xs:sequence>
                        <xs:element name="samples" type="xs:unsignedShort" minOccurs="16" maxOccurs="16" dfdl:occursCountKind="fixed"/>
                        <xs:element name="readings" type="xs:int" minOccurs="8" maxOccurs="8" dfdl:occursCountKind="fixed" dfdl:byteOrder="littleEndian"/>
                        <xs:element name="flags" type="xs:unsignedByte" minOccurs="3" maxOccurs="3" dfdl:occursCountKind="fixed"/>
                        <xs:element name="nibbles" type="xs:unsignedByte" minOccurs="4" maxOccurs="4" dfdl:occursCountKind="fixed" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:lengthUnits="bits"/>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let sch = compiler.compile_str(xsd).expect("compile fixed arrays");
        let dec = JitCompiler::compile(&sch, None).expect("compile array decoder");
        let enc = JitCompiler::compile_encoder(&sch, None).expect("compile array encoder");

        // `samples` (16x u16) + `readings` (8x i32) use Cranelift loops, so they are NOT unrolled into `fields`.
        assert_eq!(dec.arrays().len(), 4);
        assert!(dec.fields().iter().any(|f| f.name == "flags[0]"));
        assert!(dec.fields().iter().any(|f| f.name == "nibbles[3]"));
        assert!(!dec.fields().iter().any(|f| f.name == "samples[0]"));
        assert!(!dec.fields().iter().any(|f| f.name == "readings[0]"));
        assert_eq!(dec.min_wire_bytes(), 16 * 2 + 8 * 4 + 3 + 2);

        let mut host = vec![0u8; enc.record_size()];
        for i in 0..16u16 {
            assert!(enc.set_array_value(&mut host, "samples", i as usize, 1000 + i * 7));
        }
        for i in 0..8i32 {
            assert!(enc.set_array_value(&mut host, "readings", i as usize, -500 * (i + 1)));
        }
        for i in 0..3u8 {
            assert!(enc.set_array_value(&mut host, "flags", i as usize, 0xA0 + i));
        }
        for i in 0..4u8 {
            assert!(enc.set_array_value(&mut host, "nibbles", i as usize, (i + 1) & 0x0F));
        }
        assert!(!enc.set_array_value(&mut host, "samples", 16, 0u16));

        let mut wire = vec![0u8; enc.min_wire_bytes()];
        let encoded_len = enc.encode(&host, &mut wire).expect("encode array record");
        assert_eq!(encoded_len, enc.min_wire_bytes());
        assert_eq!(wire.get(..2), Some(&1000u16.to_be_bytes()[..]));
        assert_eq!(wire.get(32..36), Some(&(-500i32).to_le_bytes()[..]));

        let mut decoded = vec![0u8; dec.record_size()];
        let decoded_len = dec.decode(&wire, &mut decoded).expect("decode array record");
        assert_eq!(decoded_len, dec.min_wire_bytes());
        assert_eq!(dec.get_array_len(&decoded, "samples"), Some(16));
        for i in 0..16u16 {
            assert_eq!(
                dec.get_array_value::<u16>(&decoded, "samples", i as usize),
                Some(1000 + i * 7)
            );
        }
        for i in 0..8i32 {
            assert_eq!(
                dec.get_array_value::<i32>(&decoded, "readings", i as usize),
                Some(-500 * (i + 1))
            );
        }
        for i in 0..3u8 {
            assert_eq!(
                dec.get_array_value::<u8>(&decoded, "flags", i as usize),
                Some(0xA0 + i)
            );
        }
        for i in 0..4u8 {
            assert_eq!(
                dec.get_array_value::<u8>(&decoded, "nibbles", i as usize),
                Some(i + 1)
            );
        }

        // Verify parity against ParserEngine on the exact same wire bytes.
        let src = dfdl_core::io::source::SliceByteSource::new(&wire);
        let mut reader = dfdl_core::io::bitstream::BitReader::new(
            src,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let interp_doc = dfdl_core::kernel::parser::ParserEngine::new(&sch, &mut reader)
            .parse_document()
            .expect("interpreter parse");
        assert_eq!(interp_doc.root.as_ref().unwrap().children.len(), 16 + 8 + 3 + 4);

        // Short wire buffer must be rejected safely.
        let small_wire = wire.get(..wire.len().saturating_sub(1)).unwrap().to_vec();
        assert!(matches!(
            dec.decode(&small_wire, &mut decoded),
            Err(JitError::BufferTooShort { .. })
        ));

        // Forged OOB array layout must be rejected during validation.
        let forged_arr = JitRecordLayout {
            root_name: "ForgedArr".to_string(),
            fields: vec![],
            arrays: vec![JitArrayMeta {
                name: "bad".to_string(),
                simple_type: DfdlSimpleType::UnsignedInt,
                count: 8,
                wire_bit_offset: 0,
                wire_bit_stride: 32,
                byte_order: ByteOrder::BigEndian,
                dst_base_offset: 0,
                dst_elem_stride: 4,
                is_signed: false,
                is_float: false,
            }],
            choice_branches: vec![],
            record_size: 16, // too small for 8 * 4 = 32 bytes
            min_wire_bytes: 32,
            fill_byte: 0,
        };
        assert!(compile_record_with_options(forged_arr, JitOptimizationLevel::Aggressive).is_err());
    }

    #[test]
    fn test_gate5_hybrid_runtime_subtree_and_document_parity() {
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        let compiler = dfdl_schema::SchemaCompiler::new();
        // 1. Mixed schema: dynamic OVC outer envelope (InterpreterOnly) + fixed JIT-eligible inner block.
        let mixed_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
            <xs:element name="Envelope">
                <xs:complexType>
                    <xs:sequence>
                        <xs:element name="version" type="xs:unsignedByte"/>
                        <xs:element name="dynLen" type="xs:unsignedShort" dfdl:outputValueCalc="{ dfdl:valueLength(../jitBlock, 'bytes') }"/>
                        <xs:element name="jitBlock">
                            <xs:complexType>
                                <xs:sequence>
                                    <xs:element name="seqId" type="xs:unsignedInt"/>
                                    <xs:element name="vals" type="xs:unsignedShort" minOccurs="4" maxOccurs="4" dfdl:occursCountKind="fixed"/>
                                </xs:sequence>
                            </xs:complexType>
                        </xs:element>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let mixed_sch = compiler.compile_str(mixed_xsd).expect("compile mixed");
        let hybrid_mixed = HybridRuntime::new(&mixed_sch);
        let env_id = mixed_sch.find_term_by_name("Envelope").expect("Envelope id");
        let blk_id = mixed_sch.find_term_by_name("jitBlock").expect("jitBlock id");
        assert!(!hybrid_mixed.is_jit_eligible(env_id));
        assert!(hybrid_mixed.is_jit_eligible(blk_id));
        assert!(hybrid_mixed
            .eligibility_report()
            .iter()
            .any(|r| r.node_id == blk_id && matches!(r.eligibility, JitEligibility::Eligible { array_count: 1, .. })));

        // Direct subtree decode on `jitBlock`: 4-byte u32 + 4 * 2-byte u16 = 12 bytes
        let blk_wire = [0x12, 0x34, 0x56, 0x78, 0, 10, 0, 20, 0, 30, 0, 40];
        let blk_meta = hybrid_mixed
            .eligibility_report()
            .iter()
            .find(|r| r.node_id == blk_id)
            .expect("blk report");
        let record_size = if let JitEligibility::Eligible { record_size, .. } = blk_meta.eligibility
        {
            record_size
        } else {
            0
        };
        assert!(record_size > 0, "expected Eligible record_size");
        let mut blk_host = vec![0u8; record_size];
        assert_eq!(
            hybrid_mixed
                .decode_subtree_raw(blk_id, &blk_wire, &mut blk_host)
                .expect("compiled")
                .expect("decode ok"),
            12
        );
        assert!(hybrid_mixed.decode_subtree_raw(env_id, &blk_wire, &mut blk_host).is_none());

        // Document-level parse/unparse falls back to interpreter cleanly for mixed envelope.
        let env_wire = [1u8, 0, 12, 0x12, 0x34, 0x56, 0x78, 0, 10, 0, 20, 0, 30, 0, 40];
        let env_doc = hybrid_mixed.parse_document(&env_wire).expect("mixed parse");
        let env_roundtrip = hybrid_mixed.unparse_document(&env_doc).expect("mixed unparse");
        assert_eq!(env_roundtrip, env_wire);

        // 2. Flat JIT-eligible document with fixed array roundtrips via HybridRuntime JIT fast path
        // matching ParserEngine & UnparserEngine 1:1.
        let flat_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
            <xs:element name="Packet">
                <xs:complexType>
                    <xs:sequence>
                        <xs:element name="id" type="xs:unsignedInt"/>
                        <xs:element name="active" type="xs:boolean" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="bytes" dfdl:binaryBooleanTrueRep="1" dfdl:binaryBooleanFalseRep="0"/>
                        <xs:element name="temps" type="xs:short" minOccurs="4" maxOccurs="4" dfdl:occursCountKind="fixed"/>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let flat_sch = compiler.compile_str(flat_xsd).expect("compile flat");
        let hybrid_flat = HybridRuntime::new(&flat_sch);
        assert!(hybrid_flat.is_jit_eligible(flat_sch.root_element_id()));

        let mut raw_packet = vec![0xAA, 0xBB, 0xCC, 0xDD, 1];
        for t in [-10i16, 0, 250, -32000] {
            raw_packet.extend_from_slice(&t.to_be_bytes());
        }
        let doc_jit = hybrid_flat.parse_document(&raw_packet).expect("jit parse");
        let src = dfdl_core::io::source::SliceByteSource::new(&raw_packet);
        let mut reader = dfdl_core::io::bitstream::BitReader::new(
            src,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_interp = dfdl_core::kernel::parser::ParserEngine::new(&flat_sch, &mut reader)
            .parse_document()
            .expect("interp parse");
        assert_eq!(
            doc_jit.root.as_ref().unwrap().children.len(),
            doc_interp.root.as_ref().unwrap().children.len()
        );
        let unparsed = hybrid_flat.unparse_document(&doc_jit).expect("jit unparse");
        assert_eq!(unparsed, raw_packet);
    }
}
