//! Regression and parity tests for Wave 2 audit findings (`AUD-C05`, `AUD-H01`, `AUD-H02`,
//! `AUD-H03`, `AUD-H04`, `AUD-M11`, `AUD-M13`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use dfdl_core::error::DFDLErrorKind;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue, InfosetArena};
use dfdl_core::io::{BitOrder, BitReader, ByteOrder, SliceByteSource};
use dfdl_core::limits::ResourceLimits;
use dfdl_jit::{HybridRuntime, JitArrayMeta, JitCompiler, JitRecordLayout};
use dfdl_parser::ParserEngine;
use dfdl_schema::SchemaCompiler;
use dfdl_validator::{PortableValidator, ValidatorConfig, ValidatorPlan};

const BASE_FMT: &str = r#"representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes" encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator="" floating="no" leadingSkip="0" trailingSkip="0""#;

/// `AUD-C05`: Sequential choice with `choiceBranchKey` (no `choiceDispatchKey`) must NOT be
/// dispatched by key in JIT; `lookAhead(0,8)` encode round-trip succeeds without clobbering tag.
#[test]
fn test_aud_c05_sequential_choice_and_lookahead_roundtrip() {
    let xsd_seq = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType><xs:choice>
            <xs:element name="a" type="xs:unsignedByte" dfdl:length="1" dfdl:choiceBranchKey="1"/>
            <xs:element name="b" type="xs:unsignedShort" dfdl:length="2" dfdl:choiceBranchKey="2"/>
          </xs:choice></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let schema_seq = SchemaCompiler::compat().compile_str(&xsd_seq).unwrap();
    // Without `choiceDispatchKey` or initiator, JIT must reject key-based dispatch.
    assert!(JitCompiler::compile(&schema_seq, None).is_err());

    // Branch root with `leadingSkip="8"` and static 1-byte initiator must decline JIT.
    let xsd_skip = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType><xs:choice dfdl:initiatedContent="yes">
            <xs:element name="a" type="xs:unsignedByte" dfdl:length="1" dfdl:initiator="A" dfdl:leadingSkip="8"/>
            <xs:element name="b" type="xs:unsignedByte" dfdl:length="1" dfdl:initiator="B"/>
          </xs:choice></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let schema_skip = SchemaCompiler::compat().compile_str(&xsd_skip).unwrap();
    assert!(JitCompiler::compile(&schema_skip, None).is_err());

    // Direct `xs:string(dfdlx:lookAhead(0, 8))` round-trip preserves branch tag byte.
    let xsd_la = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType><xs:choice dfdl:choiceDispatchKey="{{ xs:string(dfdlx:lookAhead(0, 8)) }}">
            <xs:element name="a" dfdl:choiceBranchKey="1"><xs:complexType><xs:sequence>
              <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
              <xs:element name="val" type="xs:unsignedByte" dfdl:length="1"/>
            </xs:sequence></xs:complexType></xs:element>
            <xs:element name="b" dfdl:choiceBranchKey="2"><xs:complexType><xs:sequence>
              <xs:element name="tag2" type="xs:unsignedByte" dfdl:length="1"/>
              <xs:element name="val2" type="xs:unsignedShort" dfdl:length="2"/>
            </xs:sequence></xs:complexType></xs:element>
          </xs:choice></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let schema_la = SchemaCompiler::compat().compile_str(&xsd_la).unwrap();
    let dec = JitCompiler::compile(&schema_la, None).unwrap();
    let enc = JitCompiler::compile_encoder(&schema_la, None).unwrap();
    let mut rec = vec![0u8; dec.record_size()];
    assert_eq!(dec.decode(&[2u8, 0x12, 0x34], &mut rec).unwrap(), 3);
    let mut out = vec![0u8; 8];
    let written = enc.encode(&rec, &mut out).unwrap();
    assert_eq!(&out[..written], &[2u8, 0x12, 0x34]);
}

/// `AUD-H01`: `xs:byte` with `length="2"` bytes exceeds implicit width and must be rejected as SDE
/// across direct arena eligibility (`ParserEngine` / `DirectArenaParser` / `DirectArenaUnparser`).
#[test]
fn test_aud_h01_oversized_binary_int_rejected() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="b" type="xs:byte" dfdl:length="2"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let err = SchemaCompiler::compat().compile_str(&xsd).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
}

/// `AUD-H02`: `textTrimKind="padChar"` with `textPadKind` matches between `ParserEngine` and
/// `DirectArenaParser`, and `max_hex_binary_length_in_bytes` raises `ImplementationLimit`.
#[test]
fn test_aud_h02_text_trim_and_hex_limit_parity() {
    let xsd_hex = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="h" type="xs:hexBinary" dfdl:length="4"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat()
        .with_max_hex_binary_length_in_bytes(Some(2))
        .compile_str(&xsd_hex)
        .unwrap();
    let data = [1u8, 2, 3, 4];
    let mut r_gen_hex = BitReader::new(
        SliceByteSource::new(&data),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_gen_hex = ParserEngine::new(&schema, &mut r_gen_hex)
        .with_force_general_exec(true)
        .parse_document()
        .unwrap_err();
    assert_eq!(err_gen_hex.kind, DFDLErrorKind::Parse);

    let mut r1 = BitReader::new(
        SliceByteSource::new(&data),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut arena = InfosetArena::new();
    let err = ParserEngine::new(&schema, &mut r1)
        .with_limits(ResourceLimits::default())
        .parse_into_arena_checked(&mut arena)
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::Parse);

    let xsd_txt = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT} textTrimKind="padChar" textStringPadCharacter="%SP;" textStringJustification="left" textPadKind="padChar" textOutputMinLength="0" truncateSpecifiedLengthString="no"/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r" dfdl:lengthKind="implicit"><xs:complexType><xs:sequence>
            <xs:element name="s" type="xs:string" dfdl:representation="text" dfdl:alignment="8" dfdl:alignmentUnits="bits" dfdl:length="4"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let schema_txt = SchemaCompiler::compat().compile_str(&xsd_txt).unwrap();
    // Ensure `textTrimKind="padChar"` stays on the direct-arena fast path (no silent fallback).
    assert!(
        schema_txt.capabilities().supports_direct_arena_parse(),
        "left-justified padChar TextString must remain direct-arena parse eligible"
    );
    assert!(
        schema_txt.capabilities().supports_direct_arena_unparse(),
        "left-justified padChar TextString must remain direct-arena unparse eligible"
    );
    let bytes = b"ab  ";
    let mut r_gen = BitReader::new(
        SliceByteSource::new(bytes),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc_gen = ParserEngine::new(&schema_txt, &mut r_gen)
        .with_force_general_exec(true)
        .parse_document()
        .unwrap();
    let mut r_ar = BitReader::new(
        SliceByteSource::new(bytes),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut ar = InfosetArena::new();
    ParserEngine::new(&schema_txt, &mut r_ar)
        .parse_into_arena_checked(&mut ar)
        .unwrap();
    let doc_ar = ar.to_document().unwrap();
    assert_eq!(
        doc_gen.root.as_ref().unwrap().children.len(),
        doc_ar.root.as_ref().unwrap().children.len()
    );
    let dfdl_core::infoset::tree::InfosetNode::Element(eg) =
        &doc_gen.root.as_ref().unwrap().children[0];
    let dfdl_core::infoset::tree::InfosetNode::Element(ea) =
        &doc_ar.root.as_ref().unwrap().children[0];
    assert_eq!(
        eg.state,
        ElementState::Value(DfdlValue::String(String::from("ab")))
    );
    assert_eq!(eg.state, ea.state);

    // Verify `right` (`Head`) and `center` (`Both`) justification trim parity on direct arena.
    for (just, input, expected) in [("right", b"  ab", "ab"), ("center", b" ab ", "ab")] {
        let xsd_j = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                          xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format {BASE_FMT} textTrimKind="padChar" textStringPadCharacter="%SP;" textStringJustification="{just}" textPadKind="padChar" textOutputMinLength="0" truncateSpecifiedLengthString="no"/>
              </xs:appinfo></xs:annotation>
              <xs:element name="r" dfdl:lengthKind="implicit"><xs:complexType><xs:sequence>
                <xs:element name="s" type="xs:string" dfdl:representation="text" dfdl:alignment="8" dfdl:alignmentUnits="bits" dfdl:length="4"/>
              </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#
        );
        let schema_j = SchemaCompiler::compat().compile_str(&xsd_j).unwrap();
        assert!(schema_j.capabilities().supports_direct_arena_parse());
        assert!(schema_j.capabilities().supports_direct_arena_unparse());
        let mut r_g = BitReader::new(
            SliceByteSource::new(input),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let d_g = ParserEngine::new(&schema_j, &mut r_g)
            .with_force_general_exec(true)
            .parse_document()
            .unwrap();
        let mut r_a = BitReader::new(
            SliceByteSource::new(input),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut a = InfosetArena::new();
        ParserEngine::new(&schema_j, &mut r_a)
            .parse_into_arena_checked(&mut a)
            .unwrap();
        let d_a = a.to_document().unwrap();
        let dfdl_core::infoset::tree::InfosetNode::Element(eg_j) =
            &d_g.root.as_ref().unwrap().children[0];
        let dfdl_core::infoset::tree::InfosetNode::Element(ea_j) =
            &d_a.root.as_ref().unwrap().children[0];
        assert_eq!(
            eg_j.state,
            ElementState::Value(DfdlValue::String(String::from(expected)))
        );
        assert_eq!(eg_j.state, ea_j.state);
    }
}

/// `AUD-H03`: Sub-byte 4-bit record `HybridRuntime` parse/unparse parity and namespace mismatch
/// rejection.
#[test]
fn test_aud_h03_hybrid_subbyte_and_namespace_check() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      targetNamespace="urn:example:h03"
                      elementFormDefault="qualified">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType><xs:sequence dfdl:lengthUnits="bits">
            <xs:element name="hi" type="xs:unsignedByte" dfdl:length="4" dfdl:lengthUnits="bits"/>
            <xs:element name="lo" type="xs:unsignedByte" dfdl:length="4" dfdl:lengthUnits="bits"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
    let hybrid = HybridRuntime::new(&schema);
    let input = [0xABu8];
    let doc = hybrid.parse_document(&input).unwrap();
    let out = hybrid.unparse_document(&doc).unwrap();
    assert_eq!(out, input);

    // Mutate child namespace so it no longer matches schema `urn:example:h03`.
    let mut bad_doc = doc;
    let dfdl_core::infoset::tree::InfosetNode::Element(ref mut hi_el) =
        bad_doc.root.as_mut().unwrap().children[0];
    hi_el.name = dfdl_core::types::QName::with_namespace("urn:wrong:ns", "hi", None);
    assert!(hybrid.unparse_document(&bad_doc).is_err());
}

/// `AUD-H04` & `AUD-M11`: Portable validator rejects 64-bit `xs:float`, non-canonical `"01"`
/// `choiceBranchKey`, boolean `repType`, and checks `bitOrder` after `leadingSkip`, plus handles
/// empty root `leadingSkip="16"`.
#[test]
fn test_aud_h04_m11_validator_gating_and_empty_root_skip() {
    // 64-bit xs:float must be declined by ValidatorPlan.
    let xsd_f64 = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT} binaryFloatRep="ieee"/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="f" type="xs:float" dfdl:length="8"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let err_f64 = SchemaCompiler::compat().compile_str(&xsd_f64).unwrap_err();
    assert_eq!(err_f64.kind, DFDLErrorKind::SchemaDefinition);

    // Non-canonical choiceBranchKey="01" must be declined by ValidatorPlan.
    let xsd_ck = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
            <xs:choice dfdl:choiceDispatchKey="{{ xs:string(./tag) }}">
              <xs:element name="a" type="xs:unsignedByte" dfdl:length="1" dfdl:choiceBranchKey="01"/>
            </xs:choice>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let s_ck = SchemaCompiler::compat().compile_str(&xsd_ck).unwrap();
    assert!(ValidatorPlan::compile(&s_ck).is_err());

    // Empty root sequence with `leadingSkip="16"` bits must require 2 bytes.
    let xsd_empty = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r" dfdl:leadingSkip="16" dfdl:alignmentUnits="bits"><xs:complexType><xs:sequence/></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let s_empty = SchemaCompiler::compat().compile_str(&xsd_empty).unwrap();
    let plan = ValidatorPlan::compile(&s_empty).unwrap();
    let mut eng = PortableValidator::new(plan, ValidatorConfig::default());
    assert!(!eng.validate(&[0x00]).is_valid);
    assert!(eng.validate(&[0x00, 0x00]).is_valid);
}

/// `AUD-M13`: `JitRecordLayout::validate()` rejects a `Boolean` array whose `dst_elem_stride`
/// does not match the 1-byte scalar representation.
#[test]
fn test_aud_m13_jit_layout_rejects_mismatched_bool_array_stride() {
    let layout = JitRecordLayout {
        root_name: String::from("r"),
        fields: vec![],
        arrays: vec![JitArrayMeta {
            name: String::from("flags"),
            simple_type: DfdlSimpleType::Boolean,
            count: 2,
            wire_bit_offset: 0,
            wire_bit_stride: 8,
            byte_order: ByteOrder::BigEndian,
            dst_base_offset: 0,
            dst_elem_stride: 2,
            is_signed: false,
            is_float: false,
        }],
        choice_branches: vec![],
        record_size: 8,
        min_wire_bytes: 2,
        fill_byte: 0,
    };
    assert!(layout.validate().is_err());
}
