//! Comprehensive multi-backend differential parity suite (`AUD-F19`).
//!
//! Compares execution parity across:
//! - `ParserEngine` (general path, `force_general_exec = true`)
//! - `DirectArenaParser` (`parse_into_arena_checked`, `force_general_exec = false`)
//! - `PortableValidator` (when `ValidatorPlan::compile` succeeds)
//! - `JitDecoder` & `JitEncoder` under both `Standard` and `Aggressive` optimization levels
//!   (when `JitRecordLayout::from_schema` succeeds)
//! - `UnparserEngine` (general path) vs `UnparserEngine::unparse_arena` (arena fast path)
//!
//! Covers 26 distinct multi-feature DFDL 1.0 schemas with curated valid, truncated, and
//! malformed inputs plus 32 deterministic PRNG payloads per schema (`>= 800` vectors).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::InfosetArena;

/// Bit-exact comparison of two `InfosetDocument` trees (`NaN == NaN`, `-0.0 != +0.0`).
fn docs_bitwise_eq(a: &InfosetDocument, b: &InfosetDocument) -> bool {
    match (&a.root, &b.root) {
        (Some(ra), Some(rb)) => elems_bitwise_eq(ra, rb),
        (None, None) => true,
        _ => false,
    }
}

fn elems_bitwise_eq(a: &InfosetElement, b: &InfosetElement) -> bool {
    let state_eq = match (&a.state, &b.state) {
        (ElementState::Value(va), ElementState::Value(vb)) => va.bitwise_eq(vb),
        (ElementState::Nil, ElementState::Nil) | (ElementState::NoValue, ElementState::NoValue) => {
            true
        }
        _ => false,
    };
    a.name == b.name
        && a.is_hidden == b.is_hidden
        && a.nil_attribute == b.nil_attribute
        && state_eq
        && a.children.len() == b.children.len()
        && a.children.iter().zip(b.children.iter()).all(|(ca, cb)| {
            let (InfosetNode::Element(ea), InfosetNode::Element(eb)) = (ca, cb);
            elems_bitwise_eq(ea, eb)
        })
}
use dfdl_core::io::{BitOrder, BitReader, BitWriter, ByteOrder, SliceByteSource, VecByteSink};
use dfdl_core::limits::ResourceLimits;
use dfdl_jit::{
    compile_encoder_with_options, compile_record_with_options, JitOptimizationLevel,
    JitRecordLayout,
};
use dfdl_parser::ParserEngine;
use dfdl_schema::SchemaCompiler;
use dfdl_unparser::UnparserEngine;
use dfdl_validator::{PortableValidator, ValidatorConfig, ValidatorPlan};

/// Deterministic xorshift64 PRNG for reproducible differential fuzz vectors.
struct DiffPrng(u64);

impl DiffPrng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn fill_bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push((self.next_u64() & 0xff) as u8);
        }
        out
    }

    fn mutate(&mut self, base: &[u8]) -> Vec<u8> {
        let mut out = base.to_vec();
        if out.is_empty() {
            let n = (self.next_u64() as usize) % 16;
            return self.fill_bytes(n);
        }
        let op = self.next_u64() % 4;
        match op {
            // Flip a random byte.
            0 => {
                let idx = (self.next_u64() as usize) % out.len();
                out[idx] ^= 1u8 << ((self.next_u64() as u8) % 8);
            }
            // Truncate to a shorter prefix.
            1 => {
                let new_len = (self.next_u64() as usize) % out.len();
                out.truncate(new_len);
            }
            // Append random trailing bytes.
            2 => {
                let n = 1 + ((self.next_u64() as usize) % 8);
                let extra = self.fill_bytes(n);
                out.extend_from_slice(&extra);
            }
            // Replace a byte with an arbitrary value.
            _ => {
                let idx = (self.next_u64() as usize) % out.len();
                out[idx] = (self.next_u64() & 0xff) as u8;
            }
        }
        out
    }
}

/// Specification for one differential parity schema fixture.
struct SchemaSpec {
    name: &'static str,
    xsd: &'static str,
    curated: &'static [&'static [u8]],
    /// Set to `false` when the schema intentionally allows non-byte-aligned trailing bits
    /// or `bitOrder="leastSignificantBitFirst"` where byte-oriented `JitDecoder` differs.
    check_jit: bool,
    /// Set to `false` when `PortableValidator` is intentionally not expected to match
    /// `ParserEngine` bit-for-bit on malformed inputs.
    check_validator: bool,
    /// Default PRNG payload size range when no curated sample exists.
    max_rand_len: usize,
}

const BIN_HDR: &str = r#"<dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
    alignment="8" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
    encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
    binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee"
    binaryBooleanTrueRep="1" binaryBooleanFalseRep="0"
    sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
    floating="no" leadingSkip="0" trailingSkip="0" occursCountKind="fixed"/>"#;

fn schema_specs() -> Vec<SchemaSpec> {
    vec![
        // 1. Flat BE unsigned ints (u8, u16, u32, u64).
        SchemaSpec {
            name: "01_flat_be_uints",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="a" type="xs:unsignedByte"/>
                    <xs:element name="b" type="xs:unsignedShort"/>
                    <xs:element name="c" type="xs:unsignedInt"/>
                    <xs:element name="d" type="xs:unsignedLong"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[
                &[
                    1, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
                    0x0e, 0x0f,
                ],
                &[1, 2, 3],
                &[],
            ],
            check_jit: true,
            check_validator: true,
            max_rand_len: 20,
        },
        // 2. Flat LE signed ints (i8, i16, i32, i64).
        SchemaSpec {
            name: "02_flat_le_sints",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="littleEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="a" type="xs:byte"/>
                    <xs:element name="b" type="xs:short"/>
                    <xs:element name="c" type="xs:int"/>
                    <xs:element name="d" type="xs:long"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[
                &[
                    0xff, 0xfe, 0xff, 0xfc, 0xff, 0xff, 0xff, 0x01, 0, 0, 0, 0, 0, 0, 0,
                ],
                &[0x01, 0x02],
                &[],
            ],
            check_jit: true,
            check_validator: true,
            max_rand_len: 20,
        },
        // 3. Mixed BE/LE IEEE-754 floats (xs:float, xs:double).
        SchemaSpec {
            name: "03_mixed_ieee_floats",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryFloatRep="ieee" binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="f_be" type="xs:float" dfdl:byteOrder="bigEndian"/>
                    <xs:element name="d_le" type="xs:double" dfdl:byteOrder="littleEndian"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[
                &[
                    0x3f, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x3f,
                ],
                &[
                    0x7f, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf8, 0x7f,
                ],
                &[0x3f, 0x80],
            ],
            check_jit: true,
            check_validator: true,
            max_rand_len: 16,
        },
        // 4. Sub-byte MSB-first bitfields (1, 3, 4, 5, 7, 12 bits = 32 bits = 4 bytes).
        SchemaSpec {
            name: "04_subbyte_msb_bitfields",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="1" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bits"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="b1" type="xs:unsignedByte" dfdl:length="1"/>
                    <xs:element name="b3" type="xs:unsignedByte" dfdl:length="3"/>
                    <xs:element name="b4" type="xs:unsignedByte" dfdl:length="4"/>
                    <xs:element name="b5" type="xs:unsignedByte" dfdl:length="5"/>
                    <xs:element name="b7" type="xs:unsignedByte" dfdl:length="7"/>
                    <xs:element name="b12" type="xs:unsignedShort" dfdl:length="12"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[&[0b1010_1100, 0x12, 0x34, 0x56], &[0xff, 0xff], &[]],
            check_jit: true,
            check_validator: true,
            max_rand_len: 8,
        },
        // 5. Sub-byte LSB-first bitfields.
        SchemaSpec {
            name: "05_subbyte_lsb_bitfields",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="littleEndian" bitOrder="leastSignificantBitFirst"
                        alignment="1" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bits"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="a" type="xs:unsignedByte" dfdl:length="3"/>
                    <xs:element name="b" type="xs:unsignedByte" dfdl:length="5"/>
                    <xs:element name="c" type="xs:unsignedShort" dfdl:length="12"/>
                    <xs:element name="d" type="xs:unsignedByte" dfdl:length="4"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[&[0b1010_1011, 0xcd, 0xef], &[0x01], &[]],
            check_jit: false,
            check_validator: true,
            max_rand_len: 8,
        },
        // 6. Binary booleans (1-bit & 8-bit, trueRep=1, falseRep=0).
        SchemaSpec {
            name: "06_binary_booleans",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="1" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bits"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        binaryBooleanTrueRep="1" binaryBooleanFalseRep="0"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="flag1" type="xs:boolean" dfdl:length="1"/>
                    <xs:element name="pad" type="xs:unsignedByte" dfdl:length="7"/>
                    <xs:element name="flag8" type="xs:boolean" dfdl:length="8"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[&[0x80, 0x01], &[0x00, 0x00], &[0x80, 0x02], &[0x80]],
            // `JitRecordLayout` does not yet support `xs:boolean` (previously hidden by `.ok()` masking).
            check_jit: false,
            check_validator: true,
            max_rand_len: 4,
        },
        // 7. Fixed hexBinary + US-ASCII & UTF-8 strings.
        SchemaSpec {
            name: "07_fixed_hex_and_strings",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        textPadKind="none" textTrimKind="none" truncateSpecifiedLengthString="no"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="h" type="xs:hexBinary" dfdl:length="4"/>
                    <xs:element name="a" type="xs:string" dfdl:length="4" dfdl:encoding="US-ASCII"/>
                    <xs:element name="u" type="xs:string" dfdl:length="4" dfdl:encoding="UTF-8" dfdl:encodingErrorPolicy="replace"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[
                b"\xde\xad\xbe\xefABCDwxyz",
                b"\x00\x01\x02\x03abcd\xff\xfe\xfd\xfc",
                b"short",
            ],
            // Terms `a`/`u` use text representations unsupported by `JitRecordLayout` /
            // `PortableValidator` (previously hidden by `.ok()` masking).
            check_jit: false,
            check_validator: false,
            max_rand_len: 16,
        },
        // 8. Framing: leadingSkip + alignment + trailingSkip + fillByte=0xAA.
        SchemaSpec {
            name: "08_framing_skip_align_fill",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="1" alignmentUnits="bytes" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#rAA;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="a" type="xs:unsignedByte" dfdl:leadingSkip="1"/>
                    <xs:element name="b" type="xs:unsignedShort" dfdl:alignment="4" dfdl:trailingSkip="1"/>
                    <xs:element name="c" type="xs:unsignedByte"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[
                &[0xaa, 0x01, 0xaa, 0xaa, 0x02, 0x03, 0xaa, 0x04],
                &[0xaa, 0x01, 0x02],
                &[],
            ],
            // Term `b` uses unaligned framing/skip unsupported by `JitRecordLayout` /
            // `PortableValidator` (previously hidden by `.ok()` masking).
            check_jit: false,
            check_validator: false,
            max_rand_len: 12,
        },
        // 9. Fixed-count binary scalar array.
        SchemaSpec {
            name: "09_fixed_scalar_array",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0" occursCountKind="fixed"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="x" type="xs:unsignedShort" minOccurs="4" maxOccurs="4"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[&[0, 1, 0, 2, 0, 3, 0, 4], &[0, 1, 0, 2], &[]],
            check_jit: true,
            check_validator: true,
            max_rand_len: 12,
        },
        // 10. Fixed-count complex array.
        SchemaSpec {
            name: "10_fixed_complex_array",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0" occursCountKind="fixed"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="item" minOccurs="3" maxOccurs="3"><xs:complexType><xs:sequence>
                        <xs:element name="k" type="xs:unsignedByte"/>
                        <xs:element name="v" type="xs:unsignedShort"/>
                    </xs:sequence></xs:complexType></xs:element>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[&[1, 0, 10, 2, 0, 20, 3, 0, 30], &[1, 0, 10], &[]],
            check_jit: true,
            check_validator: true,
            max_rand_len: 12,
        },
        // 11. Initiator-dispatched 1-byte binary choice.
        SchemaSpec {
            name: "11_initiator_binary_choice",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="yes" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:choice>
                    <xs:element name="a" type="xs:unsignedShort" dfdl:length="2" dfdl:initiator="A"/>
                    <xs:element name="b" type="xs:unsignedInt" dfdl:length="4" dfdl:initiator="B"/>
                </xs:choice></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[b"A\x01\x02", b"B\x01\x02\x03\x04", b"C\x00\x00", b"A"],
            check_jit: true,
            // Initiator-based choice dispatch is unsupported by `PortableValidator`
            // (previously hidden by `.ok()` masking).
            check_validator: false,
            max_rand_len: 8,
        },
        // 12. choiceDispatchKey binary choice with differing branch lengths.
        SchemaSpec {
            name: "12_dispatch_key_choice",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
                    <xs:choice dfdl:choiceDispatchKey="{ xs:string(./tag) }">
                        <xs:element name="a" type="xs:unsignedShort" dfdl:length="2" dfdl:choiceBranchKey="1"/>
                        <xs:element name="b" type="xs:unsignedInt" dfdl:length="4" dfdl:choiceBranchKey="2"/>
                    </xs:choice>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[&[1, 0x0a, 0x0b], &[2, 1, 2, 3, 4], &[3, 0, 0], &[1, 0]],
            // `JitRecordLayout` does not support `choiceDispatchKey` (previously hidden by `.ok()` masking).
            check_jit: false,
            check_validator: true,
            max_rand_len: 8,
        },
        // 13. Nested choice inside choice.
        SchemaSpec {
            name: "13_nested_choice",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="t1" type="xs:unsignedByte" dfdl:length="1"/>
                    <xs:choice dfdl:choiceDispatchKey="{ xs:string(./t1) }">
                        <xs:sequence dfdl:choiceBranchKey="1">
                            <xs:element name="t2" type="xs:unsignedByte" dfdl:length="1"/>
                            <xs:choice dfdl:choiceDispatchKey="{ xs:string(./t2) }">
                                <xs:element name="x" type="xs:unsignedByte" dfdl:length="1" dfdl:choiceBranchKey="10"/>
                                <xs:element name="y" type="xs:unsignedShort" dfdl:length="2" dfdl:choiceBranchKey="20"/>
                            </xs:choice>
                        </xs:sequence>
                        <xs:element name="z" type="xs:unsignedInt" dfdl:length="4" dfdl:choiceBranchKey="2"/>
                    </xs:choice>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[
                &[1, 10, 0x55],
                &[1, 20, 0x11, 0x22],
                &[2, 1, 2, 3, 4],
                &[1, 99, 0],
            ],
            // `JitRecordLayout` does not support `choiceDispatchKey` (previously hidden by `.ok()` masking).
            check_jit: false,
            check_validator: true,
            max_rand_len: 8,
        },
        // 14. dfdlx:repType + repValues + XSD enumeration / range facets.
        SchemaSpec {
            name: "14_reptype_and_facets",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                        xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:simpleType name="u8Rep">
                    <xs:restriction base="xs:unsignedByte"/>
                </xs:simpleType>
                <xs:simpleType name="modeEnum" dfdlx:repType="u8Rep">
                    <xs:restriction base="xs:string">
                        <xs:enumeration value="OFF" dfdlx:repValues="0"/>
                        <xs:enumeration value="ON" dfdlx:repValues="1"/>
                    </xs:restriction>
                </xs:simpleType>
                <xs:simpleType name="pct">
                    <xs:restriction base="xs:unsignedByte">
                        <xs:minInclusive value="0"/><xs:maxInclusive value="100"/>
                    </xs:restriction>
                </xs:simpleType>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="mode" type="modeEnum"/>
                    <xs:element name="level" type="pct"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[&[0, 50], &[1, 100], &[1, 200], &[9, 50]],
            check_jit: false,
            check_validator: true,
            max_rand_len: 4,
        },
        // 15. Delimited UTF-8 CSV (infix separator + NL terminator).
        SchemaSpec {
            name: "15_delimited_csv",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="text" encoding="UTF-8" encodingErrorPolicy="replace"
                        byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="1" alignmentUnits="bytes" lengthKind="delimited"
                        sequenceKind="ordered" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty"
                        initiatedContent="no" initiator="" terminator="" separator=""
                        textPadKind="none" textTrimKind="none" fillByte="%#r20;"
                        documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both"
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence dfdl:separator="," dfdl:terminator="%NL;">
                    <xs:element name="a" type="xs:string"/>
                    <xs:element name="b" type="xs:string"/>
                    <xs:element name="c" type="xs:string"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[b"foo,bar,baz\n", b",,z\n", b"no_nl,here"],
            check_jit: false,
            check_validator: false,
            max_rand_len: 20,
        },
        // 16. Postfix separators + trailingEmpty suppression.
        SchemaSpec {
            name: "16_postfix_trailing_empty",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="text" encoding="US-ASCII" encodingErrorPolicy="replace"
                        byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="1" alignmentUnits="bytes" lengthKind="delimited"
                        sequenceKind="ordered" separatorPosition="postfix" separatorSuppressionPolicy="trailingEmpty"
                        initiatedContent="no" initiator="" terminator="" separator=""
                        textPadKind="none" textTrimKind="none" fillByte="%#r20;"
                        documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both"
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence dfdl:separator=";">
                    <xs:element name="a" type="xs:string" minOccurs="0"/>
                    <xs:element name="b" type="xs:string" minOccurs="0"/>
                    <xs:element name="c" type="xs:string" minOccurs="0"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[b"a;b;c;", b"a;", b""],
            check_jit: false,
            check_validator: false,
            max_rand_len: 16,
        },
        // 17. Text numbers (xs:int, xs:decimal, xs:double, pad/trim).
        SchemaSpec {
            name: "17_text_numbers_pad_trim",
            xsd: r##"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="text" encoding="US-ASCII" encodingErrorPolicy="replace"
                        byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="1" alignmentUnits="bytes" lengthKind="delimited"
                        sequenceKind="ordered" separatorPosition="infix" separatorSuppressionPolicy="never"
                        initiatedContent="no" initiator="" terminator="" separator=""
                        textNumberRep="standard" textStandardBase="10" textNumberCheckPolicy="lax"
                        textNumberPattern="#,##0.###;-#,##0.###" textStandardZeroRep=""
                        textStandardDecimalSeparator="." textStandardGroupingSeparator=","
                        textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"
                        textNumberRounding="explicit" textNumberRoundingMode="roundHalfEven" textNumberRoundingIncrement="0"
                        textPadKind="none" textTrimKind="padChar" textNumberPadCharacter="%SP;"
                        textNumberJustification="right" fillByte="%#r20;"
                        emptyValueDelimiterPolicy="both" floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence dfdl:separator=",">
                    <xs:element name="i" type="xs:int"/>
                    <xs:element name="d" type="xs:decimal"/>
                    <xs:element name="f" type="xs:double"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"##,
            curated: &[b" 42, -3.25, 1.5E2", b"0,0.0,NaN", b"+-1,2,3"],
            check_jit: false,
            check_validator: false,
            max_rand_len: 20,
        },
        // 18. escapeCharacter escape scheme.
        SchemaSpec {
            name: "18_escape_character_scheme",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:defineEscapeScheme name="es">
                        <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="/"
                            escapeEscapeCharacter="\" extraEscapedCharacters=";"
                            generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all"/>
                    </dfdl:defineEscapeScheme>
                    <dfdl:format representation="text" encoding="US-ASCII" encodingErrorPolicy="replace"
                        byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="1" alignmentUnits="bytes" lengthKind="delimited"
                        sequenceKind="ordered" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty"
                        initiatedContent="no" initiator="" terminator="" separator=""
                        textPadKind="none" textTrimKind="none" fillByte="%#r20;"
                        escapeSchemeRef="es" emptyValueDelimiterPolicy="both"
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence dfdl:separator=",">
                    <xs:element name="a" type="xs:string"/>
                    <xs:element name="b" type="xs:string"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[b"a/,b,c/;d", b"plain,text", b"\\/,end"],
            check_jit: false,
            check_validator: false,
            max_rand_len: 16,
        },
        // 19. escapeBlock escape scheme.
        SchemaSpec {
            name: "19_escape_block_scheme",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:defineEscapeScheme name="eb">
                        <dfdl:escapeScheme escapeKind="escapeBlock" escapeBlockStart="&quot;" escapeBlockEnd="&quot;"
                            escapeEscapeCharacter="&quot;" extraEscapedCharacters=""
                            generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all"/>
                    </dfdl:defineEscapeScheme>
                    <dfdl:format representation="text" encoding="US-ASCII" encodingErrorPolicy="replace"
                        byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="1" alignmentUnits="bytes" lengthKind="delimited"
                        sequenceKind="ordered" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty"
                        initiatedContent="no" initiator="" terminator="" separator=""
                        textPadKind="none" textTrimKind="none" fillByte="%#r20;"
                        escapeSchemeRef="eb" emptyValueDelimiterPolicy="both"
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence dfdl:separator=",">
                    <xs:element name="a" type="xs:string"/>
                    <xs:element name="b" type="xs:string"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[b"\"a,b\",\"c\"\"d\"", b"hi,there", b"\"unclosed,val"],
            check_jit: false,
            check_validator: false,
            max_rand_len: 18,
        },
        // 20. Nilable elements (nilKind=literalValue, nilValue="%ES; NIL").
        SchemaSpec {
            name: "20_nilable_literal_values",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="text" encoding="US-ASCII" encodingErrorPolicy="replace"
                        byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="1" alignmentUnits="bytes" lengthKind="delimited"
                        sequenceKind="ordered" separatorPosition="infix" separatorSuppressionPolicy="never"
                        initiatedContent="no" initiator="" terminator="" separator=""
                        nilKind="literalValue" nilValue="%ES; NIL" nilValueDelimiterPolicy="both"
                        useNilForDefault="no" textPadKind="none" textTrimKind="none" fillByte="%#r20;"
                        emptyValueDelimiterPolicy="both" floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence dfdl:separator=",">
                    <xs:element name="a" type="xs:string" nillable="true"/>
                    <xs:element name="b" type="xs:string" nillable="true"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[b"NIL,hello", b",NIL", b"x,y"],
            check_jit: false,
            check_validator: false,
            max_rand_len: 14,
        },
        // 21. Variable-length occursCountKind="expression" binary array.
        SchemaSpec {
            name: "21_var_occurs_expression",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="n" type="xs:unsignedByte"/>
                    <xs:element name="items" type="xs:unsignedShort" minOccurs="0" maxOccurs="unbounded"
                                dfdl:occursCountKind="expression" dfdl:occursCount="{ ../n }"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[&[0], &[2, 0, 1, 0, 2], &[3, 0, 1]],
            check_jit: false,
            check_validator: false,
            max_rand_len: 10,
        },
        // 22. Variable-length occursCountKind="parsed" + testPattern="." discriminator.
        SchemaSpec {
            name: "22_parsed_array_dot_discrim",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="text" encoding="UTF-8" encodingErrorPolicy="error"
                        byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="1" alignmentUnits="bytes" lengthKind="explicit" lengthUnits="bytes"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        textPadKind="none" textTrimKind="none" truncateSpecifiedLengthString="no"
                        fillByte="%#r20;" floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="ch" type="xs:string" dfdl:length="1" minOccurs="0" maxOccurs="16"
                                dfdl:occursCountKind="parsed">
                        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                            <dfdl:discriminator testKind="pattern" testPattern="."/>
                        </xs:appinfo></xs:annotation>
                    </xs:element>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[b"abcd", b"", b"a\xffb"],
            check_jit: false,
            check_validator: false,
            max_rand_len: 10,
        },
        // 23. Unordered sequence with initiators and repeating members.
        SchemaSpec {
            name: "23_unordered_sequence",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="text" encoding="US-ASCII" encodingErrorPolicy="replace"
                        byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="1" alignmentUnits="bytes" lengthKind="delimited"
                        sequenceKind="ordered" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty"
                        initiatedContent="no" initiator="" terminator="" separator=""
                        textPadKind="none" textTrimKind="none" fillByte="%#r20;"
                        emptyValueDelimiterPolicy="both" floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType>
                    <xs:sequence dfdl:sequenceKind="unordered" dfdl:separator=",">
                        <xs:element name="a" type="xs:string" dfdl:initiator="A:" minOccurs="0" maxOccurs="4" dfdl:occursCountKind="parsed"/>
                        <xs:element name="b" type="xs:string" dfdl:initiator="B:" minOccurs="0" maxOccurs="4" dfdl:occursCountKind="parsed"/>
                    </xs:sequence>
                </xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[b"B:1,A:2,B:3", b"A:x", b""],
            check_jit: false,
            check_validator: false,
            max_rand_len: 16,
        },
        // 24. lengthKind="prefixed" + lengthKind="endOfParent" last child.
        SchemaSpec {
            name: "24_prefixed_and_end_of_parent",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="1" alignmentUnits="bytes" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        prefixIncludesPrefixLength="no" textPadKind="none" textTrimKind="none"
                        truncateSpecifiedLengthString="no"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:simpleType name="u8Len" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="bytes">
                    <xs:restriction base="xs:unsignedByte"/>
                </xs:simpleType>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="head" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="u8Len" dfdl:lengthUnits="bytes"/>
                    <xs:element name="box" dfdl:lengthKind="explicit" dfdl:length="6" dfdl:lengthUnits="bytes"><xs:complexType><xs:sequence>
                        <xs:element name="tag" type="xs:unsignedShort"/>
                        <xs:element name="rest" type="xs:string" dfdl:lengthKind="endOfParent"/>
                    </xs:sequence></xs:complexType></xs:element>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[b"\x03abc\x00\x01wxyz", b"\x00\x00\x021234", b"\x05ab"],
            check_jit: false,
            check_validator: false,
            max_rand_len: 14,
        },
        // 25. UTF-16BE / UTF-16LE utf16Width="fixed" (including lone surrogate).
        SchemaSpec {
            name: "25_utf16_fixed_lone_surrogate",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="text" encoding="UTF-16BE" utf16Width="fixed"
                        encodingErrorPolicy="replace" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
                        textPadKind="none" textTrimKind="none" truncateSpecifiedLengthString="no"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        fillByte="%#r00;" floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="be" type="xs:string" dfdl:length="4" dfdl:encoding="UTF-16BE"/>
                    <xs:element name="le" type="xs:string" dfdl:length="4" dfdl:encoding="UTF-16LE"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[
                &[0xd8, 0x00, 0x00, 0x41, 0x42, 0x00, 0x01, 0xdc],
                &[0x00, 0x61, 0x00, 0x62, 0x63, 0x00, 0x64, 0x00],
                &[0x00, 0x61],
            ],
            check_jit: false,
            check_validator: false,
            max_rand_len: 10,
        },
        // 26. Calendar with calendarCenturyStart & calendarTimeZone + IVC/OVC.
        SchemaSpec {
            name: "26_calendar_and_ivc_ovc",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                        xmlns:fn="http://www.w3.org/2005/xpath-functions">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="text" encoding="US-ASCII" encodingErrorPolicy="replace"
                        byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="1" alignmentUnits="bytes" lengthKind="explicit" lengthUnits="bytes"
                        calendarPatternKind="explicit" calendarPattern="yy-MM-dd"
                        calendarCheckPolicy="strict" calendarTimeZone="America/New_York"
                        calendarObserveDST="yes" calendarFirstDayOfWeek="Sunday"
                        calendarDaysInFirstWeek="4" calendarCenturyStart="53" calendarLanguage="en"
                        textCalendarJustification="left" textCalendarPadCharacter="%SP;"
                        textPadKind="none" textTrimKind="none" fillByte="%#r20;"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="d" type="xs:date" dfdl:length="8"/>
                    <xs:element name="len_field" type="xs:unsignedByte" dfdl:representation="binary"
                                dfdl:length="1" dfdl:outputValueCalc="{ fn:string-length(xs:string(../d)) }"/>
                    <xs:element name="tag" type="xs:string" dfdl:inputValueCalc="{ 'OK' }"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[b"24-07-04\x0a", b"99-12-31\x0a", b"xx-99-99\x0a"],
            check_jit: false,
            check_validator: false,
            max_rand_len: 12,
        },
        // 27. Fixed-layout telemetry packet (JIT-eligible: BE header + fixed scalar array).
        SchemaSpec {
            name: "27_jit_telemetry_packet",
            xsd: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0" occursCountKind="fixed"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="magic" type="xs:unsignedShort"/>
                    <xs:element name="seq" type="xs:unsignedInt"/>
                    <xs:element name="samples" type="xs:unsignedShort" minOccurs="8" maxOccurs="8"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            curated: &[
                &[
                    0xca, 0xfe, 0, 0, 0, 1, 0, 1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0, 7, 0, 8,
                ],
                &[0xca, 0xfe, 0, 0],
                &[],
            ],
            check_jit: true,
            check_validator: true,
            max_rand_len: 26,
        },
    ]
}

#[test]
fn test_differential_backend_parity_26_schemas() {
    let _ = BIN_HDR;
    let specs = schema_specs();
    assert!(specs.len() >= 26, "expected >= 26 schemas");

    let limits = ResourceLimits {
        max_array_occurrences: 64,
        max_nesting_depth: 32,
        ..ResourceLimits::default()
    };
    let mut rng = DiffPrng(0xD1FF_BEEF_2026_1222);

    let mut schemas_tested = 0usize;
    let mut validator_eligible_schemas = 0usize;
    let mut jit_eligible_schemas = 0usize;
    let mut total_vectors = 0usize;
    let mut eligibility_errors: Vec<String> = Vec::new();

    for spec in &specs {
        let schema = SchemaCompiler::compat()
            .compile_str(spec.xsd)
            .unwrap_or_else(|e| panic!("schema '{}' failed to compile: {e}", spec.name));
        schemas_tested += 1;

        let validator_plan = if spec.check_validator {
            match ValidatorPlan::compile(&schema) {
                Ok(p) => Some(p),
                Err(e) => {
                    eligibility_errors.push(format!(
                        "schema '{}' marked check_validator=true failed ValidatorPlan::compile: {e:?}",
                        spec.name
                    ));
                    None
                }
            }
        } else {
            None
        };
        if validator_plan.is_some() {
            validator_eligible_schemas += 1;
        }

        let jit_codecs = if spec.check_jit {
            let layout = match JitRecordLayout::from_schema(&schema, None) {
                Ok(l) => l,
                Err(e) => {
                    eligibility_errors.push(format!(
                        "schema '{}' marked check_jit=true failed JitRecordLayout::from_schema: {e:?}",
                        spec.name
                    ));
                    continue;
                }
            };
            let dec_std =
                compile_record_with_options(layout.clone(), JitOptimizationLevel::Standard)
                    .unwrap_or_else(|e| {
                        panic!(
                            "schema '{}' JIT std decode compile failed: {e:?}",
                            spec.name
                        )
                    });
            let enc_std =
                compile_encoder_with_options(layout.clone(), JitOptimizationLevel::Standard)
                    .unwrap_or_else(|e| {
                        panic!(
                            "schema '{}' JIT std encode compile failed: {e:?}",
                            spec.name
                        )
                    });
            let dec_agg =
                compile_record_with_options(layout.clone(), JitOptimizationLevel::Aggressive)
                    .unwrap_or_else(|e| {
                        panic!(
                            "schema '{}' JIT agg decode compile failed: {e:?}",
                            spec.name
                        )
                    });
            let enc_agg =
                compile_encoder_with_options(layout.clone(), JitOptimizationLevel::Aggressive)
                    .unwrap_or_else(|e| {
                        panic!(
                            "schema '{}' JIT agg encode compile failed: {e:?}",
                            spec.name
                        )
                    });
            Some((layout, dec_std, enc_std, dec_agg, enc_agg))
        } else {
            None
        };
        if jit_codecs.is_some() {
            jit_eligible_schemas += 1;
        }

        // Build test vectors: curated + 32 deterministic PRNG/mutated payloads.
        let mut vectors: Vec<Vec<u8>> = spec.curated.iter().map(|b| b.to_vec()).collect();
        for i in 0..32 {
            if !spec.curated.is_empty() && i % 2 == 0 {
                let base = spec.curated[i % spec.curated.len()];
                vectors.push(rng.mutate(base));
            } else {
                let len = (rng.next_u64() as usize) % (spec.max_rand_len + 1);
                vectors.push(rng.fill_bytes(len));
            }
        }

        for (vidx, payload) in vectors.iter().enumerate() {
            total_vectors += 1;

            // 1. General ParserEngine.
            let mut r_gen = BitReader::new(
                SliceByteSource::new(payload),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let gen_res = ParserEngine::new(&schema, &mut r_gen)
                .with_limits(limits)
                .with_force_general_exec(true)
                .parse_document();
            let gen_bits = r_gen.position().0;

            // 2. DirectArenaParser / arena fast path.
            let mut r_fast = BitReader::new(
                SliceByteSource::new(payload),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut arena = InfosetArena::new();
            let fast_res = ParserEngine::new(&schema, &mut r_fast)
                .with_limits(limits)
                .with_force_general_exec(false)
                .parse_into_arena_checked(&mut arena);
            let fast_bits = r_fast.position().0;

            match (&gen_res, &fast_res) {
                (Ok(gen_doc), Ok(())) => {
                    assert_eq!(
                        gen_bits, fast_bits,
                        "[{} v{vidx}] consumed bits mismatch: gen={gen_bits}, fast={fast_bits}",
                        spec.name
                    );
                    let fast_doc = arena.to_document().expect("arena to_document");
                    assert!(
                        docs_bitwise_eq(gen_doc, &fast_doc),
                        "[{} v{vidx}] infoset mismatch between general and arena parser:\n  gen={gen_doc:?}\n  fast={fast_doc:?}",
                        spec.name
                    );

                    // 3. PortableValidator parity (processing-error & consumed bits).
                    if let Some(plan) = &validator_plan {
                        let mut validator = PortableValidator::new(plan.clone(), ValidatorConfig::default());
                        let outcome = validator.validate(payload);
                        assert!(
                            outcome.processing_error.is_none(),
                            "[{} v{vidx}] validator rejected valid parse: {:?}",
                            spec.name,
                            outcome.processing_error
                        );
                        assert_eq!(
                            outcome.consumed_bits, gen_bits,
                            "[{} v{vidx}] validator consumed_bits mismatch",
                            spec.name
                        );
                    }

                    // 4. Unparser parity (general vs unparse_arena).
                    let mut w_gen = BitWriter::new(
                        VecByteSink::new(),
                        BitOrder::MostSignificantBitFirst,
                        ByteOrder::BigEndian,
                    );
                    let u_gen = UnparserEngine::new(&schema, &mut w_gen)
                        .with_limits(limits)
                        .with_force_general_exec(true)
                        .unparse_document(gen_doc);
                    let mut w_fast = BitWriter::new(
                        VecByteSink::new(),
                        BitOrder::MostSignificantBitFirst,
                        ByteOrder::BigEndian,
                    );
                    let u_fast = UnparserEngine::new(&schema, &mut w_fast)
                        .with_limits(limits)
                        .with_force_general_exec(false)
                        .unparse_arena(&arena);
                    let gen_bytes = match (u_gen, u_fast) {
                        (Ok(()), Ok(())) => {
                            let gb = w_gen.into_sink().into_vec();
                            let fb = w_fast.into_sink().into_vec();
                            assert_eq!(
                                gb, fb,
                                "[{} v{vidx}] unparse bytes mismatch: gen={gb:?}, fast={fb:?}",
                                spec.name
                            );
                            Some(gb)
                        }
                        (Err(e1), Err(e2)) => {
                            assert_eq!(
                                e1.kind, e2.kind,
                                "[{} v{vidx}] unparse error kind mismatch",
                                spec.name
                            );
                            None
                        }
                        (r1, r2) => panic!(
                            "[{} v{vidx}] unparse ok/err mismatch: gen={r1:?}, fast={r2:?}",
                            spec.name
                        ),
                    };

                    // 5. JIT Standard & Aggressive parity.
                    if let Some((layout, dec_std, enc_std, dec_agg, enc_agg)) = &jit_codecs {
                        let mut host_std = vec![0u8; layout.record_size];
                        let mut host_agg = vec![0u8; layout.record_size];
                        let n_std = dec_std.decode(payload, &mut host_std).unwrap_or_else(|e| {
                            panic!("[{} v{vidx}] JIT Standard decode failed: {e}", spec.name)
                        });
                        let n_agg = dec_agg.decode(payload, &mut host_agg).unwrap_or_else(|e| {
                            panic!("[{} v{vidx}] JIT Aggressive decode failed: {e}", spec.name)
                        });
                        assert_eq!(
                            n_std * 8,
                            gen_bits,
                            "[{} v{vidx}] JIT Standard consumed bytes mismatch",
                            spec.name
                        );
                        assert_eq!(
                            n_agg * 8,
                            gen_bits,
                            "[{} v{vidx}] JIT Aggressive consumed bytes mismatch",
                            spec.name
                        );
                        if let Some(ref gb) = gen_bytes {
                            let mut out_std = vec![0u8; payload.len().max(gb.len()).max(layout.min_wire_bytes) + 16];
                            let mut out_agg = vec![0u8; out_std.len()];
                            let enc_n_std = enc_std
                                .encode(&host_std, &mut out_std)
                                .unwrap_or_else(|e| {
                                    panic!("[{} v{vidx}] JIT Standard encode failed: {e}", spec.name)
                                });
                            let enc_n_agg = enc_agg
                                .encode(&host_agg, &mut out_agg)
                                .unwrap_or_else(|e| {
                                    panic!("[{} v{vidx}] JIT Aggressive encode failed: {e}", spec.name)
                                });
                            assert_eq!(
                                &out_std[..enc_n_std],
                                gb.as_slice(),
                                "[{} v{vidx}] JIT Standard encode bytes mismatch",
                                spec.name
                            );
                            assert_eq!(
                                &out_agg[..enc_n_agg],
                                gb.as_slice(),
                                "[{} v{vidx}] JIT Aggressive encode bytes mismatch",
                                spec.name
                            );
                        }
                    }
                }
                (Err(e1), Err(e2)) => {
                    assert_eq!(
                        e1.kind, e2.kind,
                        "[{} v{vidx}] parse error kind mismatch: gen={e1:?}, fast={e2:?}",
                        spec.name
                    );
                    if let Some(plan) = &validator_plan {
                        let mut validator = PortableValidator::new(plan.clone(), ValidatorConfig::default());
                        let outcome = validator.validate(payload);
                        assert!(
                            outcome.processing_error.is_some(),
                            "[{} v{vidx}] validator accepted failed parse ({e1:?})",
                            spec.name
                        );
                    }
                    if let Some((layout, dec_std, _, dec_agg, _)) = &jit_codecs {
                        // `JitDecoder` returns consumed wire bytes and permits trailing bytes,
                        // whereas `ParserEngine::parse_document` rejects leftover data.
                        let is_leftover = e1.message.as_str().contains("Left over data");
                        let mut host = vec![0u8; layout.record_size];
                        match dec_std.decode(payload, &mut host) {
                            Ok(n) => assert!(
                                is_leftover && n < payload.len(),
                                "[{} v{vidx}] JIT Standard accepted failed non-leftover parse ({e1:?}), n={n}, len={}",
                                spec.name,
                                payload.len()
                            ),
                            Err(_) => assert!(
                                !is_leftover,
                                "[{} v{vidx}] JIT Standard rejected leftover-only parse ({e1:?})",
                                spec.name
                            ),
                        }
                        match dec_agg.decode(payload, &mut host) {
                            Ok(n) => assert!(
                                is_leftover && n < payload.len(),
                                "[{} v{vidx}] JIT Aggressive accepted failed non-leftover parse ({e1:?}), n={n}, len={}",
                                spec.name,
                                payload.len()
                            ),
                            Err(_) => assert!(
                                !is_leftover,
                                "[{} v{vidx}] JIT Aggressive rejected leftover-only parse ({e1:?})",
                                spec.name
                            ),
                        }
                    }
                }
                (r1, r2) => panic!(
                    "[{} v{vidx}] parse ok/err mismatch on payload {payload:?}: gen={r1:?}, fast={r2:?}",
                    spec.name
                ),
            }
        }
    }

    eprintln!(
        "DIFFERENTIAL_PARITY_SUMMARY: schemas={schemas_tested} validator_eligible={validator_eligible_schemas} jit_eligible={jit_eligible_schemas} total_vectors={total_vectors}"
    );
    assert!(
        eligibility_errors.is_empty(),
        "Backend eligibility mismatches:\n{}",
        eligibility_errors.join("\n")
    );
    assert!(schemas_tested >= 26, "schemas_tested={schemas_tested}");
    assert!(
        validator_eligible_schemas >= 10,
        "validator_eligible_schemas={validator_eligible_schemas}"
    );
    assert!(
        jit_eligible_schemas >= 8,
        "jit_eligible_schemas={jit_eligible_schemas}"
    );
    assert!(total_vectors >= 800, "total_vectors={total_vectors}");
}

/// Targeted regression parity suite for all `AUD-02` fast-path and `PortableValidator` fixes.
#[test]
fn test_aud02_regression_parity() {
    use dfdl_parser::ValidationMode;

    // Helper: parse with general vs fast path and return `(doc_result, validation_errors_len)`.
    let parse_pair = |schema: &dfdl_sir::semantic::SemanticSchema, payload: &[u8]| {
        let mut r_gen = BitReader::new(
            SliceByteSource::new(payload),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut p_gen = ParserEngine::new(schema, &mut r_gen).with_force_general_exec(true);
        p_gen.set_validation_mode(ValidationMode::Limited);
        let (res_gen, errs_gen) = match p_gen.parse_document_with_diagnostics() {
            Ok((doc, errs)) => (Ok(doc), errs.len()),
            Err(e) => (Err(e), 0),
        };

        let mut r_fast = BitReader::new(
            SliceByteSource::new(payload),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut p_fast = ParserEngine::new(schema, &mut r_fast);
        p_fast.set_validation_mode(ValidationMode::Limited);
        let (res_fast, errs_fast) = match p_fast.parse_document_with_diagnostics() {
            Ok((doc, errs)) => (Ok(doc), errs.len()),
            Err(e) => (Err(e), 0),
        };

        (res_gen, errs_gen, res_fast, errs_fast)
    };

    // 1. FixedBinarySequencePlan must enforce `@fixed` validation identically to general engine.
    let fixed_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                floating="no" leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="magic" type="xs:unsignedInt" fixed="42"/>
            <xs:element name="val" type="xs:unsignedInt"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let fixed_sch = SchemaCompiler::compat().compile_str(fixed_xsd).unwrap();
    let bad_magic = [0, 0, 0, 1, 0, 0, 0, 9];
    let (rg, eg, rf, ef) = parse_pair(&fixed_sch, &bad_magic);
    assert!(rg.is_ok() && rf.is_ok());
    assert_eq!(eg, 1, "general engine must flag @fixed violation");
    assert_eq!(ef, 1, "FixedBinarySequencePlan must flag @fixed violation");

    // 2. Arena eligibility must fail-closed on namespaced `../<local>` / `fn:count(../<local>)`.
    let ns_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:fn="http://www.w3.org/2005/xpath-functions"
        targetNamespace="urn:aud02" elementFormDefault="qualified">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                floating="no" leadingSkip="0" trailingSkip="0" occursCountKind="expression"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="n" type="xs:unsignedByte" dfdl:outputValueCalc="{ fn:count(../item) }"/>
            <xs:element name="item" type="xs:unsignedByte" maxOccurs="unbounded" dfdl:occursCount="{ ../n }"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let ns_sch = SchemaCompiler::compat().compile_str(ns_xsd).unwrap();
    assert!(!ns_sch.capabilities().supports_direct_arena_parse());
    assert!(!ns_sch.capabilities().supports_direct_arena_unparse());

    // 3 & 4. DirectArenaUnparser must fail-closed on `TextPadKind::None`, `TextTrimKind::Head`,
    //    and `TextJustification::None`.
    let make_ascii_xsd = |extra: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="text" encoding="US-ASCII" encodingErrorPolicy="error"
                        byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
                        fillByte="%#r20;" textStringPadCharacter="%SP;" textPadKind="padChar"
                        textTrimKind="none" textStringJustification="left" truncateSpecifiedLengthString="no"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r" type="xs:string" dfdl:length="8" {extra}/>
            </xs:schema>"#
        )
    };
    let s_pad_none = SchemaCompiler::compat()
        .compile_str(&make_ascii_xsd(r#"dfdl:textPadKind="none""#))
        .unwrap();
    // With a defined `fillByte="%#r20;"`, `DirectArenaUnparser` fills trailing unused bytes
    // identically to the general unparser (DFDL §13.2.1).
    assert!(s_pad_none.capabilities().supports_direct_arena_unparse());
    let mut a_pn = InfosetArena::new();
    a_pn.push_simple_value(
        dfdl_core::types::QName::local("r"),
        &dfdl_core::infoset::DfdlValue::String(String::from("hi")),
        false,
        None,
    )
    .unwrap();
    let mut s_pn = VecByteSink::new();
    let mut w_pn = BitWriter::new(
        &mut s_pn,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&s_pad_none, &mut w_pn)
        .unparse_arena(&a_pn)
        .unwrap();
    let doc_pn = a_pn.to_document().unwrap();
    let mut s_pn_gen = VecByteSink::new();
    let mut w_pn_gen = BitWriter::new(
        &mut s_pn_gen,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&s_pad_none, &mut w_pn_gen)
        .unparse_document(&doc_pn)
        .unwrap();
    assert_eq!(s_pn.as_slice(), b"hi      ");
    assert_eq!(s_pn.as_slice(), s_pn_gen.as_slice());

    // Default `xmlns="http://www.w3.org/2001/XMLSchema"` under `NoNamespace` must still allow
    // direct arena parse/unparse for unqualified `../count` sibling paths (FakeTDL pattern).
    let def_xmlns_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                alignment="1" alignmentUnits="bytes" lengthKind="implicit" lengthUnits="bytes"
                sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                floating="no" leadingSkip="0" trailingSkip="0" binaryNumberRep="binary"
                binaryNumberCheckPolicy="lax" fillByte="%#r00;"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r">
            <xs:complexType><xs:sequence>
                <xs:element name="cnt" type="xs:unsignedByte"/>
                <xs:element name="v" type="xs:unsignedByte" minOccurs="0" maxOccurs="4"
                    dfdl:occursCountKind="expression" dfdl:occursCount="{ ../cnt }"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let def_xmlns_sch = SchemaCompiler::compat().compile_str(def_xmlns_xsd).unwrap();
    assert!(def_xmlns_sch.capabilities().supports_direct_arena_parse());
    assert!(def_xmlns_sch.capabilities().supports_direct_arena_unparse());

    // Fixed ASCII with `encodingErrorPolicy="replace"` must match general parse/unparse on
    // non-ASCII input (U+FFFD on parse, `b'?'` + trailing `fillByte` on unparse).
    let replace_ascii_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" encodingErrorPolicy="replace"
                byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                alignment="8" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
                fillByte="%#r20;" textStringPadCharacter="%SP;" textPadKind="none"
                textTrimKind="none" textStringJustification="left" truncateSpecifiedLengthString="no"
                sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                floating="no" leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:string" dfdl:length="4"/>
    </xs:schema>"#;
    let rep_sch = SchemaCompiler::compat()
        .compile_str(replace_ascii_xsd)
        .unwrap();
    assert!(rep_sch.capabilities().supports_direct_arena_parse());
    assert!(rep_sch.capabilities().supports_direct_arena_unparse());
    // Parse parity: raw 0xFF byte decodes identically via `DirectArenaParser` and `ParserEngine`.
    let mut r_gen = BitReader::new(
        SliceByteSource::new(b"a\xff  "),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc_gen = ParserEngine::new(&rep_sch, &mut r_gen)
        .parse_document()
        .unwrap();
    let mut r_ar = BitReader::new(
        SliceByteSource::new(b"a\xff  "),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut a_rep = InfosetArena::new();
    dfdl_parser::parse_into_arena(&rep_sch, &mut r_ar, &mut a_rep).unwrap();
    assert_eq!(a_rep.to_document().unwrap(), doc_gen);
    // Unparse parity: `"aé"` into 4-byte field with `fillByte="%#r20;"` -> `b"a?  "`.
    let mut a_unp = InfosetArena::new();
    a_unp
        .push_simple_value(
            dfdl_core::types::QName::local("r"),
            &dfdl_core::infoset::DfdlValue::String(String::from("aé")),
            false,
            None,
        )
        .unwrap();
    let mut s_ar = VecByteSink::new();
    let mut w_ar = BitWriter::new(
        &mut s_ar,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&rep_sch, &mut w_ar)
        .unparse_arena(&a_unp)
        .unwrap();
    let doc_unp = a_unp.to_document().unwrap();
    let mut s_gn = VecByteSink::new();
    let mut w_gn = BitWriter::new(
        &mut s_gn,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&rep_sch, &mut w_gn)
        .unparse_document(&doc_unp)
        .unwrap();
    assert_eq!(s_ar.as_slice(), b"a?  ");
    assert_eq!(s_ar.as_slice(), s_gn.as_slice());
    let s_trim_head = SchemaCompiler::compat()
        .compile_str(&make_ascii_xsd(
            r#"dfdl:textPadKind="padChar" dfdl:textTrimKind="padChar" dfdl:textStringJustification="right""#,
        ))
        .unwrap();
    let mut a_rh = InfosetArena::new();
    a_rh.push_simple_value(
        dfdl_core::types::QName::local("r"),
        &dfdl_core::infoset::DfdlValue::String(String::from("hi")),
        false,
        None,
    )
    .unwrap();
    let mut s_rh = VecByteSink::new();
    let mut w_rh = BitWriter::new(
        &mut s_rh,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&s_trim_head, &mut w_rh)
        .unparse_arena(&a_rh)
        .unwrap();
    assert_eq!(s_rh.as_slice(), b"      hi");

    // 5. >256 B FixedAsciiString must reject non-ASCII UTF-8 bytes of exact byte length 260.
    let long_ascii_sch = SchemaCompiler::compat()
        .compile_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="text" encoding="US-ASCII" encodingErrorPolicy="error"
                        byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
                        fillByte="%#r20;" textStringPadCharacter="%SP;" textPadKind="padChar"
                        textTrimKind="none" textStringJustification="left" truncateSpecifiedLengthString="no"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="s" type="xs:string" dfdl:length="260"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        )
        .unwrap();
    let mut non_ascii = "a".repeat(258);
    non_ascii.push('é'); // 2 UTF-8 bytes -> total byte len == 260, non-ASCII
    assert_eq!(non_ascii.len(), 260);
    let mut arena = InfosetArena::new();
    arena
        .start_element(dfdl_core::types::QName::local("r"), false, None)
        .unwrap();
    arena
        .push_simple_value(
            dfdl_core::types::QName::local("s"),
            &dfdl_core::infoset::DfdlValue::String(non_ascii),
            false,
            None,
        )
        .unwrap();
    arena
        .end_element(&dfdl_core::types::QName::local("r"))
        .unwrap();
    let mut sink = VecByteSink::new();
    let mut writer = BitWriter::new(
        &mut sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unp = UnparserEngine::new(&long_ascii_sch, &mut writer);
    let err_na = unp.unparse_arena(&arena).unwrap_err();
    assert_eq!(err_na.kind, dfdl_core::error::DFDLErrorKind::Unparse);

    // 6. DirectArenaUnparser must emit 8-bit MTA before static ASCII initiator on binary element.
    let mta_sch = SchemaCompiler::compat()
        .compile_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="1" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bits"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="nib" type="xs:unsignedByte" dfdl:length="4"/>
                    <xs:element name="tag" type="xs:unsignedByte" dfdl:length="8" dfdl:initiator="X"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        )
        .unwrap();
    let mut arena_mta = InfosetArena::new();
    arena_mta
        .start_element(dfdl_core::types::QName::local("r"), false, None)
        .unwrap();
    arena_mta
        .push_simple_value(
            dfdl_core::types::QName::local("nib"),
            &dfdl_core::infoset::DfdlValue::UnsignedByte(0x0A),
            false,
            None,
        )
        .unwrap();
    arena_mta
        .push_simple_value(
            dfdl_core::types::QName::local("tag"),
            &dfdl_core::infoset::DfdlValue::UnsignedByte(0x55),
            false,
            None,
        )
        .unwrap();
    arena_mta
        .end_element(&dfdl_core::types::QName::local("r"))
        .unwrap();
    let mut sink_mta = VecByteSink::new();
    let mut writer_mta = BitWriter::new(
        &mut sink_mta,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&mta_sch, &mut writer_mta)
        .unparse_arena(&arena_mta)
        .unwrap();
    assert_eq!(sink_mta.as_slice(), &[0xA0, b'X', 0x55]);

    // 7. PortableValidator fail-closed checks:
    //    (a) fixed simple array with leadingSkip > 0
    let arr_skip_sch = SchemaCompiler::compat()
        .compile_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0" occursCountKind="fixed"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="a" type="xs:unsignedByte" minOccurs="3" maxOccurs="3" dfdl:leadingSkip="1"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        )
        .unwrap();
    assert!(ValidatorPlan::compile(&arr_skip_sch).is_err());

    //    (b) explicit-length complex element
    let cpx_len_sch = SchemaCompiler::compat()
        .compile_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r" dfdl:lengthKind="explicit" dfdl:length="4"><xs:complexType><xs:sequence>
                    <xs:element name="a" type="xs:unsignedByte"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        )
        .unwrap();
    assert!(ValidatorPlan::compile(&cpx_len_sch).is_err());

    //    (c) BinaryStandardInt with explicit_bits > default_bits (rejected by compiler or ValidatorPlan)
    let wide_int_res = SchemaCompiler::compat().compile_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bits"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="a" type="xs:unsignedByte" dfdl:length="16"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
    );
    assert!(
        wide_int_res.is_err() || ValidatorPlan::compile(&wide_int_res.unwrap()).is_err(),
        "explicit_bits > default_bits must be rejected by compiler or ValidatorPlan"
    );

    //    (d) off-byte-boundary bitOrder switch (§11.4 SDE)
    let bo_switch_sch = SchemaCompiler::compat()
        .compile_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="1" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bits"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="a" type="xs:unsignedByte" dfdl:length="4"/>
                    <xs:element name="b" type="xs:unsignedByte" dfdl:length="4" dfdl:byteOrder="littleEndian" dfdl:bitOrder="leastSignificantBitFirst"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        )
        .unwrap();
    assert!(ValidatorPlan::compile(&bo_switch_sch).is_err());

    //    (e) Float `@fixed` exact IEEE equality (no `f64::EPSILON` slack) and `NaN` enum parity
    let float_sch = SchemaCompiler::compat()
        .compile_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="f" type="xs:double" fixed="1.0"/>
                    <xs:element name="e"><xs:simpleType><xs:restriction base="xs:double">
                        <xs:enumeration value="NaN"/>
                    </xs:restriction></xs:simpleType></xs:element>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        )
        .unwrap();
    if let Ok(plan) = ValidatorPlan::compile(&float_sch) {
        let mut payload = Vec::new();
        payload.extend_from_slice(&(1.0f64 + f64::EPSILON).to_be_bytes());
        payload.extend_from_slice(&f64::NAN.to_be_bytes());
        let mut validator = PortableValidator::new(plan, ValidatorConfig::default());
        let outcome = validator.validate(&payload);
        assert!(
            !outcome.is_valid && outcome.issues_count == 1,
            "expected exactly 1 issue (fixed mismatch for 1.0+EPSILON, NaN enum accepted), got {outcome:?}"
        );
    }
}

/// Gate 1A (`AUD-C01`, `AUD-H02`, `AUD-M07`): verifies `PortableValidator` cursor-sync on
/// trailing skip/alignment bytes, inside `TaggedChoice` branches, and fail-closed rejection of
/// `dfdlx:repType` choice dispatch and coerced `choiceDispatchKey` expressions.
#[test]
fn test_gate1_validator_cursor_sync_and_eligibility() {
    use dfdl_validator::{PortableValidator, ValidatorConfig, ValidatorPlan};

    // 1. Trailing `leadingSkip="1"` on empty complex element after scalar (`AUD-C01`).
    let trailing_skip_sch = SchemaCompiler::compat()
        .compile_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="a" type="xs:unsignedByte"/>
                    <xs:element name="pad" dfdl:leadingSkip="1"><xs:complexType><xs:sequence/></xs:complexType></xs:element>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        )
        .unwrap();
    let plan = ValidatorPlan::compile(&trailing_skip_sch)
        .expect("trailing empty complex skip should compile cleanly");
    let mut v = PortableValidator::new(plan, ValidatorConfig::default());
    let short_out = v.validate(&[0x01]);
    let ok_out = v.validate(&[0x01, 0x00]);
    let mut short_r = BitReader::new(
        SliceByteSource::new(&[0x01]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut ok_r = BitReader::new(
        SliceByteSource::new(&[0x01, 0x00]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert!(ParserEngine::new(&trailing_skip_sch, &mut short_r)
        .parse_document()
        .is_err());
    assert!(ParserEngine::new(&trailing_skip_sch, &mut ok_r)
        .parse_document()
        .is_ok());
    assert!(
        !short_out.is_valid,
        "validator must reject 1-byte input missing trailing skip"
    );
    assert!(
        ok_out.is_valid,
        "validator must accept 2-byte input satisfying trailing skip"
    );

    // 2. Trailing `leadingSkip="1"` inside a `TaggedChoice` branch (`AUD-C01`).
    let choice_skip_sch = SchemaCompiler::compat()
        .compile_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="tag" type="xs:unsignedByte"/>
                    <xs:choice dfdl:choiceDispatchKey="{ xs:string(./tag) }">
                        <xs:element name="b1" dfdl:choiceBranchKey="1"><xs:complexType><xs:sequence>
                            <xs:element name="v" type="xs:unsignedByte"/>
                            <xs:element name="pad" dfdl:leadingSkip="1"><xs:complexType><xs:sequence/></xs:complexType></xs:element>
                        </xs:sequence></xs:complexType></xs:element>
                        <xs:element name="b2" type="xs:unsignedByte" dfdl:choiceBranchKey="2"/>
                    </xs:choice>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        )
        .unwrap();
    let plan2 = ValidatorPlan::compile(&choice_skip_sch)
        .expect("choice branch with trailing skip should compile cleanly");
    let mut v2 = PortableValidator::new(plan2, ValidatorConfig::default());
    assert!(
        !v2.validate(&[1, 0x42]).is_valid,
        "validator must reject branch missing trailing skip byte"
    );
    assert!(
        v2.validate(&[1, 0x42, 0x00]).is_valid,
        "validator must accept branch with trailing skip byte"
    );
    assert!(
        v2.validate(&[2, 0x42]).is_valid,
        "validator must accept sibling branch without skip byte"
    );

    // 3. `dfdlx:repType` enum choice dispatch must fail closed in `ValidatorPlan::compile` (`AUD-H02`).
    let reptype_dispatch_sch = SchemaCompiler::compat()
        .compile_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                          xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                          xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:simpleType name="u8Rep">
                    <xs:restriction base="xs:unsignedByte"/>
                </xs:simpleType>
                <xs:simpleType name="kindEnum" dfdlx:repType="u8Rep">
                    <xs:restriction base="xs:string">
                        <xs:enumeration value="ALPHA" dfdlx:repValues="1"/>
                        <xs:enumeration value="BETA" dfdlx:repValues="2"/>
                    </xs:restriction>
                </xs:simpleType>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="k" type="kindEnum"/>
                    <xs:choice dfdl:choiceDispatchKey="{ ./k }">
                        <xs:element name="a" type="xs:unsignedByte" dfdl:choiceBranchKey="ALPHA"/>
                        <xs:element name="b" type="xs:unsignedByte" dfdl:choiceBranchKey="BETA"/>
                    </xs:choice>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        )
        .unwrap();
    let mut rt_reader = BitReader::new(
        SliceByteSource::new(&[1, 99]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert!(
        ParserEngine::new(&reptype_dispatch_sch, &mut rt_reader)
            .parse_document()
            .is_ok(),
        "general ParserEngine must parse repType enum choice dispatch"
    );
    assert!(
        ValidatorPlan::compile(&reptype_dispatch_sch).is_err(),
        "ValidatorPlan must fail closed for repType enum choice dispatch"
    );

    // 4. `disallow_expression_result_coercion` on `choiceDispatchKey` must reject validator lowering (`AUD-M07`).
    let coerced_dispatch_sch = SchemaCompiler::compat()
        .compile_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="tag" type="xs:unsignedByte"/>
                    <xs:choice dfdl:choiceDispatchKey="{ ./tag }">
                        <xs:element name="a" type="xs:unsignedByte" dfdl:choiceBranchKey="1"/>
                        <xs:element name="b" type="xs:unsignedByte" dfdl:choiceBranchKey="2"/>
                    </xs:choice>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        )
        .unwrap();
    // With default compat coercion enabled, the validator compiles normally;
    // with `disallow_expression_result_coercion = true` on `SemanticSchema` (or via compiler flag),
    // wait: verify using compiler flag `with_allow_expression_result_coercion(false)`!
    let strict_coercion_res = SchemaCompiler::compat()
        .with_allow_expression_result_coercion(false)
        .compile_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                        alignment="8" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                        encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                        binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                        sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
                        floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="r"><xs:complexType><xs:sequence>
                    <xs:element name="tag" type="xs:unsignedByte"/>
                    <xs:choice dfdl:choiceDispatchKey="{ ./tag }">
                        <xs:element name="a" type="xs:unsignedByte" dfdl:choiceBranchKey="1"/>
                        <xs:element name="b" type="xs:unsignedByte" dfdl:choiceBranchKey="2"/>
                    </xs:choice>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        );
    assert!(
        strict_coercion_res.is_err()
            || ValidatorPlan::compile(&strict_coercion_res.unwrap()).is_err(),
        "coerced choiceDispatchKey must be rejected when allow_expression_result_coercion is false"
    );
    let _ = coerced_dispatch_sch;
}
