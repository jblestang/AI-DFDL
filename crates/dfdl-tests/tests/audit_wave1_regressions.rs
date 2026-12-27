//! Regression tests for Wave 1 audit remediations (`AUD-C01`, `AUD-C03`, `AUD-C04`,
//! `AUD-H06`, `AUD-H07`, `AUD-H08`, `AUD-H15`, `AUD-M05`).

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use dfdl_core::error::DFDLErrorKind;
use dfdl_core::expr::parse_expr;
use dfdl_core::infoset::events::{InfosetEvent, InfosetEventSink};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetBuilder, InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::limits::ResourceLimits;
use dfdl_core::types::{InfosetPath, QName};
use dfdl_expression::context::ExprContext;
use dfdl_expression::eval_expr;
use dfdl_parser::ParserEngine;
use dfdl_schema::SchemaCompiler;
use dfdl_unparser::UnparserEngine;

const BASE_FMT: &str = r#"
  representation="binary"
  byteOrder="bigEndian"
  bitOrder="mostSignificantBitFirst"
  encoding="UTF-8"
  encodingErrorPolicy="error"
  alignment="1"
  alignmentUnits="bits"
  fillByte="%#r00;"
  leadingSkip="0"
  trailingSkip="0"
  initiator=""
  terminator=""
  initiatedContent="no"
  sequenceKind="ordered"
  separator=""
  separatorPosition="infix"
  separatorSuppressionPolicy="anyEmpty"
  occursCountKind="implicit"
  binaryNumberRep="binary"
  binaryNumberCheckPolicy="strict"
  binaryFloatRep="ieee"
  binaryBooleanTrueRep=""
  binaryBooleanFalseRep="0"
  textTrimKind="none"
  textPadKind="none"
  truncateSpecifiedLengthString="no"
  ignoreCase="no"
  lengthUnits="bytes"
  prefixIncludesPrefixLength="no"
  floating="no"
"#;

/// `AUD-C01`: 4-byte wire length `1_000_000_000` with binary `nilKind="literalCharacter"`
/// must fail immediately with `Parse` instead of allocating gigabytes.
#[test]
fn test_aud_c01_binary_nil_literal_char_no_oom() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="root" dfdl:lengthKind="implicit">
            <xs:complexType>
              <xs:sequence>
                <xs:element name="len" type="xs:unsignedInt" dfdl:lengthKind="implicit"/>
                <xs:element name="val" type="xs:hexBinary" nillable="true"
                            dfdl:nilKind="literalCharacter" dfdl:nilValue="%#r00;"
                            dfdl:nilValueDelimiterPolicy="none"
                            dfdl:lengthKind="explicit" dfdl:length="{{ ../len }}"
                            dfdl:lengthUnits="bytes"/>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::new().compile_str(&xsd).unwrap();
    // 4-byte BE len = 1_000_000_000, zero payload bytes.
    let input = [0x3Bu8, 0x9A, 0xCA, 0x00];
    let mut src = SliceByteSource::new(&input);
    let mut reader = BitReader::new(
        &mut src,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine = ParserEngine::new(&schema, &mut reader);
    let err = engine.parse_document().unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::Parse);

    // Valid small repeated nil payload still matches cleanly.
    let ok_input = [0x00u8, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00];
    let mut src2 = SliceByteSource::new(&ok_input);
    let mut reader2 = BitReader::new(
        &mut src2,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine2 = ParserEngine::new(&schema, &mut reader2);
    let doc = engine2.parse_document().unwrap();
    let root = doc.root.as_ref().unwrap();
    let InfosetNode::Element(val_el) = &root.children[1];
    assert_eq!(val_el.state, ElementState::Nil);
}

/// `AUD-C03`: Fixed-width prefixed complex element inside a parent sequence must reset
/// `child_cursor` on direct emit instead of skipping its first child.
#[test]
fn test_aud_c03_prefixed_complex_direct_emit_child_cursor() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="root" dfdl:lengthKind="implicit">
            <xs:complexType>
              <xs:sequence>
                <xs:element name="pkt" dfdl:lengthKind="prefixed"
                            dfdl:prefixLengthType="xs:unsignedByte"
                            dfdl:lengthUnits="bytes">
                  <xs:complexType>
                    <xs:sequence>
                      <xs:element name="a" type="xs:unsignedByte" dfdl:lengthKind="implicit"/>
                      <xs:element name="b" type="xs:unsignedByte" dfdl:lengthKind="implicit"/>
                    </xs:sequence>
                  </xs:complexType>
                </xs:element>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
    let input = [0x02u8, 0x01, 0x02];
    let mut src = SliceByteSource::new(&input);
    let mut reader = BitReader::new(
        &mut src,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&schema, &mut reader);
    let doc = parser.parse_document().unwrap();

    let sink = VecByteSink::new();
    let mut writer = BitWriter::new(
        sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser = UnparserEngine::new(&schema, &mut writer);
    unparser.unparse_document(&doc).unwrap();
    writer.flush().unwrap();
    assert_eq!(writer.into_sink().into_vec(), input);
}

/// `AUD-C04`: Nested `lengthKind="prefixed"` complex elements must include inner prefix
/// header bytes in outer prefix length and must not panic on `prefix.rs:486`.
#[test]
fn test_aud_c04_nested_prefixed_complex_wire_bounds() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="outer" dfdl:lengthKind="prefixed"
                      dfdl:prefixLengthType="xs:unsignedByte"
                      dfdl:lengthUnits="bytes">
            <xs:complexType>
              <xs:sequence>
                <xs:element name="inner" dfdl:lengthKind="prefixed"
                            dfdl:prefixLengthType="xs:unsignedByte"
                            dfdl:lengthUnits="bytes">
                  <xs:complexType>
                    <xs:sequence>
                      <xs:element name="a" type="xs:unsignedByte" dfdl:lengthKind="implicit"/>
                    </xs:sequence>
                  </xs:complexType>
                </xs:element>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
    let input = [0x02u8, 0x01, 0x2A];
    let mut src = SliceByteSource::new(&input);
    let mut reader = BitReader::new(
        &mut src,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&schema, &mut reader);
    let doc = parser.parse_document().unwrap();

    let sink = VecByteSink::new();
    let mut writer = BitWriter::new(
        sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser = UnparserEngine::new(&schema, &mut writer);
    unparser.unparse_document(&doc).unwrap();
    writer.flush().unwrap();
    assert_eq!(writer.into_sink().into_vec(), input);
}

/// `AUD-H15`: `InfosetBuilder` rejects second root, preserves `total_nodes` on mismatched
/// `end_element`, and avoids debug panics.
#[test]
fn test_aud_h15_infoset_builder_balance_and_second_root() {
    let mut b = InfosetBuilder::new();
    let r1 = QName::local("r1");
    let r2 = QName::local("r2");
    b.push_event(InfosetEvent::StartElement {
        name: r1.clone(),
        is_nil: false,
    })
    .unwrap();
    b.end_element(&r1).unwrap();
    let err = b
        .push_event(InfosetEvent::StartElement {
            name: r2,
            is_nil: false,
        })
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::Parse);

    let mut b2 = InfosetBuilder::new();
    let root = QName::local("root");
    let child = QName::local("child");
    let wrong = QName::local("wrong");
    b2.push_event(InfosetEvent::StartElement {
        name: root.clone(),
        is_nil: false,
    })
    .unwrap();
    b2.push_event(InfosetEvent::StartElement {
        name: child.clone(),
        is_nil: false,
    })
    .unwrap();
    assert_eq!(
        b2.end_element(&wrong).unwrap_err().kind,
        DFDLErrorKind::Parse
    );
    b2.end_element(&child).unwrap();
    b2.end_element(&root).unwrap();
    assert_eq!(b2.build().unwrap().total_nodes, 2);
}

/// `AUD-H06`: `fn:concat` output cap and large `find_elements_sequence` scans charge work
/// and return fatal `ImplementationLimit`.
#[test]
fn test_aud_h06_concat_cap_and_sequence_scan_work() {
    let root_path = InfosetPath::parse("/root");
    let mut ctx = ExprContext::new(None, &root_path, &[]).with_max_work(10_000);
    // Single 9 MiB string + itself exceeds 16 MiB `fn:concat` ceiling.
    let big = "a".repeat(9 * 1024 * 1024);
    let ast = dfdl_core::expr::ExprAst::FnCall {
        name: QName::with_namespace(
            "http://www.w3.org/2005/xpath-functions",
            "concat",
            Some("fn"),
        ),
        args: vec![
            dfdl_core::expr::ExprAst::Literal(DfdlValue::String(big.clone())),
            dfdl_core::expr::ExprAst::Literal(DfdlValue::String(big)),
        ],
    };
    assert_eq!(
        eval_expr(&ast, &mut ctx).unwrap_err().kind,
        DFDLErrorKind::ImplementationLimit
    );

    // 256 child elements scanned with `max_work = 2` hits `ImplementationLimit`.
    let mut root_el = InfosetElement::simple(QName::local("root"), ElementState::NoValue);
    for _ in 0..256 {
        root_el
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("item"),
                ElementState::Value(DfdlValue::Int(1)),
            )));
    }
    let doc = InfosetDocument::with_root(root_el);
    let scan_ctx = ExprContext::new(Some(&doc), &root_path, &[]).with_max_work(2);
    let items_path = InfosetPath::parse("/root/item");
    assert_eq!(
        scan_ctx
            .find_elements_sequence(&items_path)
            .unwrap_err()
            .kind,
        DFDLErrorKind::ImplementationLimit
    );
}

/// `AUD-H07`: External variable overrides propagate lazily to dependent `defineVariable`
/// defaults, and un-defaulted `external="true"` variables referenced by defaults compile cleanly.
#[test]
fn test_aud_h07_lazy_variable_defaults_with_external() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineVariable name="ext" type="xs:int" external="true" defaultValue="10"/>
            <dfdl:defineVariable name="derived" type="xs:int" defaultValue="{{ $ext * 2 }}"/>
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="root" type="xs:int" dfdl:inputValueCalc="{{ $derived }}"/>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::new().compile_str(&xsd).unwrap();
    let input = [];
    let mut src = SliceByteSource::new(&input);
    let mut reader = BitReader::new(
        &mut src,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&schema, &mut reader);
    parser
        .variable_map_mut()
        .set_external_variable("ext", "50")
        .unwrap();
    let doc = parser.parse_document().unwrap();
    assert_eq!(
        doc.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::Int(100))
    );

    // Un-defaulted external variable referenced by derived default.
    let xsd_undef = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineVariable name="ext" type="xs:int" external="true"/>
            <dfdl:defineVariable name="derived" type="xs:int" defaultValue="{{ $ext + 5 }}"/>
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="root" type="xs:int" dfdl:inputValueCalc="{{ $derived }}"/>
        </xs:schema>"#
    );
    let schema2 = SchemaCompiler::new().compile_str(&xsd_undef).unwrap();
    let mut src2 = SliceByteSource::new(&input);
    let mut reader2 = BitReader::new(
        &mut src2,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser2 = ParserEngine::new(&schema2, &mut reader2);
    parser2
        .variable_map_mut()
        .set_external_variable("ext", "7")
        .unwrap();
    let doc2 = parser2.parse_document().unwrap();
    assert_eq!(
        doc2.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::Int(12))
    );
}

/// `AUD-M05`: Fatal `ImplementationLimit` inside `<dfdl:assert message="{ ... }"/>`
/// must propagate instead of downgrading to `Validation` or `Parse`.
#[test]
fn test_aud_m05_fatal_error_in_assert_message_propagates() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:fn="http://www.w3.org/2005/xpath-functions">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="root" type="xs:unsignedByte" dfdl:lengthKind="implicit">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:assert test="{{ fn:false() }}" failureType="recoverableError"
                           message="{{ fn:concat('a', 'b', 'c', 'd', 'e') }}"/>
            </xs:appinfo></xs:annotation>
          </xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::new().compile_str(&xsd).unwrap();
    let input = [0x01u8];
    let mut src = SliceByteSource::new(&input);
    let mut reader = BitReader::new(
        &mut src,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&schema, &mut reader).with_limits(ResourceLimits {
        max_expression_work: 5,
        ..ResourceLimits::default()
    });
    let err = parser.parse_document().unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::ImplementationLimit);
}

/// `AUD-H08`: Unparser measurement sub-engine enforces caller `max_nesting_depth`.
#[test]
fn test_aud_h08_measure_respects_nesting_depth_limit() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="root" dfdl:lengthKind="implicit">
            <xs:complexType>
              <xs:sequence>
                <xs:element name="len" type="xs:unsignedByte" dfdl:lengthKind="implicit"
                            dfdl:outputValueCalc="{{ dfdl:valueLength(../body, 'bytes') }}"/>
                <xs:element name="body" dfdl:lengthKind="implicit">
                  <xs:complexType>
                    <xs:sequence>
                      <xs:element name="x" type="xs:string" dfdl:representation="text" dfdl:lengthKind="delimited" dfdl:alignmentUnits="bytes" dfdl:outputNewLine="%LF;"/>
                    </xs:sequence>
                  </xs:complexType>
                </xs:element>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
    let mut root = InfosetElement::simple(QName::local("root"), ElementState::NoValue);
    root.children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("len"),
            ElementState::Value(DfdlValue::UnsignedByte(0)),
        )));
    let mut body = InfosetElement::simple(QName::local("body"), ElementState::NoValue);
    body.children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("x"),
            ElementState::Value(DfdlValue::String(String::from("hi"))),
        )));
    root.children.push(InfosetNode::Element(body));
    let doc = InfosetDocument::with_root(root);

    let sink = VecByteSink::new();
    let _writer = BitWriter::new(
        sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Invoke `UNPARSER_CONTENT_MEASURER` directly at depth == `max_nesting_depth` (2) so it
    // deterministically enters `measure_element_content_core` and enforces `limits.max_nesting_depth`.
    let InfosetNode::Element(body_el) = &doc.root.as_ref().unwrap().children[1];
    let req = dfdl_expression::context::MeasurementRequest {
        schema: &schema,
        doc: Some(&doc),
        elem: body_el,
        path: &InfosetPath::parse("/root/body"),
        vmap: None,
        cache: None,
        include_element_unused: false,
        start_bit_offset: 0,
        occurs_index: 1,
        in_array_context: false,
        ovc_values: None,
        unparsed_start_bits: None,
        in_scope_namespaces: &[],
        function_registry: None,
        layer_registry: None,
        limits: Some(ResourceLimits {
            max_nesting_depth: 2,
            ..ResourceLimits::default()
        }),
        nesting_depth: 2,
        active_measure: None,
    };
    let err = dfdl_expression::context::ContentLengthMeasurer::measure_element_content_bits(
        &dfdl_unparser::UNPARSER_CONTENT_MEASURER,
        &req,
    )
    .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::ImplementationLimit);
    let _ = parse_expr("1 + 1");
}
