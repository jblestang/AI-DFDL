use super::*;
use dfdl_schema::SchemaCompiler;
use std::time::Instant;

/// 256-bit (32-byte) big-endian binary telemetry packet DFDL schema fixture.
///
/// Defines a flat sequence of 11 explicit-length binary integers (`sync` through
/// `checksum`) totaling exactly 32 wire bytes with 1-byte alignment and no framing
/// gaps, exercising 1-, 2-, 4-, and 8-byte endianness-swapped scalar codecs:
///
/// ```text
/// Wire Bytes | Field      | XML Schema Type   | Width | Host Slot
/// -----------+------------+-------------------+-------+----------
/// 0..2       | sync       | xs:unsignedShort  | 2 B   | u16
/// 2..3       | msgId      | xs:unsignedByte   | 1 B   | u8
/// 3..7       | sequence   | xs:unsignedInt    | 4 B   | u32
/// 7..15      | timestamp  | xs:unsignedLong   | 8 B   | u64
/// 15..19     | latitude   | xs:int            | 4 B   | i32
/// 19..23     | longitude  | xs:int            | 4 B   | i32
/// 23..25     | altitude   | xs:short          | 2 B   | i16
/// 25..27     | velocity   | xs:short          | 2 B   | i16
/// 27..29     | heading    | xs:unsignedShort  | 2 B   | u16
/// 29..30     | status     | xs:unsignedByte   | 1 B   | u8
/// 30..32     | checksum   | xs:unsignedShort  | 2 B   | u16
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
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

/// Canonical 32-byte big-endian wire payload matching [`TELEMETRY_256BIT_XSD`].
///
/// Includes both positive and negative signed 32-bit coordinates (`latitude = 45513232`,
/// `longitude = -45513232` in two's complement) as well as 8-, 16-, and 64-bit scalars
/// to verify big-endian byte swapping and signed representation fidelity across decode
/// and encode roundtrips.
const TELEMETRY_256BIT_PAYLOAD: [u8; 32] = [
    0xEB, 0x90, // sync = 0xEB90 (60304)
    0x42, // msgId = 0x42 (66)
    0x00, 0x01, 0xE2, 0x40, // sequence = 123456
    0x00, 0x00, 0x01, 0x8C, 0x12, 0x34, 0x56, 0x78, // timestamp = 0x18C12345678
    0x02, 0xB6, 0x7A, 0x10, // latitude = 45513232
    0xFD, 0x49, 0x85, 0xF0, // longitude = -45513232
    0x0B, 0xB8, // altitude = 3000
    0x01, 0xF4, // velocity = 500
    0x00, 0xB4, // heading = 180
    0x01, // status = 1
    0x12, 0x34, // checksum = 0x1234 (4660)
];

/// 24-bit (3-byte) sub-byte bitfield packet DFDL schema fixture.
///
/// Packs five bit-aligned unsigned fields (`2 + 5 + 3 + 1 + 13 = 24` bits) in
/// big-endian, MSB-first bit order across byte boundaries (`sublabel` spans bits
/// `[7..10)` across bytes 0 and 1; `code` spans bits `[11..24)` across bytes 1 and 2).
///
/// ```text
/// Bit:  0..1        2..6    7..9      10        11..23
///       +-----------+-------+---------+---------+-------------------+
///       | wordFormat| label |sublabel |indicator|       code        |
///       |  (2 bits) |(5 b.) |(3 bits) | (1 bit) |    (13 bits)      |
///       +-----------+-------+---------+---------+-------------------+
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Bit Alignment)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Bit-Length Binary Integers)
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

/// 3-byte MSB-first bitfield payload `[0x99, 0xD0, 0x01]` for [`SUB_BYTE_BITFIELDS_XSD`].
///
/// Byte-to-bit breakdown:
/// ```text
/// 0x99 = 1001_1001  -> wordFormat = 10 (2), label = 01100 (12), sublabel MSB = 1
/// 0xD0 = 1101_0000  -> sublabel LSBs = 11 -> 111 (7), indicator = 0, code top 5 bits = 10000
/// 0x01 = 0000_0001  -> code bottom 8 bits = 00000001 -> 1_0000_0000_0001 (4097 / 0x1001)
/// ```
const SUB_BYTE_BITFIELDS_PAYLOAD: [u8; 3] = [0x99, 0xD0, 0x01];

mod decode_encode;
mod guards_and_bounds;
mod parity_and_gates;
