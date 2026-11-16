//! JIT compiler for DFDL binary formats powered by Cranelift.
//!
//! Provides near-native, zero-heap-allocation decoding for fixed and structured binary
//! protocols by compiling DFDL schema layouts directly into native machine code.

#![deny(missing_docs)]

pub mod compiler;
pub mod error;
pub mod layout;

pub use compiler::{compile_record, JitDecoder};
pub use error::{JitError, JitResult};
pub use layout::{JitBranchLayout, JitFieldMeta, JitRecordLayout};

use dfdl_core::schema::ir::CompiledSchema;

/// High-level JIT compiler interface.
pub struct JitCompiler;

impl JitCompiler {
    /// Compiles a binary [`CompiledSchema`] into an executable native [`JitDecoder`].
    ///
    /// # Errors
    /// Returns [`JitError`] if schema analysis or machine code compilation fails.
    pub fn compile(schema: &CompiledSchema, root_name: Option<&str>) -> JitResult<JitDecoder> {
        let layout = JitRecordLayout::from_schema(schema, root_name)?;
        compile_record(layout)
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
    }
}
