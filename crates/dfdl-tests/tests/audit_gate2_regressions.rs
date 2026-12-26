//! Gate 2 audit remediation regression tests covering:
//! `AUD-H04`, `AUD-H05`, `AUD-M06`, `AUD-M07`, `AUD-H06`, `AUD-M01`, `AUD-M03`, `AUD-L01`,
//! `AUD-H07`, `AUD-M08`, `AUD-H08`, `AUD-H10`, `AUD-H11`.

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
use dfdl_core::infoset::InfosetArena;
use dfdl_core::io::{BitOrder, BitReader, BitWriter, ByteOrder, SliceByteSource, VecByteSink};
use dfdl_core::limits::ResourceLimits;
use dfdl_core::types::QName;
use dfdl_jit::{HybridRuntime, JitCompiler};
use dfdl_parser::ParserEngine;
use dfdl_schema::resolver::MapResolver;
use dfdl_schema::SchemaCompiler;
use dfdl_sir::semantic::{analyze_capability, BackendProfile, CapabilityStatus};
use dfdl_unparser::UnparserEngine;
use dfdl_validator::{PortableValidator, ValidatorConfig, ValidatorPlan};
use dfdl_xml::limits::XmlReaderLimits;
use dfdl_xml::XmlReader;

/// Shared strict-compatible text base format for concise inline test schemas.
const TEXT_BASE_FMT: &str = r#"representation="text" encoding="US-ASCII" encodingErrorPolicy="error" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" floating="no" initiator="" terminator="" separator="" initiatedContent="no" sequenceKind="ordered" lengthKind="delimited" textPadKind="none" textTrimKind="none" textStringJustification="left" truncateSpecifiedLengthString="no" ignoreCase="no" outputNewLine="%LF;" emptyValueDelimiterPolicy="both" escapeSchemeRef="" separatorPosition="infix" separatorSuppressionPolicy="trailingEmpty" documentFinalTerminatorCanBeMissing="yes" fillByte="%#r20;""#;

/// Shared strict-compatible binary base format for concise inline test schemas.
const BIN_BASE_FMT: &str = r#"representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" floating="no" initiator="" terminator="" separator="" initiatedContent="no" sequenceKind="ordered" lengthKind="implicit" lengthUnits="bytes" encoding="ISO-8859-1" encodingErrorPolicy="error" fillByte="%#r00;" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" binaryBooleanTrueRep="" binaryBooleanFalseRep="0""#;

/// Helper returning child `InfosetElement` at index `idx`.
fn child_elem(elem: &InfosetElement, idx: usize) -> &InfosetElement {
    let InfosetNode::Element(e) = &elem.children[idx];
    e
}

/// `AUD-H04`: JIT accepts byte-transparent `ISO-8859-1` fixed strings under both
/// `encodingErrorPolicy="error"` and `"replace"`, while rejecting `UTF-8` and `US-ASCII`.
#[test]
fn test_aud_h04_jit_text_encoding_restrictions() {
    for (enc, policy, expect_ok) in [
        ("ISO-8859-1", "error", true),
        ("ISO-8859-1", "replace", true),
        ("UTF-8", "replace", false),
        ("US-ASCII", "replace", false),
    ] {
        let xsd = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                          xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
              <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                           alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                           floating="no" initiator="" terminator="" separator="" initiatedContent="no"
                           sequenceKind="ordered" lengthKind="implicit" lengthUnits="bytes"
                           encoding="{enc}" encodingErrorPolicy="{policy}" fillByte="%#r00;"
                           binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee"
                           binaryBooleanTrueRep="" binaryBooleanFalseRep="0"/>
              <xs:element name="r"><xs:complexType><xs:sequence>
                <xs:element name="s" type="xs:string" dfdl:representation="text" dfdl:lengthKind="explicit" dfdl:length="4"/>
              </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#
        );
        let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
        let res = JitCompiler::compile(&schema, None);
        assert_eq!(
            res.is_ok(),
            expect_ok,
            "encoding={enc}, policy={policy}, got {:?}",
            res.err()
        );
    }
}

/// `AUD-H05`: JIT direct-dispatch choice without an initiator must NOT overwrite byte 0
/// (`leadingSkip` fill byte), while a direct-dispatch branch WITH a 1-byte initiator emits it.
#[test]
fn test_aud_h05_jit_choice_writes_tag_byte_contract() {
    // Branch with leadingSkip="1" and NO initiator: byte 0 must stay fillByte (0xAA).
    let xsd_no_init = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
          <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                       alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                       floating="no" initiator="" terminator="" separator="" initiatedContent="no"
                       sequenceKind="ordered" lengthKind="implicit" lengthUnits="bytes"
                       encoding="ISO-8859-1" encodingErrorPolicy="error" fillByte="%#rAA;"
                       binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee"
                       binaryBooleanTrueRep="" binaryBooleanFalseRep="0"/>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
              <xs:element name="a" dfdl:choiceBranchKey="170">
                <xs:complexType><xs:sequence>
                  <xs:element name="v" type="xs:unsignedByte" dfdl:leadingSkip="1"/>
                </xs:sequence></xs:complexType>
              </xs:element>
              <xs:element name="b" dfdl:choiceBranchKey="171">
                <xs:complexType><xs:sequence>
                  <xs:element name="w" type="xs:unsignedShort" dfdl:leadingSkip="1"/>
                </xs:sequence></xs:complexType>
              </xs:element>
            </xs:choice>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(xsd_no_init).unwrap();
    let dec = JitCompiler::compile(&schema, None).unwrap();
    assert!(
        !dec.layout().choice_branches[0].writes_tag_byte,
        "direct-dispatch branch without initiator must not overwrite byte 0"
    );

    // Branch WITH a 1-byte static initiator matching choiceBranchKey ('T' = 84).
    let xsd_init = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
          <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                       alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                       floating="no" initiator="" terminator="" separator="" initiatedContent="no"
                       sequenceKind="ordered" lengthKind="implicit" lengthUnits="bytes"
                       encoding="ISO-8859-1" encodingErrorPolicy="error" fillByte="X"
                       binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee"
                       binaryBooleanTrueRep="" binaryBooleanFalseRep="0"/>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
              <xs:element name="t" dfdl:choiceBranchKey="84" dfdl:initiator="T">
                <xs:complexType><xs:sequence>
                  <xs:element name="v" type="xs:unsignedByte"/>
                </xs:sequence></xs:complexType>
              </xs:element>
            </xs:choice>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#;
    let sch_init = SchemaCompiler::compat().compile_str(xsd_init).unwrap();
    let dec_init = JitCompiler::compile(&sch_init, None).unwrap();
    assert!(
        dec_init.layout().choice_branches[0].writes_tag_byte,
        "branch with 1-byte static initiator matching key must emit tag byte"
    );
}

/// `AUD-M06`: Arena parser enforces `max_infoset_nodes` and unparser handles
/// `ArenaElementState::Empty` on fixed ASCII strings cleanly.
#[test]
fn test_aud_m06_arena_limits_and_empty_ascii() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                       alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                       floating="no" initiator="" terminator="" separator="" initiatedContent="no"
                       sequenceKind="ordered" lengthKind="implicit" lengthUnits="bytes"
                       encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r20;"
                       binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee"
                       binaryBooleanTrueRep="" binaryBooleanFalseRep="0"/>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="a" type="xs:unsignedByte"/>
            <xs:element name="b" type="xs:string" dfdl:representation="text" dfdl:lengthKind="explicit" dfdl:length="4"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(xsd).unwrap();

    // Tight max_infoset_nodes=1 must fail arena parsing with ImplementationLimit.
    let mut reader = BitReader::new(
        SliceByteSource::new(b"\x05abcd"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&schema, &mut reader);
    let limits = ResourceLimits {
        max_infoset_nodes: 1,
        ..ResourceLimits::default()
    };
    parser.set_limits(limits);
    let mut arena = InfosetArena::new();
    let err = parser.parse_into_arena(&mut arena).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::ImplementationLimit);

    // Arena unparse with empty string element must emit 4 fill bytes cleanly.
    let mut root = InfosetElement::complex(QName::local("r"));
    root.children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::Value(DfdlValue::UnsignedByte(7)),
        )));
    root.children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("b"),
            ElementState::Empty,
        )));
    let doc = InfosetDocument::with_root(root);
    let unp_arena = InfosetArena::from_document(&doc).unwrap();
    let mut sink = VecByteSink::new();
    let mut writer = BitWriter::new(
        &mut sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&schema, &mut writer)
        .unparse_arena(&unp_arena)
        .unwrap();
    writer.flush().unwrap();
    assert_eq!(sink.as_slice(), b"\x07    ");
}

/// `AUD-M07`: Hybrid JIT enforces runtime `max_hex_binary_length_in_bytes` on choice-branch
/// fields and fails closed when a choice has any ineligible branch.
#[test]
fn test_aud_m07_jit_hybrid_choice_limits_and_fail_closed() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
          <dfdl:format {BIN_BASE_FMT}/>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:choice dfdl:choiceDispatchKey="{{ xs:string(dfdlx:lookAhead(0, 8)) }}">
              <xs:element name="ok_br" dfdl:choiceBranchKey="1">
                <xs:complexType><xs:sequence>
                  <xs:element name="tag" type="xs:unsignedByte"/>
                  <xs:element name="payload" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="8"/>
                </xs:sequence></xs:complexType>
              </xs:element>
            </xs:choice>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat()
        .with_max_hex_binary_length_in_bytes(Some(4))
        .compile_str(&xsd)
        .unwrap();
    let engine = HybridRuntime::new(&schema);
    let err = engine
        .parse_document(&[1, 0, 1, 2, 3, 4, 5, 6, 7])
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::Parse);
    assert!(
        err.message
            .as_str()
            .contains("exceeds maximum allowed length"),
        "expected hexBinary limit diagnostic from fallback parser, got {err:?}"
    );

    // Partially-eligible choice must fail closed in capability analysis.
    let partial_xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
          <dfdl:format {BIN_BASE_FMT}/>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:choice dfdl:choiceDispatchKey="{{ xs:string(dfdlx:lookAhead(0, 8)) }}">
              <xs:element name="good" dfdl:choiceBranchKey="1">
                <xs:complexType><xs:sequence>
                  <xs:element name="t" type="xs:unsignedByte"/>
                </xs:sequence></xs:complexType>
              </xs:element>
              <xs:element name="bad" dfdl:choiceBranchKey="2">
                <xs:complexType><xs:sequence>
                  <xs:element name="t" type="xs:unsignedByte">
                    <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                      <dfdl:assert test="{{ . eq 2 }}"/>
                    </xs:appinfo></xs:annotation>
                  </xs:element>
                </xs:sequence></xs:complexType>
              </xs:element>
            </xs:choice>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let p_sch = SchemaCompiler::compat().compile_str(&partial_xsd).unwrap();
    let root_id = p_sch.root_element_id();
    let rep = analyze_capability(&p_sch, root_id, BackendProfile::NativeJitDecoder);
    assert_eq!(rep.status, CapabilityStatus::Unsupported);
    assert!(rep.guards.is_empty());
}

/// `AUD-H06`: Nested `dfdl:defineEscapeScheme`, invalid `dfdl:property` inside `dfdl:escapeScheme`,
/// `xs:complexType` annotations under `StrictDfdl10`, and illegal top-level `dfdl:*` raise SDEs.
#[test]
fn test_aud_h06_schema_annotation_placement_sdes() {
    let cases = [
        // Nested defineEscapeScheme.
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
              <dfdl:format {TEXT_BASE_FMT}/>
              <dfdl:defineEscapeScheme name="outer">
                <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="/" escapeEscapeCharacter="">
                  <dfdl:defineEscapeScheme name="inner"/>
                </dfdl:escapeScheme>
              </dfdl:defineEscapeScheme>
              <xs:element name="r" type="xs:string"/>
            </xs:schema>"#
        ),
        // Invalid dfdl:property child inside escapeScheme.
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
              <dfdl:format {TEXT_BASE_FMT}/>
              <dfdl:defineEscapeScheme name="bad">
                <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="/">
                  <dfdl:property name="byteOrder">bigEndian</dfdl:property>
                </dfdl:escapeScheme>
              </dfdl:defineEscapeScheme>
              <xs:element name="r" type="xs:string"/>
            </xs:schema>"#
        ),
        // DFDL annotation on xs:complexType under StrictDfdl10.
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
              <dfdl:format {TEXT_BASE_FMT}/>
              <xs:element name="r"><xs:complexType>
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                  <dfdl:assert test="{{ fn:true() }}"/>
                </xs:appinfo></xs:annotation>
                <xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence>
              </xs:complexType></xs:element>
            </xs:schema>"#
        ),
        // Illegal top-level dfdl:assert directly under xs:schema.
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
              <dfdl:format {TEXT_BASE_FMT}/>
              <dfdl:assert test="{{ fn:true() }}"/>
              <xs:element name="r" type="xs:string"/>
            </xs:schema>"#
        ),
    ];

    for (idx, xsd) in cases.iter().enumerate() {
        let err = SchemaCompiler::new().compile_str(xsd).unwrap_err();
        assert_eq!(
            err.kind,
            DFDLErrorKind::SchemaDefinition,
            "case {idx} expected SDE, got {err:?}"
        );
    }
}

/// `AUD-M01`: Imported `xs:simpleType` keeps its explicit properties over the enclosing
/// schema's `global_format` without losing inherited defaults.
#[test]
fn test_aud_m01_imported_simple_type_precedence() {
    let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      targetNamespace="urn:sub">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" encodingErrorPolicy="error"
                         byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1"
                         alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" floating="no"
                         initiator="" terminator="B" separator="" initiatedContent="no"
                         sequenceKind="ordered" lengthKind="delimited" textPadKind="none"
                         textTrimKind="none" textStringJustification="left"
                         truncateSpecifiedLengthString="no" ignoreCase="no" outputNewLine="%LF;"
                         emptyValueDelimiterPolicy="both" escapeSchemeRef=""
                         separatorPosition="infix" separatorSuppressionPolicy="trailingEmpty"
                         documentFinalTerminatorCanBeMissing="yes" fillByte="%#r20;"/>
          </xs:appinfo></xs:annotation>
          <xs:simpleType name="MyTok" dfdl:terminator="E">
            <xs:restriction base="xs:string"/>
          </xs:simpleType>
        </xs:schema>"#;
    let main_xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:sub="urn:sub">
          <xs:import namespace="urn:sub" schemaLocation="sub.xsd"/>
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {TEXT_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r" type="sub:MyTok"/>
        </xs:schema>"#
    );
    let mut resolver = MapResolver::new();
    resolver.add("sub.xsd", imported);
    let schema = SchemaCompiler::compat()
        .compile_str_with_resolver(&main_xsd, resolver)
        .unwrap();
    let mut reader = BitReader::new(
        SliceByteSource::new(b"hiE"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc = ParserEngine::new(&schema, &mut reader)
        .parse_document()
        .unwrap();
    assert_eq!(
        doc.root.unwrap().state,
        ElementState::Value(DfdlValue::String("hi".into()))
    );
}

/// `AUD-M03`: `StrictDfdl10` does not require `binaryNumberCheckPolicy` for binary integer rep,
/// and skips required sequence properties on `hiddenGroupRef` sequences.
#[test]
fn test_aud_m03_strict_required_props_scoping() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                     alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                     floating="no" initiator="" terminator="" separator=""
                     initiatedContent="no" sequenceKind="ordered" lengthKind="implicit"
                     lengthUnits="bytes" encoding="US-ASCII" encodingErrorPolicy="error"
                     fillByte="%#r00;" binaryNumberRep="binary"/>
      </xs:appinfo></xs:annotation>
      <xs:group name="hg">
        <xs:sequence>
          <xs:element name="h" type="xs:unsignedByte" dfdl:outputValueCalc="{ 0 }"/>
        </xs:sequence>
      </xs:group>
      <xs:element name="r"><xs:complexType><xs:sequence>
        <xs:sequence dfdl:hiddenGroupRef="hg"/>
        <xs:element name="v" type="xs:int"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = SchemaCompiler::new().compile_str(xsd).unwrap();
    let root = schema.semantic_term(schema.root_element_id()).unwrap();
    assert_eq!(root.name.local_name.as_str(), "r");
}

/// `AUD-L01`: Malformed schema XML produces `DFDLErrorKind::SchemaDefinition`, never `Parse`.
#[test]
fn test_aud_l01_malformed_schema_xml_is_sde() {
    let bad_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r""#;
    let err = SchemaCompiler::compat().compile_str(bad_xml).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
}

/// `AUD-H07`: `EscapeCharacterPolicy::All` escapes multi-character active delimiters cleanly
/// on parse and unparse round-trip.
#[test]
fn test_aud_h07_escape_character_policy_all_multichar_delim() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineEscapeScheme name="esc">
              <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="/"
                                 escapeEscapeCharacter="" extraEscapedCharacters=""
                                 escapeCharacterPolicy="all" generateEscapeBlock="whenNeeded"/>
            </dfdl:defineEscapeScheme>
            <dfdl:format representation="text" encoding="US-ASCII" encodingErrorPolicy="error"
                         byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1"
                         alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" floating="no"
                         initiator="" terminator="" separator="" initiatedContent="no"
                         sequenceKind="ordered" lengthKind="delimited" textPadKind="none"
                         textTrimKind="none" textStringJustification="left"
                         truncateSpecifiedLengthString="no" ignoreCase="no" outputNewLine="%LF;"
                         emptyValueDelimiterPolicy="both" escapeSchemeRef="esc"
                         separatorPosition="infix" separatorSuppressionPolicy="trailingEmpty"
                         documentFinalTerminatorCanBeMissing="yes" fillByte="%#r20;"/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType><xs:sequence dfdl:separator="::">
            <xs:element name="a" type="xs:string"/>
            <xs:element name="b" type="xs:string"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(xsd).unwrap();
    let input = b"one/::two::three";
    let mut reader = BitReader::new(
        SliceByteSource::new(input),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc = ParserEngine::new(&schema, &mut reader)
        .parse_document()
        .unwrap();
    let root = doc.root.as_ref().unwrap();
    assert_eq!(
        child_elem(root, 0).state,
        ElementState::Value(DfdlValue::String("one::two".into()))
    );
    assert_eq!(
        child_elem(root, 1).state,
        ElementState::Value(DfdlValue::String("three".into()))
    );

    let mut sink = VecByteSink::new();
    let mut writer = BitWriter::new(
        &mut sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&schema, &mut writer)
        .unparse_document(&doc)
        .unwrap();
    writer.flush().unwrap();
    assert_eq!(sink.as_slice(), input);
}

/// `AUD-M08`: Large literal XML text and attribute values (>64 KiB) containing `&amp;` do not
/// falsely trigger `max_entity_expansion_bytes`, while excessive entity expansions still fail.
#[test]
fn test_aud_m08_xml_entity_expansion_limit_separate_from_literals() {
    let limits = XmlReaderLimits {
        max_entity_expansion_bytes: 64,
        ..XmlReaderLimits::default()
    };

    let attr_pad = "a".repeat(2_000);
    let text_pad = "b".repeat(70_000);
    let ok_xml = format!(r#"<r attr="{attr_pad}&amp;end">{text_pad}&amp;tail</r>"#);
    let mut reader = XmlReader::with_limits(&ok_xml, limits);
    let mut saw_text = false;
    while let Some(ev) = reader.next_event().unwrap() {
        if let dfdl_xml::XmlEvent::Text { content: t, .. } = ev {
            if t.len() > 70_000 && t.ends_with("&tail") {
                saw_text = true;
            }
        }
    }
    assert!(saw_text, "expected large literal text with &amp; to pass");

    let many_entities = "&amp;".repeat(80);
    let bad_xml = format!(r#"<r>{many_entities}</r>"#);
    let mut bad_reader = XmlReader::with_limits(&bad_xml, limits);
    let mut hit_limit = false;
    while let Some(ev) = bad_reader.next_event().transpose() {
        if let Err(e) = ev {
            assert_eq!(e.kind, dfdl_xml::XmlErrorKind::LimitExceeded);
            hit_limit = true;
            break;
        }
    }
    assert!(hit_limit, "expected entity expansion limit to trigger");
}

/// `AUD-H08`: A 1-bit signed binary integer with bit `1` decodes as `+1` across
/// general parser, arena parser, portable validator, and Cranelift JIT.
#[test]
fn test_aud_h08_one_bit_signed_parity_all_backends() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <dfdl:format {BIN_BASE_FMT}/>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="s1" type="xs:byte" dfdl:alignment="1" dfdl:alignmentUnits="bits" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="bits"/>
            <xs:element name="rest" type="xs:unsignedByte" dfdl:alignment="1" dfdl:alignmentUnits="bits" dfdl:lengthKind="explicit" dfdl:length="7" dfdl:lengthUnits="bits"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
    let wire = [0x80u8]; // s1 = 1, rest = 0

    // General parser.
    let mut reader = BitReader::new(
        SliceByteSource::new(&wire),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc = ParserEngine::new(&schema, &mut reader)
        .parse_document()
        .unwrap();
    assert_eq!(
        child_elem(doc.root.as_ref().unwrap(), 0).state,
        ElementState::Value(DfdlValue::Byte(1))
    );

    // Arena parser.
    let mut reader_a = BitReader::new(
        SliceByteSource::new(&wire),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut arena = InfosetArena::new();
    ParserEngine::new(&schema, &mut reader_a)
        .parse_into_arena(&mut arena)
        .unwrap();
    let arena_doc = arena.to_document().unwrap();
    assert_eq!(
        child_elem(arena_doc.root.as_ref().unwrap(), 0).state,
        ElementState::Value(DfdlValue::Byte(1))
    );

    // Portable validator.
    let plan = ValidatorPlan::compile(&schema).unwrap();
    let mut validator = PortableValidator::new(plan, ValidatorConfig::default());
    let outcome = validator.validate(&wire);
    assert!(
        outcome.is_valid,
        "validator rejected 1-bit signed +1: {outcome:?}"
    );

    // Cranelift JIT.
    let dec = JitCompiler::compile(&schema, None).unwrap();
    let mut dst = vec![0u8; dec.record_size()];
    assert_eq!(dec.decode(&wire, &mut dst).unwrap(), 1);
    assert_eq!(dec.get_value::<i8>(&dst, "s1"), Some(1));
}

/// `AUD-H10`: `binarySeconds` unparse with unzoned `xs:dateTime` respects `calendarTimeZone`
/// and truncates negative sub-second deltas toward zero (`diff_ms / 1000`).
#[test]
fn test_aud_h10_binary_seconds_timezone_and_truncation() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <dfdl:format {BIN_BASE_FMT}
                       binaryCalendarRep="binarySeconds"
                       binaryCalendarEpoch="1970-01-01T00:00:00+00:00"
                       calendarTimeZone="+02:00"/>
          <xs:element name="r" type="xs:dateTime" dfdl:lengthKind="explicit" dfdl:length="4"/>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();

    // Unzoned 1970-01-01T02:00:00 in +02:00 equals epoch 1970-01-01T00:00:00+00:00 -> 0 seconds.
    let root0 = InfosetElement::simple(
        QName::local("r"),
        ElementState::Value(DfdlValue::DateTime("1970-01-01T02:00:00".into())),
    );
    let doc0 = InfosetDocument::with_root(root0);
    let mut sink0 = VecByteSink::new();
    let mut w0 = BitWriter::new(
        &mut sink0,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&schema, &mut w0)
        .unparse_document(&doc0)
        .unwrap();
    w0.flush().unwrap();
    assert_eq!(sink0.as_slice(), 0i32.to_be_bytes());

    // Negative sub-second delta (-500ms) truncates toward zero to 0 seconds, not -1.
    let root_neg = InfosetElement::simple(
        QName::local("r"),
        ElementState::Value(DfdlValue::DateTime("1969-12-31T23:59:59.500Z".into())),
    );
    let doc_neg = InfosetDocument::with_root(root_neg);
    let mut sink_neg = VecByteSink::new();
    let mut w_neg = BitWriter::new(
        &mut sink_neg,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&schema, &mut w_neg)
        .unparse_document(&doc_neg)
        .unwrap();
    w_neg.flush().unwrap();
    assert_eq!(sink_neg.as_slice(), 0i32.to_be_bytes());
}

/// `AUD-H11`: `dfdl:valueLength` rounds explicit complex byte lengths identically on shortcut
/// and dynamic paths (12 bits of children inside a 2-byte explicit complex -> 2 bytes).
#[test]
fn test_aud_h11_explicit_complex_value_length_rounding() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <dfdl:format {BIN_BASE_FMT}/>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="box" dfdl:lengthKind="explicit" dfdl:length="2" dfdl:lengthUnits="bytes">
              <xs:complexType><xs:sequence>
                <xs:element name="a" type="xs:unsignedByte" dfdl:lengthKind="explicit" dfdl:length="8" dfdl:lengthUnits="bits"/>
                <xs:element name="b" type="xs:unsignedByte" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:lengthUnits="bits"/>
              </xs:sequence></xs:complexType>
            </xs:element>
            <xs:element name="vlen" type="xs:long" dfdl:inputValueCalc="{{ dfdl:valueLength(../box, 'bytes') }}"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
    let mut reader = BitReader::new(
        SliceByteSource::new(&[0x12, 0x30]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc = ParserEngine::new(&schema, &mut reader)
        .parse_document()
        .unwrap();
    assert_eq!(
        child_elem(doc.root.as_ref().unwrap(), 1).state,
        ElementState::Value(DfdlValue::Long(2))
    );
}
