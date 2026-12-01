//! JIT compiler for DFDL binary formats powered by Cranelift.
//!
//! Provides near-native, zero-heap-allocation decoding for fixed and structured binary
//! protocols by compiling DFDL schema layouts directly into native machine code.

#![deny(missing_docs)]

pub mod compiler;
pub mod error;
pub mod layout;
pub mod optimizer;

pub use compiler::{
    compile_encoder, compile_encoder_with_options, compile_record, compile_record_with_options,
    JitDecoder, JitEncoder, JitScalar,
};
pub use error::{JitError, JitResult};
pub use layout::{JitBranchLayout, JitFieldMeta, JitRecordLayout};
pub use optimizer::{JitOptimizationLevel, JitOptimizer, OptimizedOp, OptimizedPlan};

use dfdl_core::schema::ir::CompiledSchema;

/// High-level JIT compiler interface.
pub struct JitCompiler;

impl JitCompiler {
    /// Compiles a binary [`CompiledSchema`] into an executable native [`JitDecoder`] with aggressive optimizations.
    ///
    /// # Errors
    /// Returns [`JitError`] if schema analysis or machine code compilation fails.
    pub fn compile(schema: &CompiledSchema, root_name: Option<&str>) -> JitResult<JitDecoder> {
        Self::compile_with_options(schema, root_name, JitOptimizationLevel::Aggressive)
    }

    /// Compiles a binary [`CompiledSchema`] into an executable native [`JitDecoder`] with specified optimization level.
    ///
    /// # Errors
    /// Returns [`JitError`] if schema analysis or machine code compilation fails.
    pub fn compile_with_options(
        schema: &CompiledSchema,
        root_name: Option<&str>,
        opt_level: JitOptimizationLevel,
    ) -> JitResult<JitDecoder> {
        let layout = JitRecordLayout::from_schema(schema, root_name)?;
        compile_record_with_options(layout, opt_level)
    }

    /// Compiles a binary [`CompiledSchema`] into an executable native [`JitEncoder`] with aggressive optimizations.
    ///
    /// # Errors
    /// Returns [`JitError`] if schema analysis or machine code compilation fails.
    pub fn compile_encoder(
        schema: &CompiledSchema,
        root_name: Option<&str>,
    ) -> JitResult<JitEncoder> {
        Self::compile_encoder_with_options(schema, root_name, JitOptimizationLevel::Aggressive)
    }

    /// Compiles a binary [`CompiledSchema`] into an executable native [`JitEncoder`] with specified optimization level.
    ///
    /// # Errors
    /// Returns [`JitError`] if schema analysis or machine code compilation fails.
    pub fn compile_encoder_with_options(
        schema: &CompiledSchema,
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

    #[test]
    fn test_telemetry_256bit_jit_decode() {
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

        let decoder = JitCompiler::compile(&schema, None).expect("JIT compile failed");
        assert_eq!(decoder.min_wire_bytes(), 32);

        // 32-byte binary telemetry payload
        let payload: [u8; 32] = [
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

        // Benchmark JIT decode latency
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

        let decoder = JitCompiler::compile(&schema, None).expect("JIT compile failed");
        assert_eq!(decoder.min_wire_bytes(), 3); // 2 + 5 + 3 + 1 + 13 = 24 bits = 3 bytes

        // Wire: 24 bits:
        // wordFormat = 2 (0b10, 2 bits)
        // label = 12 (0b01100, 5 bits)
        // sublabel = 7 (0b111, 3 bits)
        // indicator = 0 (0b0, 1 bit)
        // code = 4097 (0b1_0000_0000_0001, 13 bits)
        // Bitstream:
        // Byte 0: 10_01100_1 -> 0x99
        // Byte 1: 11_0_10000 -> 0xD0
        // Byte 2: 00000001   -> 0x01
        let payload: [u8; 3] = [0x99, 0xD0, 0x01];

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

        // Benchmark sub-byte JIT decode latency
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

        let decoder = JitCompiler::compile(&schema, None).expect("decoder compile failed");
        let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile failed");

        let payload: [u8; 32] = [
            0xEB, 0x90,             // sync
            0x42,                   // msgId
            0x00, 0x01, 0xE2, 0x40, // sequence = 123456
            0x00, 0x00, 0x01, 0x8C, 0x12, 0x34, 0x56, 0x78, // timestamp
            0x02, 0xB6, 0x7A, 0x10, // latitude
            0xFD, 0x49, 0x85, 0xF0, // longitude
            0x0B, 0xB8,             // altitude
            0x01, 0xF4,             // velocity
            0x00, 0xB4,             // heading
            0x01,                   // status
            0x12, 0x34,             // checksum
        ];

        let mut record_buf = vec![0u8; decoder.record_size()];
        decoder.decode(&payload, &mut record_buf).expect("decode failed");

        let mut wire_out = vec![0u8; encoder.min_wire_bytes()];
        let written = encoder.encode(&record_buf, &mut wire_out).expect("encode failed");
        assert_eq!(written, 32);
        assert_eq!(wire_out.as_slice(), payload.as_slice(), "Bit-exact roundtrip failed!");

        // Benchmark JIT encode latency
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

        let decoder = JitCompiler::compile(&schema, None).expect("decoder compile failed");
        let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile failed");

        let payload: [u8; 3] = [0x99, 0xD0, 0x01];

        let mut record_buf = vec![0u8; decoder.record_size()];
        decoder.decode(&payload, &mut record_buf).expect("decode failed");

        let mut wire_out = vec![0u8; encoder.min_wire_bytes()];
        let written = encoder.encode(&record_buf, &mut wire_out).expect("encode failed");
        assert_eq!(written, 3);
        assert_eq!(wire_out.as_slice(), payload.as_slice(), "Sub-byte bit-exact roundtrip failed!");

        // Benchmark sub-byte JIT encode latency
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
}
