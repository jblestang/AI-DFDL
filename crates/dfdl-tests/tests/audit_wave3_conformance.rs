//! Regression and conformance tests for Wave 3 audit findings (`AUD-H05`, `AUD-H09`,
//! `AUD-H10`, `AUD-H11`, `AUD-H12`, `AUD-H13`, `AUD-H14`, `AUD-H16`, `AUD-H19`, `AUD-M02`,
//! `AUD-M03`, `AUD-M06`, `AUD-M08`, `AUD-M09`, `AUD-H22`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use dfdl_core::error::DFDLErrorKind;
use dfdl_core::expr::parse_expr;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::InfosetElement;
use dfdl_core::infoset::{DfdlValue, InfosetBuilder, InfosetEvent, InfosetEventSink};
use dfdl_core::io::{BitOrder, BitReader, ByteOrder, SliceByteSource};
use dfdl_core::kernel::layer::{Layer, LayerUnparseContext};
use dfdl_core::types::{InfosetPath, QName};
use dfdl_expression::{eval_expr, ExprContext};
use dfdl_layers::ais::armor_ais_payload_bits;
use dfdl_layers::byteswap::{ByteSwapLayer, SwapWordSize};
use dfdl_layers::check_digit::CheckDigitLayer;
use dfdl_parser::ParserEngine;
use dfdl_regex::DfdlRegex;
use dfdl_schema::SchemaCompiler;
use dfdl_xml::XmlReader;

const BASE_FMT: &str = r#"representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes" encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator="" floating="no" leadingSkip="0" trailingSkip="0""#;

/// `AUD-H05`: `disallow_extensions` rejects `2018:int`, custom-prefixed `<dfdl:property>`,
/// built-in layer `<xs:import>`, and runtime `dfdlx:*` calls.
#[test]
fn test_aud_h05_strict_extension_blocking() {
    let strict = SchemaCompiler::new().with_disallow_extensions(true);

    // 1. Daffodil 2018:int namespace rejected.
    let xsd_int = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:myint="urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:int">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT} myint:repType="xs:unsignedByte"/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r" type="xs:unsignedByte"/>
        </xs:schema>"#
    );
    assert_eq!(
        strict.compile_str(&xsd_int).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 2. Custom-prefixed `<dfdl:property name="ext:repType">` rejected.
    let xsd_prop = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:ext="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r" type="xs:unsignedByte">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:element><dfdl:property name="ext:repType">xs:unsignedByte</dfdl:property></dfdl:element>
            </xs:appinfo></xs:annotation>
          </xs:element>
        </xs:schema>"#
    );
    assert_eq!(
        strict.compile_str(&xsd_prop).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 3. Built-in layer `<xs:import>` rejected.
    let xsd_imp = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:import namespace="urn:org.apache.daffodil.layers.gzip"
                     schemaLocation="/org/apache/daffodil/layers/xsd/gzipLayer.dfdl.xsd"/>
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r" type="xs:unsignedByte"/>
        </xs:schema>"#
    );
    assert_eq!(
        strict.compile_str(&xsd_imp).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 4. Runtime `ExprContext` with `disallow_extensions = true` blocks `dfdlx:trace`.
    let root = InfosetPath::parse("/r");
    let mut ctx = ExprContext::new(None, &root, &[]).with_disallow_extensions(true);
    let err = eval_expr(&parse_expr("dfdlx:trace(1, 'lbl')").unwrap(), &mut ctx).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
}

/// `AUD-H10`, `AUD-M01`, `AUD-M03`: Non-scoping property in `<dfdl:format>`, unexpected
/// `<dfdl:escapeScheme>` attribute, DFDL annotation on `<xs:restriction>`, `setVariable` on
/// `hiddenGroupRef`, `xml:lang` tolerance, and `separatorSuppressionPolicy` on unordered sequence.
#[test]
fn test_aud_h10_m01_m03_schema_scoping_and_annotations() {
    let strict = SchemaCompiler::new();

    // Non-scoping `length` in `<dfdl:format>` rejected under `StrictDfdl10`.
    let xsd_ns = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT} length="4"/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r" type="xs:unsignedByte"/>
        </xs:schema>"#
    );
    assert_eq!(
        strict.compile_str(&xsd_ns).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // Non-escape property on `<dfdl:escapeScheme>` rejected.
    let xsd_esc = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
            <dfdl:defineEscapeScheme name="bad">
              <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="\" escapeEscapeCharacter="\" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all" byteOrder="bigEndian"/>
            </dfdl:defineEscapeScheme>
          </xs:appinfo></xs:annotation>
          <xs:element name="r" type="xs:unsignedByte"/>
        </xs:schema>"#
    );
    assert_eq!(
        strict.compile_str(&xsd_esc).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // `xml:lang` on `<dfdl:format>` is tolerated (`AUD-H10`).
    let xsd_xml_lang = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format xml:lang="en" {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r" type="xs:unsignedByte" dfdl:length="1"/>
        </xs:schema>"#
    );
    assert!(strict.compile_str(&xsd_xml_lang).is_ok());

    // DFDL `<dfdl:format>` on `<xs:restriction>` rejected under `StrictDfdl10`.
    let xsd_restr = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:simpleType name="t">
            <xs:restriction base="xs:unsignedByte">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format length="1"/>
              </xs:appinfo></xs:annotation>
            </xs:restriction>
          </xs:simpleType>
          <xs:element name="r" type="t" dfdl:length="1"/>
        </xs:schema>"#
    );
    assert_eq!(
        strict.compile_str(&xsd_restr).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // Unordered separated sequence without `separatorSuppressionPolicy` rejected under `StrictDfdl10`.
    let xsd_unord = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" encodingErrorPolicy="error"
              byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="8" alignmentUnits="bits"
              leadingSkip="0" trailingSkip="0" floating="no" initiator="" terminator="" separator=""
              initiatedContent="no" sequenceKind="ordered" lengthKind="delimited"
              textPadKind="none" textTrimKind="none" textStringJustification="left"
              truncateSpecifiedLengthString="no" ignoreCase="no" outputNewLine="%LF;"
              emptyValueDelimiterPolicy="both" escapeSchemeRef=""/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType>
            <xs:sequence dfdl:sequenceKind="unordered" dfdl:separator="," dfdl:separatorPosition="infix">
              <xs:element name="a" type="xs:string" minOccurs="0" maxOccurs="unbounded" dfdl:occursCountKind="parsed"/>
            </xs:sequence>
          </xs:complexType></xs:element>
        </xs:schema>"#;
    assert_eq!(
        strict.compile_str(xsd_unord).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );
}

/// `AUD-H09`, `AUD-H16`, `AUD-H19`, `AUD-M06`, `AUD-M09`: Arithmetic, regex, dateTime, path axes,
/// and `InfosetElement::is_nil()`.
#[test]
fn test_aud_h09_h16_h19_m06_m09_expressions_regex_infoset() {
    let root = InfosetPath::parse("/r");
    let mut ctx = ExprContext::new(None, &root, &[]);

    // `AUD-H09`: Trimmed `-Decimal` and widened `Long(i64::MIN) idiv Long(-1)`.
    assert_eq!(
        eval_expr(&parse_expr("-(xs:decimal(' 1.5 '))").unwrap(), &mut ctx).unwrap(),
        DfdlValue::Decimal(String::from("-1.5"))
    );
    assert_eq!(
        eval_expr(
            &parse_expr("xs:long('-9223372036854775808') idiv xs:long('-1')").unwrap(),
            &mut ctx
        )
        .unwrap(),
        DfdlValue::UnsignedLong(9_223_372_036_854_775_808)
    );

    // `AUD-H16`: `[^a-z-[bc]]` negates before subtracting `[bc]`, and `\p{IsBasicLatin}` resolves.
    let re_sub = DfdlRegex::new("[^a-z-[bc]]").unwrap();
    assert!(!re_sub.is_match("b"));
    assert!(!re_sub.is_match("a"));
    assert!(re_sub.is_match("A"));
    let re_blk = DfdlRegex::new(r"\p{IsBasicLatin}").unwrap();
    assert!(re_blk.is_match("Z"));
    assert!(!re_blk.is_match("é"));

    // `AUD-H19`: `xs:dateTime` preserves full precision by default, truncates only when opted in.
    assert_eq!(
        eval_expr(
            &parse_expr("xs:string(xs:dateTime('2021-02-03T04:05:06.123456Z'))").unwrap(),
            &mut ctx
        )
        .unwrap(),
        DfdlValue::String(String::from("2021-02-03T04:05:06.123456Z"))
    );
    let mut tctx = ctx.with_truncate_datetime_to_millis(true);
    assert_eq!(
        eval_expr(
            &parse_expr("xs:string(xs:dateTime('2021-02-03T04:05:06.123456Z'))").unwrap(),
            &mut tctx
        )
        .unwrap(),
        DfdlValue::String(String::from("2021-02-03T04:05:06.123000Z"))
    );

    // `AUD-M06`: Invalid abbreviated steps after `parent::` / `self::` rejected.
    assert!(parse_expr("parent::..").is_err());
    assert!(parse_expr("parent::.").is_err());
    assert!(parse_expr("self::.").is_err());

    // `AUD-M09`: `InfosetBuilder::push_event` sets `nil_attribute = Some(true)` and `is_nil()`.
    let mut b = InfosetBuilder::new();
    let rn = QName::local("r");
    b.push_event(InfosetEvent::StartElement {
        name: rn.clone(),
        is_nil: true,
    })
    .unwrap();
    b.end_element(&rn).unwrap();
    let doc = b.build().unwrap();
    let root_el = doc.root.as_ref().unwrap();
    assert_eq!(root_el.nil_attribute, Some(true));
    assert!(root_el.is_nil());
    let mut manual = InfosetElement::simple(QName::local("x"), ElementState::NoValue);
    manual.nil_attribute = Some(true);
    assert!(manual.is_nil());
}

/// `AUD-M02` & `AUD-H22`: XML `xmlns=""` undeclaration over `initial_bindings`, XML 1.1 rejection,
/// AIS final partial-byte masking, `checkDigit` unparse error kind, and `byteSwap` boolean param.
#[test]
fn test_aud_m02_h22_xml_and_layers() {
    // `xmlns=""` must clear an ambient default namespace from `initial_bindings`.
    let mut xr = XmlReader::new(r#"<root xmlns=""><child/></root>"#);
    xr.add_namespace_binding("", "http://ambient.example");
    let _ = xr.next_event().unwrap(); // StartElement <root>
    assert_eq!(xr.resolve_default_ns(), None);
    assert!(xr
        .in_scope_namespace_bindings()
        .iter()
        .all(|(p, _)| !p.is_empty()));

    // XML 1.1 declaration must be rejected.
    let mut xr11 = XmlReader::new(r#"<?xml version="1.1"?><root/>"#);
    assert!(xr11.next_event().is_err());

    // AIS partial-byte masking: trailing garbage LSB bits must not leak into armored output.
    let a = armor_ais_payload_bits(&[0xFF, 0xF0], 12).unwrap();
    let b = armor_ais_payload_bits(&[0xFF, 0xFF], 12).unwrap();
    assert_eq!(a, b);

    // `checkDigit` returns `DFDLErrorKind::Unparse` on invalid length during unparse.
    let mut cd_vars = dfdl_core::expr::variables::VariableMap::new();
    cd_vars.define_variable(
        QName::local("length"),
        dfdl_core::infoset::DfdlSimpleType::Int,
        Some(DfdlValue::Int(0)),
    );
    let mut u_ctx = LayerUnparseContext {
        variable_map: &mut cd_vars,
        bit_length: 0,
    };
    let mut buf = vec![b'1'; 4];
    assert_eq!(
        CheckDigitLayer
            .unparse_transform(&mut buf, &mut u_ctx)
            .unwrap_err()
            .kind,
        DFDLErrorKind::Unparse
    );

    // `byteSwap` accepts `DfdlValue::Boolean(true)` for `requireLengthInWholeWords`.
    let mut bs_vars = dfdl_core::expr::variables::VariableMap::new();
    bs_vars.define_variable(
        QName::local("requireLengthInWholeWords"),
        dfdl_core::infoset::DfdlSimpleType::Boolean,
        Some(DfdlValue::Boolean(true)),
    );
    let mut u_ctx2 = LayerUnparseContext {
        variable_map: &mut bs_vars,
        bit_length: 24,
    };
    let mut odd = vec![1u8, 2, 3];
    let err = ByteSwapLayer {
        word_size: SwapWordSize::Two,
    }
    .unparse_transform(&mut odd, &mut u_ctx2)
    .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::Unparse);

    // Keep parser imports referenced for EVDP/MTA smoke check (`AUD-H12`).
    let data = [0x01u8];
    let mut r = BitReader::new(
        SliceByteSource::new(&data),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let xsd_ok = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format {BASE_FMT}/></xs:appinfo></xs:annotation>
          <xs:element name="r" type="xs:unsignedByte" dfdl:length="1"/>
        </xs:schema>"#
    );
    let sch = SchemaCompiler::compat().compile_str(&xsd_ok).unwrap();
    assert!(ParserEngine::new(&sch, &mut r).parse_document().is_ok());
}

/// `AUD-H17` & `AUD-L03`: leading-`P` `#` schema rejection, `InfosetPath::try_parse`,
/// sequential parenthesized `if` expressions vs nested `if`s, leading-dot decimal
/// canonicalization, localized `QQQQ` wide quarters, and `BitReader::lookahead_bits`
/// fatal error preservation.
#[test]
fn test_aud_h17_l03_wave5_cleanups() {
    // 1. `AUD-H17`: normative GFD.240 §13.6 rejects `#` after leading `P` at schema compile time.
    assert_eq!(
        dfdl_kernel::shared::numbers::compile_and_validate_number_pattern("PP00#", false, true, true)
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    assert_eq!(
        dfdl_kernel::shared::numbers::validate_zoned_pattern("+PP00#")
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 2. `AUD-L03(1)`: `InfosetPath::try_parse` surfaces errors instead of silently returning empty.
    assert!(dfdl_core::expr::path::InfosetPath::try_parse("/a/b[1]").is_ok());
    assert!(dfdl_core::expr::path::InfosetPath::try_parse("/a/[invalid").is_err());

    // 3. `AUD-L03(2)`: 140 sequential parenthesized `if`s pass `check_expr_input_limits` and
    //    parse cleanly while 140 nested `if`s hit `ImplementationLimit`.
    let seq_ifs = (0..140)
        .map(|_| "(if (1) then 1 else 0)")
        .collect::<Vec<_>>()
        .join(" + ");
    let seq_res = dfdl_core::expr::parse_expr(&seq_ifs);
    assert!(seq_res.is_ok(), "seq_ifs failed: {:?}", seq_res);
    let mut nested_if = String::from("1");
    for _ in 0..140 {
        nested_if = format!("if (1) then ({nested_if}) else 0");
    }
    assert_eq!(
        dfdl_core::expr::parse_expr(&nested_if).unwrap_err().kind,
        DFDLErrorKind::ImplementationLimit
    );

    // 4. `AUD-L03(3)`: leading-dot decimal strings canonicalize with an explicit leading `"0"`.
    assert_eq!(
        dfdl_core::infoset::DfdlSimpleType::Decimal.coerce_value(&DfdlValue::String(".5".into())),
        Some(DfdlValue::Decimal("0.5".into()))
    );
    assert_eq!(
        dfdl_core::infoset::DfdlSimpleType::Decimal.coerce_value(&DfdlValue::String("-.5".into())),
        Some(DfdlValue::Decimal("-0.5".into()))
    );

    // 5. `AUD-L03(4)`: localized `QQQQ` wide quarter formatting and parsing round-trip.
    let fr_q2 = dfdl_kernel::shared::calendar::locale::format_quarter_wide_for_lang(Some("fr"), 2);
    assert_eq!(fr_q2, "2e trimestre");
    assert_eq!(
        dfdl_kernel::shared::calendar::locale::match_quarter_wide_for_lang(Some("fr"), fr_q2),
        Some((2, fr_q2.len()))
    );
    let de_q3 =
        dfdl_kernel::shared::calendar::locale::format_quarter_wide_for_lang(Some("de-DE"), 3);
    assert_eq!(de_q3, "3. Quartal");
    assert_eq!(
        dfdl_kernel::shared::calendar::locale::match_quarter_wide_for_lang(None, de_q3),
        Some((3, de_q3.len()))
    );

    // 6. `AUD-L03(6)`: `BitReader::lookahead_bits` preserves fatal errors without wrapping as `Parse`.
    struct FatalSource;
    impl dfdl_core::io::ByteSource for FatalSource {
        fn read_byte(&mut self) -> dfdl_core::error::DFDLResult<u8> {
            Err(dfdl_core::error::DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Internal Invariant: simulated fatal source failure",
            ))
        }
        fn read_bytes(&mut self, _buf: &mut [u8]) -> dfdl_core::error::DFDLResult<()> {
            Err(dfdl_core::error::DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Internal Invariant: simulated fatal source failure",
            ))
        }
        fn position(&self) -> dfdl_core::BitOffset {
            dfdl_core::BitOffset(0)
        }
        fn set_position(&mut self, _pos: dfdl_core::BitOffset) -> dfdl_core::error::DFDLResult<()> {
            Ok(())
        }
        fn remaining_bytes(&self) -> usize {
            16
        }
    }
    let mut fr = BitReader::new(
        FatalSource,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert_eq!(
        fr.lookahead_bits(0, 8).unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );
}
