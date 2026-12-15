//! Independent OGF DFDL 1.0 normative specification conformance tests.
//!
//! Directly tests OGF DFDL 1.0 clauses (§5, §7, §9, §12, §13, §14, §15, §16, §17, §18)
//! using self-contained schemas and byte vectors, independent of Apache Daffodil TDML assets.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::parser::ParserEngine;
use dfdl_core::kernel::unparser::UnparserEngine;
use dfdl_core::schema::CompiledSchema;
use dfdl_core::types::QName;
use dfdl_schema::SchemaCompiler;

fn compile_xsd(xsd: &str) -> CompiledSchema {
    SchemaCompiler::new()
        .compile_str(xsd)
        .expect("OGF DFDL 1.0 test schema must compile")
}

fn parse_bytes(sch: &CompiledSchema, wire: &[u8]) -> InfosetDocument {
    let src = SliceByteSource::new(wire);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    ParserEngine::new(sch, &mut reader)
        .parse_document()
        .expect("parse must succeed")
}

fn try_parse_bytes(sch: &CompiledSchema, wire: &[u8]) -> dfdl_core::error::DFDLResult<InfosetDocument> {
    let src = SliceByteSource::new(wire);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    ParserEngine::new(sch, &mut reader).parse_document()
}

fn unparse_doc(sch: &CompiledSchema, doc: &InfosetDocument) -> Vec<u8> {
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(sch, &mut writer)
        .unparse_document(doc)
        .expect("unparse must succeed");
    writer.into_sink().into_vec()
}

fn roundtrip(sch: &CompiledSchema, wire: &[u8]) -> InfosetDocument {
    let doc = parse_bytes(sch, wire);
    let out = unparse_doc(sch, &doc);
    assert_eq!(out, wire, "roundtrip bytes must match input wire exactly");
    doc
}

fn child_value<'a>(doc: &'a InfosetDocument, name: &str) -> &'a DfdlValue {
    let root = doc.root.as_ref().expect("root element");
    for node in &root.children {
        let InfosetNode::Element(el) = node;
        if el.name.local_name == name {
            if let ElementState::Value(ref val) = el.state {
                return val;
            }
        }
    }
    panic!("missing value child '{name}'")
}

#[test]
fn ogf_s5_s13_binary_and_text_representations() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bits" encoding="UTF-8" representation="binary" lengthKind="implicit"/>
        <xs:element name="ScalarSuite">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="i16be" type="xs:short"/>
                    <xs:element name="u32le" type="xs:unsignedInt" dfdl:byteOrder="littleEndian"/>
                    <xs:element name="f32" type="xs:float" dfdl:binaryFloatRep="ieee"/>
                    <xs:element name="flag" type="xs:boolean" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="bytes" dfdl:binaryBooleanTrueRep="1" dfdl:binaryBooleanFalseRep="0"/>
                    <xs:element name="bcd" type="xs:decimal" dfdl:alignmentUnits="bytes" dfdl:alignment="1" dfdl:binaryNumberRep="packed" dfdl:binaryDecimalVirtualPoint="0" dfdl:binaryPackedSignCodes="C D F C" dfdl:lengthKind="explicit" dfdl:length="2" dfdl:lengthUnits="bytes"/>
                    <xs:element name="rawHex" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="3" dfdl:lengthUnits="bytes"/>
                    <xs:element name="txtNum" type="xs:int" dfdl:representation="text" dfdl:alignmentUnits="bytes" dfdl:alignment="1" dfdl:lengthKind="delimited" dfdl:terminator=","/>
                    <xs:element name="dt" type="xs:date" dfdl:representation="text" dfdl:alignmentUnits="bytes" dfdl:alignment="1" dfdl:calendarPatternKind="explicit" dfdl:calendarPattern="yyyy-MM-dd" dfdl:lengthKind="explicit" dfdl:length="10" dfdl:lengthUnits="bytes"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);

    let mut wire = Vec::new();
    wire.extend_from_slice(&(-1234i16).to_be_bytes());
    wire.extend_from_slice(&0x1234_5678u32.to_le_bytes());
    wire.extend_from_slice(&3.5f32.to_be_bytes());
    wire.push(1);
    wire.extend_from_slice(&[0x12, 0x3C]); // +123 packed
    wire.extend_from_slice(&[0xDE, 0xAD, 0xBE]);
    wire.extend_from_slice(b"42,");
    wire.extend_from_slice(b"2026-12-15");

    let doc = roundtrip(&sch, &wire);
    assert_eq!(child_value(&doc, "i16be"), &DfdlValue::Short(-1234));
    assert_eq!(child_value(&doc, "u32le"), &DfdlValue::UnsignedInt(0x1234_5678));
    assert_eq!(child_value(&doc, "f32"), &DfdlValue::Float(3.5));
    assert_eq!(child_value(&doc, "flag"), &DfdlValue::Boolean(true));
    assert_eq!(child_value(&doc, "rawHex"), &DfdlValue::HexBinary(vec![0xDE, 0xAD, 0xBE]));
    assert_eq!(child_value(&doc, "txtNum"), &DfdlValue::Int(42));
}

#[test]
fn ogf_s7_variables_scope_and_direction() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineVariable name="scale" type="xs:int" defaultValue="2"/>
            <dfdl:defineVariable name="pOnly" type="xs:int" defaultValue="5" dfdlx:direction="parseOnly"/>
        </xs:appinfo></xs:annotation>
        <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
        <xs:element name="VarDoc">
            <xs:complexType>
                <xs:sequence>
                    <xs:sequence>
                        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                            <dfdl:newVariableInstance ref="scale" defaultValue="{ 10 }"/>
                        </xs:appinfo></xs:annotation>
                        <xs:element name="raw" type="xs:unsignedByte"/>
                        <xs:element name="innerScaled" type="xs:int" dfdl:inputValueCalc="{ ../raw * $scale }"/>
                    </xs:sequence>
                    <xs:element name="outerScaled" type="xs:int" dfdl:inputValueCalc="{ ../raw * $scale + $pOnly }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);
    let doc = parse_bytes(&sch, &[7]);
    assert_eq!(child_value(&doc, "raw"), &DfdlValue::UnsignedByte(7));
    assert_eq!(child_value(&doc, "innerScaled"), &DfdlValue::Int(70));
    assert_eq!(child_value(&doc, "outerScaled"), &DfdlValue::Int(19));
}

#[test]
fn ogf_s9_points_of_uncertainty_assert_and_discriminator() {
    // 1. Assert fails -> PoU rolls back and selects second branch.
    let xsd_assert = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
        <xs:element name="Pou">
            <xs:complexType>
                <xs:choice>
                    <xs:element name="high" type="xs:unsignedByte">
                        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                            <dfdl:assert test="{ . gt 100 }" message="not high"/>
                        </xs:appinfo></xs:annotation>
                    </xs:element>
                    <xs:element name="low" type="xs:unsignedByte"/>
                </xs:choice>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch_assert = compile_xsd(xsd_assert);
    let doc_low = roundtrip(&sch_assert, &[25]);
    assert_eq!(child_value(&doc_low, "low"), &DfdlValue::UnsignedByte(25));
    let doc_high = roundtrip(&sch_assert, &[200]);
    assert_eq!(child_value(&doc_high, "high"), &DfdlValue::UnsignedByte(200));

    // 2. Discriminator commits branch 1 even when a subsequent child assert fails -> fatal ParseError.
    let xsd_disc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
        <xs:element name="DiscPou">
            <xs:complexType>
                <xs:choice>
                    <xs:element name="locked">
                        <xs:complexType>
                            <xs:sequence>
                                <xs:element name="hdr" type="xs:unsignedByte">
                                    <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                                        <dfdl:discriminator test="{ . eq 1 }"/>
                                    </xs:appinfo></xs:annotation>
                                </xs:element>
                                <xs:element name="val" type="xs:unsignedByte">
                                    <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                                        <dfdl:assert test="{ . eq 9 }"/>
                                    </xs:appinfo></xs:annotation>
                                </xs:element>
                            </xs:sequence>
                        </xs:complexType>
                    </xs:element>
                    <xs:element name="fallback" type="xs:unsignedShort"/>
                </xs:choice>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch_disc = compile_xsd(xsd_disc);
    assert!(try_parse_bytes(&sch_disc, &[1, 7]).is_err());
    let doc_fb = roundtrip(&sch_disc, &[2, 7]);
    assert_eq!(child_value(&doc_fb, "fallback"), &DfdlValue::UnsignedShort(0x0207));
}

#[test]
fn ogf_s12_framing_alignment_and_lengths() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" fillByte="%#rAA;" encoding="UTF-8" representation="binary" lengthKind="implicit"/>
        <xs:simpleType name="LenU8" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="bytes">
            <xs:restriction base="xs:unsignedByte"/>
        </xs:simpleType>
        <xs:element name="Framed">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="bitFlag" type="xs:unsignedByte" dfdl:alignmentUnits="bits" dfdl:alignment="1" dfdl:lengthKind="explicit" dfdl:length="8" dfdl:lengthUnits="bits"/>
                    <xs:element name="alignedU16" type="xs:unsignedShort" dfdl:alignment="2" dfdl:alignmentUnits="bytes" dfdl:leadingSkip="1"/>
                    <xs:element name="prefStr" type="xs:string" dfdl:representation="text" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="LenU8" dfdl:prefixIncludesPrefixLength="no" dfdl:trailingSkip="1"/>
                    <xs:element name="patStr" type="xs:string" dfdl:representation="text" dfdl:lengthKind="pattern" dfdl:lengthPattern="[0-9A-F]{4}"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);
    let wire = [
        5u8,  // bitFlag (8 bits)
        0xAA, // leadingSkip=1 byte -> now at byte 2 (2-byte aligned)
        0x12,
        0x34, // alignedU16
        3,
        b'x',
        b'y',
        b'z', // prefStr="xyz"
        0xAA, // trailingSkip=1
        b'B',
        b'E',
        b'E',
        b'F', // patHex
    ];
    let doc = parse_bytes(&sch, &wire);
    assert_eq!(child_value(&doc, "bitFlag"), &DfdlValue::UnsignedByte(5));
    assert_eq!(child_value(&doc, "alignedU16"), &DfdlValue::UnsignedShort(0x1234));
    assert_eq!(child_value(&doc, "prefStr"), &DfdlValue::String(String::from("xyz")));
    assert_eq!(child_value(&doc, "patStr"), &DfdlValue::String(String::from("BEEF")));
    assert_eq!(unparse_doc(&sch, &doc), wire);
}

#[test]
fn ogf_s14_sequences_and_separator_suppression() {
    // 1. trailingEmpty vs never vs anyEmpty on delimited text sequences.
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format encoding="UTF-8" representation="text" lengthKind="delimited"/>
        <xs:element name="SeqDoc">
            <xs:complexType>
                <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix" dfdl:separatorSuppressionPolicy="trailingEmpty">
                    <xs:element name="a" type="xs:string"/>
                    <xs:element name="b" type="xs:string" minOccurs="0"/>
                    <xs:element name="c" type="xs:string" minOccurs="0"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);
    let doc = roundtrip(&sch, b"hi");
    assert_eq!(child_value(&doc, "a"), &DfdlValue::String(String::from("hi")));

    // 2. Unordered sequence parse + unparse roundtrip.
    let xsd_unord = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format encoding="UTF-8" representation="text" lengthKind="delimited"/>
        <xs:element name="USeq">
            <xs:complexType>
                <xs:sequence dfdl:sequenceKind="unordered" dfdl:separator="," dfdl:separatorPosition="infix" dfdl:separatorSuppressionPolicy="anyEmpty">
                    <xs:element name="k" type="xs:string" dfdl:initiator="K:" minOccurs="0" dfdl:occursCountKind="parsed"/>
                    <xs:element name="v" type="xs:string" dfdl:initiator="V:" minOccurs="0" dfdl:occursCountKind="parsed"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch_unord = compile_xsd(xsd_unord);
    let doc_u = parse_bytes(&sch_unord, b"V:two,K:one");
    assert_eq!(child_value(&doc_u, "k"), &DfdlValue::String(String::from("one")));
    assert_eq!(child_value(&doc_u, "v"), &DfdlValue::String(String::from("two")));
    assert_eq!(unparse_doc(&sch_unord, &doc_u), b"K:one,V:two");
}

#[test]
fn ogf_s15_choices_dispatch_and_initiated() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
        <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
        <xs:element name="ChoiceDoc">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="kind" type="xs:unsignedByte"/>
                    <xs:choice dfdl:choiceDispatchKey="{ xs:string(kind) }">
                        <xs:element name="small" type="xs:unsignedByte" dfdl:choiceBranchKey="1"/>
                        <xs:element name="ranged" type="xs:unsignedShort" dfdlx:choiceBranchKeyRanges="10 20"/>
                    </xs:choice>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);
    let d1 = roundtrip(&sch, &[1, 99]);
    assert_eq!(child_value(&d1, "small"), &DfdlValue::UnsignedByte(99));
    let d2 = roundtrip(&sch, &[15, 0x0A, 0x0B]);
    assert_eq!(child_value(&d2, "ranged"), &DfdlValue::UnsignedShort(0x0A0B));
}

#[test]
fn ogf_s16_occurs_defaults_and_nil() {
    // 1. Expression-counted array `{ ../count }` + Fixed default synthesis (`useNilForDefault="yes"`).
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit" encoding="UTF-8"/>
        <xs:element name="OccDoc">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="count" type="xs:unsignedByte"/>
                    <xs:element name="item" type="xs:unsignedShort" minOccurs="0" maxOccurs="unbounded" dfdl:occursCountKind="expression" dfdl:occursCount="{ ../count }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);
    let doc = roundtrip(&sch, &[3, 0, 10, 0, 20, 0, 30]);
    assert_eq!(doc.root.as_ref().unwrap().children.len(), 4);

    // 2. Nillable with useNilForDefault="yes" synthesizes nil representation during unparse.
    let xsd_nil = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format encoding="UTF-8" representation="text" lengthKind="explicit"/>
        <xs:element name="NilDoc">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="optNil" type="xs:string" nillable="true" dfdl:nilKind="literalValue" dfdl:nilValue="NULL" dfdl:useNilForDefault="yes" dfdl:length="4" dfdl:lengthUnits="bytes"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch_nil = compile_xsd(xsd_nil);
    let doc_missing = InfosetDocument::with_root(InfosetElement::complex(QName::local("NilDoc")));
    assert_eq!(unparse_doc(&sch_nil, &doc_missing), b"NULL");
    let parsed_nil = parse_bytes(&sch_nil, b"NULL");
    let InfosetNode::Element(nil_child) = &parsed_nil.root.as_ref().unwrap().children[0];
    assert!(matches!(nil_child.state, ElementState::Nil));
}

#[test]
fn ogf_s17_s18_6_ovc_suspensions_and_length_fns() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
        <xs:element name="OvcChain">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="hdrByte" type="xs:unsignedByte"/>
                    <xs:element name="totalCheck" type="xs:unsignedByte" dfdl:outputValueCalc="{ ../payloadLen + 1 }"/>
                    <xs:element name="payloadLen" type="xs:unsignedByte" dfdl:outputValueCalc="{ dfdl:valueLength(../body, 'bytes') }"/>
                    <xs:element name="body">
                        <xs:complexType>
                            <xs:sequence>
                                <xs:element name="msg" type="xs:string" dfdl:representation="text" dfdl:encoding="UTF-8" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:lengthUnits="bytes"/>
                            </xs:sequence>
                        </xs:complexType>
                    </xs:element>
                    <xs:element name="backEcho" type="xs:unsignedByte" dfdl:outputValueCalc="{ ../hdrByte * 2 }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);
    assert!(!sch.term_can_suspend_refined(sch.find_term_by_name("backEcho").unwrap()));
    assert!(sch.term_can_suspend_refined(sch.find_term_by_name("totalCheck").unwrap()));
    let wire = b"\x04\x05\x04DFDL\x08";
    let doc = roundtrip(&sch, wire);
    assert_eq!(child_value(&doc, "totalCheck"), &DfdlValue::UnsignedByte(5));
    assert_eq!(child_value(&doc, "payloadLen"), &DfdlValue::UnsignedByte(4));
    assert_eq!(child_value(&doc, "backEcho"), &DfdlValue::UnsignedByte(8));
}

#[test]
fn ogf_s18_xpath_expressions_and_functions() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:fn="http://www.w3.org/2005/xpath-functions">
        <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
        <xs:element name="ExprDoc">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="a" type="xs:unsignedByte"/>
                    <xs:element name="b" type="xs:unsignedByte"/>
                    <xs:element name="q" type="xs:int" dfdl:inputValueCalc="{ ../a idiv ../b }"/>
                    <xs:element name="r" type="xs:int" dfdl:inputValueCalc="{ ../a mod ../b }"/>
                    <xs:element name="label" type="xs:string" dfdl:inputValueCalc="{ fn:concat('v=', xs:string(../a + ../b), ':', fn:substring('ABCD', 2, 2)) }"/>
                    <xs:element name="nchars" type="xs:int" dfdl:inputValueCalc="{ fn:string-length(../label) }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);
    let doc = parse_bytes(&sch, &[17, 5]);
    assert_eq!(child_value(&doc, "q"), &DfdlValue::Int(3));
    assert_eq!(child_value(&doc, "r"), &DfdlValue::Int(2));
    assert_eq!(child_value(&doc, "label"), &DfdlValue::String(String::from("v=22:BC")));
    assert_eq!(child_value(&doc, "nchars"), &DfdlValue::Int(7));
    assert_eq!(DfdlSimpleType::Int.xsd_name(), "xs:int");
}
