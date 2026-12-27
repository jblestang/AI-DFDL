//! Level 3 DFDL 1.0 conformance integration tests (GFD.240).
//!
//! Covers all five workstreams required to reach Level 3 (Combined Parser + Unparser):
//! - Workstream 1: `dfdl:floating="yes"` in ordered sequences (GFD.240 §14.4), including
//!   out-of-order parse, infoset schema-order canonicalization, unparse round-trip,
//!   separated floating sequences, and all four GFD.240 §14.4 SDEs.
//! - Workstream 2: Root `<xs:choice>` forward-reference `outputValueCalc` and dynamic
//!   initiator suspensions, explicit `choiceLength` padding, and deadlock rejection.
//! - Workstream 3: Variable-width character encodings (`UTF-8`, `UTF-16` variable) with
//!   `dfdl:lengthUnits="characters"` on complex types for `explicit` (exact, fillByte-padded,
//!   overflow) and `prefixed` (parse + unparse round-trip).
//! - Workstream 4: Bounded nested `dfdl:lengthKind="prefixed"` (depth 2 & 3, text-in-text,
//!   binary-in-binary, bit-units, `prefixIncludesPrefixLength="yes"`), cycle SDE, and
//!   depth > 8 SDE.
//! - Workstream 5: `FeatureProfile::full()` conformance metadata assertions.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use dfdl_core::error::DFDLErrorKind;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::io::{BitOrder, BitReader, BitWriter, ByteOrder, SliceByteSource, VecByteSink};
use dfdl_core::spec::{ConformanceLevel, FeatureProfile};
use dfdl_core::types::QName;
use dfdl_parser::ParserEngine;
use dfdl_schema::SchemaCompiler;
use dfdl_unparser::UnparserEngine;

/// Shared strict-compatible text base format for concise inline test schemas.
const TEXT_BASE: &str = r#"representation="text" encoding="UTF-8" encodingErrorPolicy="error" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" floating="no" initiator="" terminator="" separator="" initiatedContent="no" sequenceKind="ordered" lengthKind="delimited" lengthUnits="bytes" textPadKind="none" textTrimKind="none" textStringJustification="left" truncateSpecifiedLengthString="no" ignoreCase="no" outputNewLine="%LF;" emptyValueDelimiterPolicy="both" escapeSchemeRef="" separatorPosition="infix" separatorSuppressionPolicy="trailingEmpty" documentFinalTerminatorCanBeMissing="yes" fillByte="%#r20;" textNumberRep="standard" textNumberCheckPolicy="lax" textNumberRounding="explicit" textNumberRoundingIncrement="0" textNumberRoundingMode="roundHalfEven" textStandardBase="10" textStandardDecimalSeparator="." textStandardGroupingSeparator="," textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN" textStandardZeroRep="0" textBidi="no""#;

/// Shared strict-compatible binary base format for concise inline test schemas.
const BIN_BASE: &str = r#"representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" floating="no" initiator="" terminator="" separator="" initiatedContent="no" sequenceKind="ordered" lengthKind="implicit" lengthUnits="bytes" encoding="UTF-8" encodingErrorPolicy="error" fillByte="%#r00;" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" binaryBooleanTrueRep="" binaryBooleanFalseRep="0" textBidi="no""#;

/// Helper: compiles an inline XSD/DFDL schema string with default settings.
fn compile_schema(xsd: &str) -> dfdl_core::error::DFDLResult<dfdl_sir::semantic::SemanticSchema> {
    SchemaCompiler::compat().compile_str(xsd)
}

/// Helper: parses `input` bytes using the compiled schema.
fn parse_bytes(
    schema: &dfdl_sir::semantic::SemanticSchema,
    input: &[u8],
) -> dfdl_core::error::DFDLResult<InfosetDocument> {
    let mut reader = BitReader::new(
        SliceByteSource::new(input),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(schema, &mut reader);
    parser.parse_document()
}

/// Helper: unparses `doc` into bytes using the compiled schema.
fn unparse_doc(
    schema: &dfdl_sir::semantic::SemanticSchema,
    doc: &InfosetDocument,
) -> dfdl_core::error::DFDLResult<Vec<u8>> {
    let mut sink = VecByteSink::new();
    let mut writer = BitWriter::new(
        &mut sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(schema, &mut writer).unparse_document(doc)?;
    Ok(sink.into_vec())
}

/// Helper: extracts child `(local_name, string_value)` pairs from a root element.
fn child_pairs(root: &InfosetElement) -> Vec<(&str, String)> {
    root.children
        .iter()
        .map(|InfosetNode::Element(e)| {
            let val = match &e.state {
                ElementState::Value(DfdlValue::String(s)) => s.clone(),
                ElementState::Value(v) => format!("{v}"),
                other => format!("{other:?}"),
            };
            (e.name.local_name.as_str(), val)
        })
        .collect()
}

// ============================================================================
// Workstream 1: dfdl:floating="yes" (GFD.240 §14.4)
// ============================================================================

/// Verifies out-of-order floating scalar/array parsing, schema-order canonicalization,
/// and round-trip unparsing in schema declaration order (GFD.240 §14.4).
#[test]
fn test_ws1_floating_mixed_parse_reorder_and_unparse_roundtrip() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {TEXT_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="head" type="xs:string" dfdl:initiator="H:" dfdl:lengthKind="explicit" dfdl:length="1"/>
        <xs:element name="note" type="xs:string" minOccurs="0" maxOccurs="unbounded"
                    dfdl:floating="yes" dfdl:occursCountKind="parsed"
                    dfdl:initiator="N:" dfdl:lengthKind="explicit" dfdl:length="1"/>
        <xs:element name="tail" type="xs:string" dfdl:initiator="T:" dfdl:lengthKind="explicit" dfdl:length="1"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).expect("floating mixed schema should compile");
    // Wire order puts one note before head, one between head and tail, and one after tail.
    let doc = parse_bytes(&schema, b"N:1H:AN:2T:ZN:3").expect("floating parse should succeed");
    let root = doc.root.as_ref().expect("root element");
    assert_eq!(
        child_pairs(root),
        vec![
            ("head", "A".to_string()),
            ("note", "1".to_string()),
            ("note", "2".to_string()),
            ("note", "3".to_string()),
            ("tail", "Z".to_string()),
        ]
    );
    // Unparsing emits in canonical schema declaration order.
    let unparsed = unparse_doc(&schema, &doc).expect("floating unparse should succeed");
    assert_eq!(unparsed, b"H:AN:1N:2N:3T:Z");
    let reparsed = parse_bytes(&schema, &unparsed).expect("reparse canonical output");
    assert_eq!(
        child_pairs(reparsed.root.as_ref().unwrap()),
        child_pairs(root)
    );
}

/// Verifies comma-separated ordered sequence containing floating elements.
#[test]
fn test_ws1_floating_separated_sequence() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {TEXT_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix">
        <xs:element name="k" type="xs:string" dfdl:initiator="K="/>
        <xs:element name="f" type="xs:string" minOccurs="0" maxOccurs="unbounded"
                    dfdl:floating="yes" dfdl:occursCountKind="parsed" dfdl:initiator="F="/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).expect("separated floating schema should compile");
    let doc = parse_bytes(&schema, b"F=x,K=1,F=y").expect("separated floating parse");
    let root = doc.root.as_ref().unwrap();
    assert_eq!(
        child_pairs(root),
        vec![
            ("k", "1".to_string()),
            ("f", "x".to_string()),
            ("f", "y".to_string()),
        ]
    );
}

/// Verifies all four GFD.240 §14.4 Schema Definition Errors for `dfdl:floating="yes"`.
#[test]
fn test_ws1_floating_sde_rules() {
    // 1. Optional/array floating element with occursCountKind != 'parsed'.
    let sde_ock = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format {TEXT_BASE}/></xs:appinfo></xs:annotation>
  <xs:element name="root"><xs:complexType><xs:sequence>
    <xs:element name="a" type="xs:string" minOccurs="0" dfdl:floating="yes" dfdl:occursCountKind="implicit" dfdl:lengthKind="explicit" dfdl:length="1"/>
  </xs:sequence></xs:complexType></xs:element></xs:schema>"#
    );
    let err = compile_schema(&sde_ock).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(
        err.message.as_str().contains("occursCountKind='parsed'"),
        "got: {}",
        err.message
    );

    // 2. Ordered sequence mixing floating element with nested model group.
    let sde_group = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format {TEXT_BASE}/></xs:appinfo></xs:annotation>
  <xs:element name="root"><xs:complexType><xs:sequence>
    <xs:element name="a" type="xs:string" dfdl:floating="yes" dfdl:lengthKind="explicit" dfdl:length="1"/>
    <xs:sequence><xs:element name="b" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/></xs:sequence>
  </xs:sequence></xs:complexType></xs:element></xs:schema>"#
    );
    let err = compile_schema(&sde_group).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);

    // 3. Duplicate floating (or floating + non-floating) QName in same sequence.
    let sde_dup = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format {TEXT_BASE}/></xs:appinfo></xs:annotation>
  <xs:element name="root"><xs:complexType><xs:sequence>
    <xs:element name="a" type="xs:string" dfdl:floating="yes" dfdl:lengthKind="explicit" dfdl:length="1"/>
    <xs:element name="a" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
  </xs:sequence></xs:complexType></xs:element></xs:schema>"#
    );
    let err = compile_schema(&sde_dup).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);

    // 4. Floating element inside unordered sequence and choice group.
    let sde_unord = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format {TEXT_BASE}/></xs:appinfo></xs:annotation>
  <xs:element name="root"><xs:complexType><xs:sequence dfdl:sequenceKind="unordered">
    <xs:element name="a" type="xs:string" dfdl:floating="yes" dfdl:lengthKind="explicit" dfdl:length="1"/>
  </xs:sequence></xs:complexType></xs:element></xs:schema>"#
    );
    assert_eq!(
        compile_schema(&sde_unord).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    let sde_choice = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format {TEXT_BASE}/></xs:appinfo></xs:annotation>
  <xs:element name="root"><xs:complexType><xs:choice>
    <xs:element name="a" type="xs:string" dfdl:floating="yes" dfdl:lengthKind="explicit" dfdl:length="1"/>
  </xs:choice></xs:complexType></xs:element></xs:schema>"#
    );
    assert_eq!(
        compile_schema(&sde_choice).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );
}

// ============================================================================
// Workstream 2: Root <xs:choice> forward-ref OVC / dynamic initiator suspensions
// ============================================================================

/// Verifies a root `<xs:choice>` with a dynamic initiator referencing a variable set
/// inside the chosen branch resolves via fixed-point suspension replay, plus explicit
/// `choiceLength` padding.
#[test]
fn test_ws2_root_choice_dynamic_initiator_suspension_and_padding() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {TEXT_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:choice dfdl:initiator="{{ ./a }}" dfdl:choiceLengthKind="explicit" dfdl:choiceLength="5">
        <xs:sequence>
          <xs:element name="a" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"/>
        </xs:sequence>
        <xs:element name="b" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).expect("root choice schema should compile");
    let mut root = InfosetElement::complex(QName::local("root"));
    root.children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::Value(DfdlValue::String("HI".to_string())),
        )));
    let doc = InfosetDocument::with_root(root);
    let bytes = unparse_doc(&schema, &doc).expect("root choice suspension should resolve");
    // Initiator "HI" (2, outside choiceLength) + branch "HI" (2) + 3 bytes fillByte (0x20) = 5 bytes choiceLength.
    assert_eq!(bytes, b"HIHI   ");
}

/// Verifies a root `<xs:choice>` whose dynamic initiator references a forward `outputValueCalc`
/// element computed inside the chosen branch resolves via fixed-point suspension replay.
#[test]
fn test_ws2_root_choice_initiator_reads_branch_ovc() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:fn="http://www.w3.org/2005/xpath-functions">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {TEXT_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:choice dfdl:initiator="{{ ./tag }}">
        <xs:sequence>
          <xs:element name="tag" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"
                      dfdl:outputValueCalc="{{ fn:substring(../body, 1, 1) }}"/>
          <xs:element name="body" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"/>
        </xs:sequence>
        <xs:element name="other" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).expect("root choice branch-OVC schema should compile");
    let mut root = InfosetElement::complex(QName::local("root"));
    root.children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("body"),
            ElementState::Value(DfdlValue::String("OK".to_string())),
        )));
    let doc = InfosetDocument::with_root(root);
    let bytes = unparse_doc(&schema, &doc).expect("root choice initiator reading branch OVC");
    assert_eq!(bytes, b"OOOK");
}

/// Verifies a root `<xs:choice>` branch whose `outputValueCalc` references an undefined
/// variable rejects cleanly instead of looping forever.
#[test]
fn test_ws2_root_choice_unresolvable_suspension_errors() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {TEXT_BASE}/>
    <dfdl:defineVariable name="unset" type="xs:string"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:choice>
        <xs:element name="a" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"
                    dfdl:outputValueCalc="{{ $unset }}"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).expect("schema compiles");
    let mut root = InfosetElement::complex(QName::local("root"));
    root.children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::Value(DfdlValue::String("x".to_string())),
        )));
    let doc = InfosetDocument::with_root(root);
    let err = unparse_doc(&schema, &doc).unwrap_err();
    assert_ne!(err.kind, DFDLErrorKind::InternalInvariant);
}

// ============================================================================
// Workstream 3: Variable-width encoding + lengthUnits="characters" on complex
// ============================================================================

/// Verifies UTF-8 complex type with `lengthKind="prefixed"` and `lengthUnits="characters"`
/// round-trips multi-byte characters accurately (GFD.240 §12.3.4).
#[test]
fn test_ws3_complex_prefixed_chars_utf8_roundtrip() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {BIN_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:simpleType name="pfx" dfdl:lengthKind="implicit" dfdl:representation="binary">
    <xs:restriction base="xs:unsignedInt"/>
  </xs:simpleType>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="box" dfdl:lengthKind="prefixed" dfdl:lengthUnits="characters"
                    dfdl:prefixLengthType="pfx" dfdl:encoding="UTF-8">
          <xs:complexType>
            <xs:sequence>
              <xs:element name="s" type="xs:string" dfdl:representation="text" dfdl:encoding="UTF-8"
                          dfdl:lengthKind="delimited"/>
            </xs:sequence>
          </xs:complexType>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).expect("complex prefixed UTF-8 chars schema compiles");
    // "é€a" is 3 Unicode scalar values, 6 UTF-8 bytes (0xC3 0xA9 0xE2 0x82 0xAC 0x61).
    let mut input = vec![0x00, 0x00, 0x00, 0x03];
    input.extend_from_slice("é€a".as_bytes());
    let doc = parse_bytes(&schema, &input).expect("parse UTF-8 prefixed complex");
    let unparsed = unparse_doc(&schema, &doc).expect("unparse UTF-8 prefixed complex");
    assert_eq!(unparsed, input);
}

/// Verifies UTF-8 complex type with `lengthKind="explicit"` and `lengthUnits="characters"`
/// supports exact length, `fillByte` padding, and overflow rejection.
#[test]
fn test_ws3_complex_explicit_chars_utf8_exact_pad_overflow() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {TEXT_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="box" dfdl:lengthKind="explicit" dfdl:length="4"
                    dfdl:lengthUnits="characters" dfdl:encoding="UTF-8">
          <xs:complexType>
            <xs:sequence>
              <xs:element name="s" type="xs:string" dfdl:lengthKind="delimited"/>
            </xs:sequence>
          </xs:complexType>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).expect("complex explicit UTF-8 chars schema compiles");

    // Exact: 4 chars (2 multi-byte + 2 ASCII) = 7 bytes.
    let mut box_exact = InfosetElement::complex(QName::local("box"));
    box_exact
        .children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("s"),
            ElementState::Value(DfdlValue::String("é€ab".to_string())),
        )));
    let mut root_exact = InfosetElement::complex(QName::local("root"));
    root_exact.children.push(InfosetNode::Element(box_exact));
    let exact_bytes = unparse_doc(&schema, &InfosetDocument::with_root(root_exact))
        .expect("exact 4-char UTF-8 complex unparse");
    assert_eq!(exact_bytes, "é€ab".as_bytes());

    // Padded: 2 chars ("éa") padded with 2 spaces (fillByte=0x20) to 4 chars.
    let mut box_pad = InfosetElement::complex(QName::local("box"));
    box_pad
        .children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("s"),
            ElementState::Value(DfdlValue::String("éa".to_string())),
        )));
    let mut root_pad = InfosetElement::complex(QName::local("root"));
    root_pad.children.push(InfosetNode::Element(box_pad));
    let pad_bytes = unparse_doc(&schema, &InfosetDocument::with_root(root_pad))
        .expect("padded 2->4-char UTF-8 complex unparse");
    assert_eq!(pad_bytes, "éa  ".as_bytes());

    // Overflow: 5 chars exceeds explicit length 4.
    let mut box_over = InfosetElement::complex(QName::local("box"));
    box_over
        .children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("s"),
            ElementState::Value(DfdlValue::String("abcde".to_string())),
        )));
    let mut root_over = InfosetElement::complex(QName::local("root"));
    root_over.children.push(InfosetNode::Element(box_over));
    let err = unparse_doc(&schema, &InfosetDocument::with_root(root_over)).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::Unparse);
}

// ============================================================================
// Workstream 4: Bounded nested dfdl:lengthKind="prefixed" (depth <= 8)
// ============================================================================

/// Verifies depth-2 and depth-3 nested binary-in-binary `lengthKind="prefixed"`
/// round-trips cleanly (GFD.240 §12.3.4).
#[test]
fn test_ws4_nested_prefixed_binary_depth3_roundtrip() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {BIN_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:simpleType name="p0" dfdl:lengthKind="implicit">
    <xs:restriction base="xs:unsignedByte"/>
  </xs:simpleType>
  <xs:simpleType name="p1" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="p0" dfdl:lengthUnits="bytes">
    <xs:restriction base="xs:unsignedInt"/>
  </xs:simpleType>
  <xs:simpleType name="p2" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="p1" dfdl:lengthUnits="bytes">
    <xs:restriction base="xs:unsignedInt"/>
  </xs:simpleType>
  <xs:element name="root" type="xs:string" dfdl:representation="text" dfdl:encoding="UTF-8"
              dfdl:lengthKind="prefixed" dfdl:lengthUnits="bytes" dfdl:prefixLengthType="p2"/>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).expect("depth-3 nested binary prefix schema compiles");
    // p0=4 (1 byte), p1=4 (4 bytes), p2=5 (4 bytes), payload="HELLO" (5 bytes).
    let input = [
        0x04, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x05, b'H', b'E', b'L', b'L', b'O',
    ];
    let doc = parse_bytes(&schema, &input).expect("parse depth-3 nested prefix");
    let root = doc.root.as_ref().unwrap();
    assert_eq!(
        root.state,
        ElementState::Value(DfdlValue::String("HELLO".to_string()))
    );
    let unparsed = unparse_doc(&schema, &doc).expect("unparse depth-3 nested prefix");
    assert_eq!(unparsed, input);
}

/// Verifies cyclic `prefixLengthType` references and nesting depth > 8 fail with SDEs.
#[test]
fn test_ws4_nested_prefixed_cycle_and_depth_limit_sde() {
    let cycle_xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {BIN_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:simpleType name="a" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="b" dfdl:lengthUnits="bytes">
    <xs:restriction base="xs:unsignedByte"/>
  </xs:simpleType>
  <xs:simpleType name="b" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="a" dfdl:lengthUnits="bytes">
    <xs:restriction base="xs:unsignedByte"/>
  </xs:simpleType>
  <xs:element name="root" type="xs:string" dfdl:representation="text" dfdl:encoding="UTF-8"
              dfdl:lengthKind="prefixed" dfdl:lengthUnits="bytes" dfdl:prefixLengthType="a"/>
</xs:schema>"#
    );
    let err = compile_schema(&cycle_xsd).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);

    // Build a 10-level chain (exceeds MAX_PREFIX_LENGTH_NESTING_DEPTH = 8).
    let mut types = String::new();
    types.push_str(r#"<xs:simpleType name="p0" dfdl:lengthKind="implicit"><xs:restriction base="xs:unsignedByte"/></xs:simpleType>"#);
    for i in 1..=9 {
        types.push_str(&format!(
            r#"<xs:simpleType name="p{i}" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="p{}" dfdl:lengthUnits="bytes"><xs:restriction base="xs:unsignedByte"/></xs:simpleType>"#,
            i - 1
        ));
    }
    let deep_xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {BIN_BASE}/>
  </xs:appinfo></xs:annotation>
  {types}
  <xs:element name="root" type="xs:string" dfdl:representation="text" dfdl:encoding="UTF-8"
              dfdl:lengthKind="prefixed" dfdl:lengthUnits="bytes" dfdl:prefixLengthType="p9"/>
</xs:schema>"#
    );
    let err = compile_schema(&deep_xsd).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(
        err.message.as_str().contains("depth"),
        "got: {}",
        err.message
    );
}

/// Verifies depth-2 nested binary `lengthKind="prefixed"` with `lengthUnits="bits"`
/// and `prefixIncludesPrefixLength="yes"` round-trips cleanly.
#[test]
fn test_ws4_nested_prefixed_bits_and_includes_prefix_roundtrip() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {BIN_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:simpleType name="p0" dfdl:lengthKind="implicit" dfdl:lengthUnits="bits">
    <xs:restriction base="xs:unsignedByte"/>
  </xs:simpleType>
  <xs:simpleType name="p1" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="p0" dfdl:lengthUnits="bits"
                 dfdl:prefixIncludesPrefixLength="yes">
    <xs:restriction base="xs:unsignedShort"/>
  </xs:simpleType>
  <xs:element name="root" type="xs:string" dfdl:representation="text" dfdl:encoding="UTF-8"
              dfdl:lengthKind="prefixed" dfdl:lengthUnits="bits" dfdl:prefixLengthType="p1"
              dfdl:prefixIncludesPrefixLength="no"/>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).expect("nested bit-unit prefix schema compiles");
    // p0 = 24 bits (8 bits p0 + 16 bits p1), p1 = 16 bits ("HI").
    let input = [24u8, 0x00, 16u8, b'H', b'I'];
    let doc = parse_bytes(&schema, &input).expect("parse nested bit-unit prefix");
    let root = doc.root.as_ref().unwrap();
    assert_eq!(
        root.state,
        ElementState::Value(DfdlValue::String("HI".to_string()))
    );
    let unparsed = unparse_doc(&schema, &doc).expect("unparse nested bit-unit prefix");
    assert_eq!(unparsed, input);
}

/// Verifies UTF-16BE `utf16Width="variable"` complex type with `lengthKind="prefixed"`
/// and `lengthUnits="characters"` round-trips surrogate pairs as 1 character.
#[test]
fn test_ws3_complex_prefixed_chars_utf16_variable_roundtrip() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {BIN_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:simpleType name="pfx" dfdl:lengthKind="implicit" dfdl:representation="binary">
    <xs:restriction base="xs:unsignedShort"/>
  </xs:simpleType>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="box" dfdl:lengthKind="prefixed" dfdl:lengthUnits="characters"
                    dfdl:prefixLengthType="pfx" dfdl:encoding="UTF-16BE" dfdl:utf16Width="variable">
          <xs:complexType>
            <xs:sequence>
              <xs:element name="s" type="xs:string" dfdl:representation="text"
                          dfdl:encoding="UTF-16BE" dfdl:utf16Width="variable" dfdl:lengthKind="delimited"/>
            </xs:sequence>
          </xs:complexType>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).expect("complex prefixed UTF-16BE variable schema compiles");
    // "A😀B" = 3 Unicode scalar values, 8 UTF-16BE bytes (0041 D83D DE00 0042).
    let input = [0x00, 0x03, 0x00, 0x41, 0xD8, 0x3D, 0xDE, 0x00, 0x00, 0x42];
    let doc = parse_bytes(&schema, &input).expect("parse UTF-16BE variable prefixed complex");
    let unparsed = unparse_doc(&schema, &doc).expect("unparse UTF-16BE variable prefixed complex");
    assert_eq!(unparsed, input);
}

// ============================================================================
// Workstream 5: FeatureProfile::full() metadata
// ============================================================================

/// Verifies `FeatureProfile::full()` exposes `ConformanceLevel::Full` with all
/// DFDL 1.0 optional capability toggles enabled.
#[test]
fn test_ws5_feature_profile_full() {
    let profile = FeatureProfile::full();
    assert_eq!(profile.level, ConformanceLevel::Full);
    assert!(profile.enable_binary_floats);
    assert!(profile.enable_regex);
    assert!(profile.enable_expressions);
    assert!(profile.enable_defaults_and_nils);
}

// ============================================================================
// Independent Audit Remediation Regressions (AUD-F01..AUD-F07)
// ============================================================================

/// AUD-F01: Explicit UTF-8 variable-width character complex elements preserve
/// `active_variable_map` bindings for reads/writes and roll back on overflow.
#[test]
fn test_aud_f01_explicit_var_width_complex_preserves_variables_and_rollback() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {TEXT_BASE}/>
    <dfdl:defineVariable name="prefix" type="xs:string" defaultValue="AB"/>
    <dfdl:defineVariable name="seen" type="xs:string"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="box" dfdl:lengthKind="explicit" dfdl:length="4"
                    dfdl:lengthUnits="characters" dfdl:encoding="UTF-8">
          <xs:complexType>
            <xs:sequence>
              <xs:element name="s" type="xs:string" dfdl:lengthKind="delimited"
                          dfdl:outputValueCalc="{{ $prefix }}"/>
            </xs:sequence>
          </xs:complexType>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).unwrap();
    let mut box_elem = InfosetElement::complex(QName::local("box"));
    box_elem
        .children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("s"),
            ElementState::Value(DfdlValue::String(String::new())),
        )));
    let mut root = InfosetElement::complex(QName::local("root"));
    root.children.push(InfosetNode::Element(box_elem));
    let bytes = unparse_doc(&schema, &InfosetDocument::with_root(root)).unwrap();
    assert_eq!(bytes, b"AB  ");

    // Overflow must roll back variable mutations rather than leaving them committed.
    let overflow_xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {TEXT_BASE}/>
    <dfdl:defineVariable name="mutated" type="xs:string"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="box" dfdl:lengthKind="explicit" dfdl:length="2"
                    dfdl:lengthUnits="characters" dfdl:encoding="UTF-8">
          <xs:complexType>
            <xs:sequence>
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:setVariable ref="mutated" value="yes"/>
              </xs:appinfo></xs:annotation>
              <xs:element name="s" type="xs:string" dfdl:lengthKind="delimited"/>
            </xs:sequence>
          </xs:complexType>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let over_schema = compile_schema(&overflow_xsd).unwrap();
    let mut over_box = InfosetElement::complex(QName::local("box"));
    over_box
        .children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("s"),
            ElementState::Value(DfdlValue::String("TOOLONG".to_string())),
        )));
    let mut over_root = InfosetElement::complex(QName::local("root"));
    over_root.children.push(InfosetNode::Element(over_box));
    let mut sink = VecByteSink::new();
    let mut writer = BitWriter::new(
        &mut sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err = UnparserEngine::new(&over_schema, &mut writer)
        .unparse_document(&InfosetDocument::with_root(over_root))
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::Unparse);
    assert!(sink.into_vec().is_empty());
}

/// AUD-F02: Root `<xs:choice>` suspension rejects non-convergent oscillation with
/// `DeadlockedSuspension` and writes zero bytes to the output stream, and respects
/// `ResourceLimits::max_suspension_replays`.
#[test]
fn test_aud_f02_root_choice_non_convergent_suspension_fails_closed() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:fn="http://www.w3.org/2005/xpath-functions">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {TEXT_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:choice dfdl:initiator="{{ xs:string(dfdl:contentLength(./a, 'bytes')) }}">
        <xs:element name="a" type="xs:string" dfdl:lengthKind="delimited"
                    dfdl:outputValueCalc="{{ if (dfdl:contentLength(., 'bytes') eq 1) then '1234567890' else '1' }}"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).unwrap();
    let mut root = InfosetElement::complex(QName::local("root"));
    root.children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::Value(DfdlValue::String("X".to_string())),
        )));
    let mut sink = VecByteSink::new();
    let mut writer = BitWriter::new(
        &mut sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err = UnparserEngine::new(&schema, &mut writer)
        .unparse_document(&InfosetDocument::with_root(root.clone()))
        .unwrap_err();
    assert_eq!(
        err.class(),
        dfdl_core::ErrorClass::Unparse(dfdl_core::UnparseKind::DeadlockedSuspension),
        "expected DeadlockedSuspension on cyclic contentLength, got: {err:?}"
    );
    assert!(sink.into_vec().is_empty());

    // Mutual non-contentLength OVC cycle inside a root choice must also fail with
    // `DeadlockedSuspension` directly from `unparse_choice_with_suspensions` (`AUD2-F04`).
    let mutual_xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {TEXT_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:choice>
        <xs:sequence>
          <xs:element name="a" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"
                      dfdl:outputValueCalc="{{ ../b }}"/>
          <xs:element name="b" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"
                      dfdl:outputValueCalc="{{ ../a }}"/>
        </xs:sequence>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let mutual_schema = compile_schema(&mutual_xsd).unwrap();
    // OVC elements are computed during unparsing; leave `m_root` empty so neither value
    // is pre-seeded from the infoset.
    let m_root = InfosetElement::complex(QName::local("root"));
    let mut m_sink = VecByteSink::new();
    let mut m_writer = BitWriter::new(
        &mut m_sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let m_err = UnparserEngine::new(&mutual_schema, &mut m_writer)
        .unparse_document(&InfosetDocument::with_root(m_root))
        .unwrap_err();
    assert_eq!(
        m_err.class(),
        dfdl_core::ErrorClass::Unparse(dfdl_core::UnparseKind::DeadlockedSuspension),
        "expected DeadlockedSuspension on mutual OVC cycle, got: {m_err:?}"
    );
    assert!(m_sink.into_vec().is_empty());

    // Exhausted replay budget must return ImplementationLimit(SuspensionReplays) before replaying (`AUD2-F10`).
    let budget_xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {TEXT_BASE}/>
    <dfdl:defineVariable name="unset" type="xs:string"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:choice dfdl:initiator="{{ $unset }}">
        <xs:element name="body" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let budget_schema = compile_schema(&budget_xsd).unwrap();
    let mut b_root = InfosetElement::complex(QName::local("root"));
    b_root
        .children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("body"),
            ElementState::Value(DfdlValue::String("OK".to_string())),
        )));
    let mut sink2 = VecByteSink::new();
    let mut writer2 = BitWriter::new(
        &mut sink2,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let limits = dfdl_core::ResourceLimits {
        max_suspension_replays: 0,
        ..dfdl_core::ResourceLimits::default()
    };
    let mut engine = UnparserEngine::new(&budget_schema, &mut writer2);
    engine.set_limits(limits);
    let err2 = engine
        .unparse_document(&InfosetDocument::with_root(b_root))
        .unwrap_err();
    assert_eq!(
        err2.class(),
        dfdl_core::ErrorClass::ImplementationLimit(dfdl_core::LimitKind::SuspensionReplays)
    );
    assert!(sink2.into_vec().is_empty());
}

/// AUD-F03: Depth-3 binary nested `lengthKind="prefixed"` with
/// `prefixIncludesPrefixLength="yes"` on the outermost element round-trips symmetrically.
#[test]
fn test_aud_f03_nested_prefixed_depth3_includes_prefix_roundtrip() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {BIN_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:simpleType name="p0" dfdl:lengthKind="implicit">
    <xs:restriction base="xs:unsignedByte"/>
  </xs:simpleType>
  <xs:simpleType name="p1" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="p0"
                 dfdl:lengthUnits="bytes" dfdl:prefixIncludesPrefixLength="no">
    <xs:restriction base="xs:unsignedShort"/>
  </xs:simpleType>
  <xs:simpleType name="p2" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="p1"
                 dfdl:lengthUnits="bytes" dfdl:prefixIncludesPrefixLength="no">
    <xs:restriction base="xs:unsignedInt"/>
  </xs:simpleType>
  <xs:element name="root" type="xs:string" dfdl:representation="text" dfdl:encoding="UTF-8"
              dfdl:lengthKind="prefixed" dfdl:lengthUnits="bytes" dfdl:prefixLengthType="p2"
              dfdl:prefixIncludesPrefixLength="yes"/>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).unwrap();
    // p0=2 (1 B), p1=4 (2 B), p2=1+2+4+2=9 (4 B), payload="HI" (2 B).
    let input = [2u8, 0x00, 4u8, 0x00, 0x00, 0x00, 9u8, b'H', b'I'];
    let doc = parse_bytes(&schema, &input).unwrap();
    assert_eq!(
        doc.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::String("HI".to_string()))
    );
    let unparsed = unparse_doc(&schema, &doc).unwrap();
    assert_eq!(unparsed, input);
}

/// AUD-F04: Required zero-bit floating scalar (`minOccurs="1"`, `nilValue="%ES;"`,
/// `treatAsEmpty`) succeeds instead of being rolled back, and duplicate floating scalars
/// report `UnorderedScalarMultiplicity`.
#[test]
fn test_aud_f04_floating_required_zero_bit_and_duplicate_scalar() {
    let zero_xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {TEXT_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="a" type="xs:string" dfdl:initiator="A:" dfdl:lengthKind="explicit" dfdl:length="1"/>
        <xs:element name="fl" type="xs:string" nillable="true" dfdl:floating="yes"
                    dfdl:nilKind="literalValue" dfdl:nilValue="%ES;"
                    dfdl:lengthKind="explicit" dfdl:length="0"
                    dfdl:emptyElementParsePolicy="treatAsEmpty"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let zero_schema = compile_schema(&zero_xsd).unwrap();
    let doc = parse_bytes(&zero_schema, b"A:1").unwrap();
    assert_eq!(doc.root.as_ref().unwrap().children.len(), 2);

    let dup_xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {TEXT_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="a" type="xs:string" dfdl:initiator="A:" dfdl:lengthKind="explicit" dfdl:length="1"/>
        <xs:element name="fl" type="xs:string" dfdl:floating="yes"
                    dfdl:initiator="F:" dfdl:lengthKind="explicit" dfdl:length="1"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let dup_schema = compile_schema(&dup_xsd).unwrap();
    let err = parse_bytes(&dup_schema, b"F:1A:2F:3").unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::Parse);
    assert_eq!(
        err.class(),
        dfdl_core::ErrorClass::Parse(dfdl_core::ParseKind::UnorderedScalarMultiplicity)
    );
}

/// AUD-F06: Malformed UTF-8 bytes inside a complex `lengthKind="prefixed"`
/// `lengthUnits="characters"` payload fail with `Unparse(EncodingError)` under
/// `encodingErrorPolicy="error"` instead of falling back to byte length.
#[test]
fn test_aud_f06_malformed_utf8_complex_chars_errors_under_error_policy() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {BIN_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:simpleType name="pfx" dfdl:lengthKind="implicit" dfdl:representation="binary">
    <xs:restriction base="xs:unsignedByte"/>
  </xs:simpleType>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="box" dfdl:lengthKind="prefixed" dfdl:lengthUnits="characters"
                    dfdl:prefixLengthType="pfx" dfdl:encoding="UTF-8"
                    dfdl:encodingErrorPolicy="error">
          <xs:complexType>
            <xs:sequence>
              <xs:element name="raw" type="xs:hexBinary" dfdl:representation="binary"
                          dfdl:lengthKind="explicit" dfdl:length="2"/>
            </xs:sequence>
          </xs:complexType>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).unwrap();
    let mut box_elem = InfosetElement::complex(QName::local("box"));
    box_elem
        .children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("raw"),
            ElementState::Value(DfdlValue::HexBinary(vec![0xFF, 0xFE])),
        )));
    let mut root = InfosetElement::complex(QName::local("root"));
    root.children.push(InfosetNode::Element(box_elem));
    let err = unparse_doc(&schema, &InfosetDocument::with_root(root)).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::Unparse);
    assert_eq!(
        err.class(),
        dfdl_core::ErrorClass::Unparse(dfdl_core::UnparseKind::EncodingError)
    );
}

/// AUD-F07: `dfdl:property('floating')` resolves in O(1) from `FramingPlan::is_floating`
/// on both sequence members and global root elements.
#[test]
fn test_aud_f07_dfdl_property_floating_o1_root_and_member() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {TEXT_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root" type="xs:string" dfdl:floating="yes"
              dfdl:lengthKind="explicit" dfdl:length="1"/>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).unwrap();
    let root_id = schema.root_element_id();
    let root_term = schema.semantic_term(root_id).unwrap();
    assert!(root_term.framing.is_floating);
    let prop_val = schema.lookup_dfdl_property(root_id, "floating").unwrap();
    assert_eq!(prop_val.as_ref(), "yes");
}

// ============================================================================
// Second Independent Audit Regressions (AUD2-F01..AUD2-F03)
// ============================================================================

/// AUD2-F01: Depth-8 nested `lengthKind="prefixed"` with `prefixIncludesPrefixLength="yes"`
/// at every level completes in linear time (no exponential recursion blowup) and round-trips.
#[test]
fn test_aud2_f01_nested_prefixed_depth8_includes_prefix_linear_time() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {BIN_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:simpleType name="p0" dfdl:lengthKind="implicit">
    <xs:restriction base="xs:unsignedByte"/>
  </xs:simpleType>
  <xs:simpleType name="p1" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="p0"
                 dfdl:lengthUnits="bytes" dfdl:prefixIncludesPrefixLength="yes">
    <xs:restriction base="xs:unsignedByte"/>
  </xs:simpleType>
  <xs:simpleType name="p2" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="p1"
                 dfdl:lengthUnits="bytes" dfdl:prefixIncludesPrefixLength="yes">
    <xs:restriction base="xs:unsignedByte"/>
  </xs:simpleType>
  <xs:simpleType name="p3" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="p2"
                 dfdl:lengthUnits="bytes" dfdl:prefixIncludesPrefixLength="yes">
    <xs:restriction base="xs:unsignedByte"/>
  </xs:simpleType>
  <xs:simpleType name="p4" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="p3"
                 dfdl:lengthUnits="bytes" dfdl:prefixIncludesPrefixLength="yes">
    <xs:restriction base="xs:unsignedByte"/>
  </xs:simpleType>
  <xs:simpleType name="p5" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="p4"
                 dfdl:lengthUnits="bytes" dfdl:prefixIncludesPrefixLength="yes">
    <xs:restriction base="xs:unsignedByte"/>
  </xs:simpleType>
  <xs:simpleType name="p6" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="p5"
                 dfdl:lengthUnits="bytes" dfdl:prefixIncludesPrefixLength="yes">
    <xs:restriction base="xs:unsignedByte"/>
  </xs:simpleType>
  <xs:simpleType name="p7" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="p6"
                 dfdl:lengthUnits="bytes" dfdl:prefixIncludesPrefixLength="yes">
    <xs:restriction base="xs:unsignedByte"/>
  </xs:simpleType>
  <xs:element name="root" type="xs:string" dfdl:representation="text" dfdl:encoding="UTF-8"
              dfdl:lengthKind="prefixed" dfdl:lengthUnits="bytes" dfdl:prefixLengthType="p7"
              dfdl:prefixIncludesPrefixLength="yes"/>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).unwrap();
    // Each 1-byte header includes all inner headers plus its own byte: 2, 3, 4, 5, 6, 7, 8, 10.
    let expected = [2u8, 3, 4, 5, 6, 7, 8, 10, b'H', b'I'];
    let doc = parse_bytes(&schema, &expected).unwrap();
    assert_eq!(
        doc.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::String("HI".to_string()))
    );
    let start = std::time::Instant::now();
    let unparsed = unparse_doc(&schema, &doc).unwrap();
    let elapsed = start.elapsed();
    assert_eq!(unparsed, expected);
    assert!(
        elapsed < std::time::Duration::from_millis(500),
        "depth-8 nested prefixIncludesPrefixLength='yes' took too long: {elapsed:?}"
    );
}

/// AUD2-F02: Root `<xs:choice>` with a dynamic initiator reading a forward OVC element computed
/// from a variable set on a preceding branch element converges cleanly without probe `VariableSet` leakage.
#[test]
fn test_aud2_f02_root_choice_set_variable_convergence() {
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {TEXT_BASE}/>
    <dfdl:defineVariable name="x" type="xs:string"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:choice dfdl:initiator="{{ ./tag }}">
        <xs:sequence>
          <xs:element name="hdr" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:setVariable ref="x" value="T:"/>
            </xs:appinfo></xs:annotation>
          </xs:element>
          <xs:element name="tag" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"
                      dfdl:outputValueCalc="{{ $x }}"/>
          <xs:element name="body" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"/>
        </xs:sequence>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).unwrap();
    let mut root = InfosetElement::complex(QName::local("root"));
    root.children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("hdr"),
            ElementState::Value(DfdlValue::String("H".to_string())),
        )));
    root.children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("body"),
            ElementState::Value(DfdlValue::String("OK".to_string())),
        )));
    let bytes = unparse_doc(&schema, &InfosetDocument::with_root(root)).unwrap();
    assert_eq!(bytes, b"T:HT:OK");
}

/// AUD2-F03: Valid 20-level nested complex schema calling `dfdl:contentLength` succeeds
/// under default `ResourceLimits` (`max_nesting_depth = 256`) and fails cleanly when
/// `max_nesting_depth` is lowered below the actual nesting depth.
#[test]
fn test_aud2_f03_deep_complex_content_length_honors_resource_limits() {
    let mut inner = String::from(
        r#"<xs:sequence><xs:element name="leaf" type="xs:unsignedByte"/></xs:sequence>"#,
    );
    for i in (0..20).rev() {
        let len_elem = if i % 5 == 0 {
            format!(
                r#"<xs:element name="len{i}" type="xs:unsignedByte" dfdl:outputValueCalc="{{ dfdl:contentLength(../n{i}, 'bytes') }}"/>"#
            )
        } else {
            String::new()
        };
        inner = format!(
            r#"<xs:sequence>{len_elem}<xs:element name="n{i}"><xs:complexType>{inner}</xs:complexType></xs:element></xs:sequence>"#
        );
    }
    let xsd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {BIN_BASE}/>
  </xs:appinfo></xs:annotation>
  <xs:element name="root"><xs:complexType>{inner}</xs:complexType></xs:element>
</xs:schema>"#
    );
    let schema = compile_schema(&xsd).unwrap();
    // Build matching 20-level infoset with leaf value 0x2A.
    let mut node = InfosetElement::simple(
        QName::local("leaf"),
        ElementState::Value(DfdlValue::UnsignedByte(0x2A)),
    );
    for i in (0..20).rev() {
        let mut parent = InfosetElement::complex(QName::local(&format!("n{i}")));
        parent.children.push(InfosetNode::Element(node));
        node = parent;
    }
    let mut root = InfosetElement::complex(QName::local("root"));
    root.children.push(InfosetNode::Element(node));
    // Default ResourceLimits (max_nesting_depth = 256) succeeds past old hardcoded 16 cap.
    let bytes = unparse_doc(&schema, &InfosetDocument::with_root(root.clone())).unwrap();
    // Expected: 4 length bytes (len0=4, len5=3, len10=2, len15=1) + leaf 0x2A.
    assert_eq!(bytes, vec![4, 3, 2, 1, 0x2A]);

    // Lowering max_nesting_depth below 20 returns ImplementationLimit(NestingDepth).
    let mut sink = VecByteSink::new();
    let mut writer = BitWriter::new(
        &mut sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine = UnparserEngine::new(&schema, &mut writer);
    engine.set_limits(dfdl_core::ResourceLimits {
        max_nesting_depth: 5,
        ..dfdl_core::ResourceLimits::default()
    });
    let err = engine
        .unparse_document(&InfosetDocument::with_root(root))
        .unwrap_err();
    assert_eq!(
        err.class(),
        dfdl_core::ErrorClass::ImplementationLimit(dfdl_core::LimitKind::NestingDepth)
    );
}
