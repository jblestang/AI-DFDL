//! Gate 3 audit remediation regression tests covering:
//! `AUD-H01`, `AUD-M02`, `AUD-M11`, `AUD-M10`, `AUD-M12`, `AUD-M09`, `AUD-M13`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use std::sync::Arc;

use dfdl_core::error::DFDLErrorKind;
use dfdl_core::expr::parser::parse_expr;
use dfdl_core::expr::path::InfosetPath;
use dfdl_core::expr::variables::VariableMap;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::{BitOrder, BitReader, BitWriter, ByteOrder, SliceByteSource, VecByteSink};
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerUnparseContext};
use dfdl_core::types::QName;
use dfdl_expression::{eval_expr, ExprContext};
use dfdl_kernel::shared::calendar::{current_utc_year, DEFAULT_REFERENCE_YEAR};
use dfdl_layers::byteswap::{ByteSwapLayer, SwapWordSize};
use dfdl_layers::check_digit::{compute_check_digit, CheckDigitLayer};
use dfdl_layers::fixed_length::FixedLengthLayer;
use dfdl_layers::ipv4_checksum::{compute_ipv4_checksum, IPv4ChecksumLayer};
use dfdl_parser::ParserEngine;
use dfdl_regex::{CompileOptions, DfdlRegex};
use dfdl_schema::SchemaCompiler;
use dfdl_sir::semantic::expr_plan::{
    BoundExprOp, CompiledExprEntry, ExprDependencies, ExprId, ExprOrigin,
};
use dfdl_sir::semantic::SemanticSchema;
use dfdl_sir::types::NodeId;
use dfdl_unparser::UnparserEngine;

/// Shared strict-compatible binary base format for concise inline test schemas.
const BIN_BASE_FMT: &str = r#"representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" floating="no" initiator="" terminator="" separator="" initiatedContent="no" sequenceKind="ordered" lengthKind="implicit" lengthUnits="bytes" encoding="ISO-8859-1" encodingErrorPolicy="error" fillByte="%#r00;" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" binaryBooleanTrueRep="" binaryBooleanFalseRep="0""#;

/// Shared strict-compatible text base format for concise inline test schemas.
const TEXT_BASE_FMT: &str = r#"representation="text" encoding="US-ASCII" encodingErrorPolicy="error" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" floating="no" initiator="" terminator="" separator="" initiatedContent="no" sequenceKind="ordered" lengthKind="delimited" textPadKind="none" textTrimKind="none" textStringJustification="left" truncateSpecifiedLengthString="no" ignoreCase="no" outputNewLine="%LF;" emptyValueDelimiterPolicy="both" escapeSchemeRef="" separatorPosition="infix" separatorSuppressionPolicy="trailingEmpty" documentFinalTerminatorCanBeMissing="yes" fillByte="%#r20;""#;

/// Compile-time witness that `SemanticSchema` is both `Send` and `Sync` (`AUD-H01`).
const fn assert_send_sync<T: Send + Sync>() {}

/// Helper returning child `InfosetElement` at index `idx`.
fn child_elem(elem: &InfosetElement, idx: usize) -> &InfosetElement {
    let InfosetNode::Element(e) = &elem.children[idx];
    e
}

/// Evaluates a standalone DFDL expression string with an empty infoset and caller namespaces.
fn eval_standalone(
    expr: &str,
    namespaces: &[(String, String)],
) -> dfdl_core::error::DFDLResult<DfdlValue> {
    let ast = parse_expr(expr)?;
    let path = InfosetPath::parse(".");
    let mut ctx = ExprContext::new(None, &path, &[]);
    ctx.in_scope_namespaces = namespaces;
    eval_expr(&ast, &mut ctx)
}

/// `AUD-H01`: `SemanticSchema` is `Send + Sync` and supports isolated concurrent parses
/// that mutate per-parse variable instances without leaking across threads.
#[test]
fn test_aud_h01_semantic_schema_send_sync_concurrent_variables() {
    assert_send_sync::<SemanticSchema>();

    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
            <dfdl:defineVariable name="tag" type="xs:unsignedByte"/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="raw" type="xs:unsignedByte">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:setVariable ref="tag" value="{{ . }}"/>
              </xs:appinfo></xs:annotation>
            </xs:element>
            <xs:element name="echo" type="xs:unsignedByte" dfdl:inputValueCalc="{{ $tag }}"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let schema: Arc<SemanticSchema> = Arc::new(SchemaCompiler::compat().compile_str(&xsd).unwrap());

    // Fresh engines do not materialize a runtime `VariableMap` until needed.
    {
        let mut reader = BitReader::new(
            SliceByteSource::new(&[1u8]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&schema, &mut reader)
            .variable_map()
            .is_none());
        let mut sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            &mut sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(UnparserEngine::new(&schema, &mut writer)
            .variable_map()
            .is_none());
    }

    // Spawn multiple threads sharing the exact same `Arc<SemanticSchema>` concurrently.
    let mut handles = Vec::new();
    for b in 1u8..=16u8 {
        let shared = Arc::clone(&schema);
        handles.push(std::thread::spawn(move || {
            let input = [b];
            let mut reader = BitReader::new(
                SliceByteSource::new(&input),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut engine = ParserEngine::new(&shared, &mut reader);
            let doc = engine.parse_document().unwrap();
            let echo = child_elem(doc.root.as_ref().unwrap(), 1);
            (b, echo.state.clone())
        }));
    }
    for h in handles {
        let (expected, state) = h.join().unwrap();
        assert_eq!(
            state,
            ElementState::Value(DfdlValue::UnsignedByte(expected))
        );
    }
}

/// `AUD-M02`: Release-mode `SemanticSchema::verify_self_invariants()` catches corrupted
/// `TermExprPlan` direct handles and out-of-bounds `BoundExprOp::LookAheadU64` entries.
#[test]
fn test_aud_m02_release_verify_self_invariants_catches_corruption() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r" type="xs:unsignedByte"/>
        </xs:schema>"#
    );
    let base = SchemaCompiler::compat().compile_str(&xsd).unwrap();
    assert!(base.verify_self_invariants().is_ok());

    // 1. Out-of-bounds direct `length_expr` handle on `TermExprPlan`.
    let mut bad_direct = base.clone();
    bad_direct.mutate_expr_plan_for_test(NodeId(0), |ep| {
        ep.length_expr = Some(ExprId(99_999));
    });
    assert_eq!(
        bad_direct.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 2. `BoundExprOp::LookAheadU64` exceeding 64-bit width.
    let mut bad_lookahead = base.clone();
    bad_lookahead.mutate_expr_inventory_for_test(|inv| {
        inv.push(CompiledExprEntry {
            id: ExprId(inv.len() as u32),
            owner: NodeId(0),
            origin: ExprOrigin::OutputValueCalc,
            ast: Some(parse_expr("1").unwrap()),
            bound_op: Some(BoundExprOp::LookAheadU64 {
                offset: 0,
                bits: 65,
                cast_to_string: false,
            }),
            deps: ExprDependencies::default(),
            parsed: true,
            needs_infoset_doc: false,
            deferred_error: None,
            ns_env: None,
            source_line: None,
        });
    });
    assert_eq!(
        bad_lookahead.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );
}

/// `AUD-M11`: `current_utc_year()` reads a plausible UTC year under `std`, while
/// `ParserEngine::with_reference_year` pins two-digit year resolution deterministically.
#[test]
fn test_aud_m11_calendar_utc_year_and_pinned_reference_year() {
    let year = current_utc_year();
    assert!(
        (DEFAULT_REFERENCE_YEAR..=2200).contains(&year),
        "unexpected UTC year: {year}"
    );

    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {TEXT_BASE_FMT} calendarPatternKind="explicit"
                         calendarPattern="yy-MM-dd" calendarCenturyStart="50"
                         calendarLanguage="en" calendarTimeZone="UTC"
                         calendarCheckPolicy="lax" calendarFirstDayOfWeek="Sunday"
                         calendarDaysInFirstWeek="4" calendarObserveDST="no"/>
          </xs:appinfo></xs:annotation>
          <xs:element name="d" type="xs:date"/>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();

    // With reference year 2026 and centuryStart=50, 2-digit year "49" resolves to 2049.
    let mut r1 = BitReader::new(
        SliceByteSource::new(b"49-06-15"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc_2026 = ParserEngine::new(&schema, &mut r1)
        .with_reference_year(2026)
        .parse_document()
        .unwrap();

    // With reference year 2126 and centuryStart=50, 2-digit year "49" resolves to 2149.
    let mut r2 = BitReader::new(
        SliceByteSource::new(b"49-06-15"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc_2126 = ParserEngine::new(&schema, &mut r2)
        .with_reference_year(2126)
        .parse_document()
        .unwrap();

    assert_eq!(
        doc_2026.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::Date("2049-06-15+00:00".into()))
    );
    assert_eq!(
        doc_2126.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::Date("2149-06-15+00:00".into()))
    );
}

/// `AUD-M10`: `DfdlRegex` distinguishes XSD 1.0 pattern flavor (`\i`, `\c`, `-[...]`)
/// from DFDL/ICU flavor (`\cA` control-A, literal hyphen subtraction disabled).
#[test]
fn test_aud_m10_regex_flavor_xsd_vs_dfdl() {
    let xsd_name = DfdlRegex::xsd_with_options(r"\i\c*", CompileOptions::default()).unwrap();
    assert!(xsd_name.is_full_match("foo_1-bar"));
    assert!(!xsd_name.is_full_match("1foo"));

    let xsd_sub = DfdlRegex::xsd_with_options(r"[a-z-[b]]", CompileOptions::default()).unwrap();
    assert!(xsd_sub.is_full_match("a"));
    assert!(!xsd_sub.is_full_match("b"));
    assert!(xsd_sub.is_full_match("z"));

    // DFDL/ICU flavor treats `\cA` as control-A (0x01), not XML NameChar + 'A'.
    let dfdl_ctrl = DfdlRegex::new(r"\cA").unwrap();
    assert!(dfdl_ctrl.is_full_match("\x01"));
    assert!(!dfdl_ctrl.is_full_match("xA"));
}

/// `AUD-M12`: Subnormal `math:pow`, strict shift-count rejection, large float `idiv`,
/// and `dfdl:property` evaluation using origin namespaces.
#[test]
fn test_aud_m12_expression_edge_cases() {
    let ns = vec![
        (
            "math".to_string(),
            "http://www.w3.org/2005/xpath-functions/math".to_string(),
        ),
        (
            "dfdlx".to_string(),
            "http://www.ogf.org/dfdl/dfdl-1.0/extensions".to_string(),
        ),
        (
            "xs".to_string(),
            "http://www.w3.org/2001/XMLSchema".to_string(),
        ),
    ];

    // Subnormal `math:pow(2.0, -1024)` stays strictly positive and accurate.
    let sub = eval_standalone("math:pow(2.0, -1024)", &ns).unwrap();
    match sub {
        DfdlValue::Double(d) => {
            assert!(d > 0.0 && d.is_subnormal(), "expected subnormal, got {d}")
        }
        other => panic!("expected Double, got {other:?}"),
    }

    // Non-integer shift count must be rejected instead of coerced to 0.
    assert!(eval_standalone("dfdlx:leftShift(xs:unsignedByte(1), 'abc')", &ns).is_err());
    assert!(eval_standalone("dfdlx:rightShift(xs:unsignedByte(4), 'abc')", &ns).is_err());

    // Large float `idiv` beyond `i64::MAX` returns exact `Decimal` instead of overflowing.
    let big_idiv = eval_standalone("1e20 idiv 1.0", &ns).unwrap();
    assert_eq!(big_idiv, DfdlValue::Decimal("100000000000000000000".into()));

    // `dfdl:property` resolves prefix inside the defining property's origin namespaces.
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:orig="http://example.com/orig"
                      targetNamespace="http://example.com/orig">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {TEXT_BASE_FMT}/>
            <dfdl:defineVariable name="v" type="xs:string" defaultValue="ok"/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r" type="xs:string"
                      dfdl:initiator="{{ $orig:v }}"
                      dfdl:inputValueCalc="{{ dfdl:property('initiator') }}"/>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
    let mut reader = BitReader::new(
        SliceByteSource::new(b""),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc = ParserEngine::new(&schema, &mut reader)
        .parse_document()
        .unwrap();
    assert_eq!(
        doc.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::String("ok".into()))
    );
}

/// `AUD-M09`: `Double -> Float` overflow rejected, `xs:positiveInteger` `0` rejected,
/// non-byte-multiple `lengthUnits="bits"` emits exact bits, and readable `file:` blob URI passes.
#[test]
fn test_aud_m09_unparser_validation_and_bit_padding() {
    // 1. Finite `Double` exceeding `f32::MAX` fails `xs:float` unparse.
    let xsd_f = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="f" type="xs:float"/>
        </xs:schema>"#
    );
    let sch_f = SchemaCompiler::compat().compile_str(&xsd_f).unwrap();
    let doc_f = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("f"),
        ElementState::Value(DfdlValue::Double(1.0e300)),
    ));
    let mut sink_f = VecByteSink::new();
    let mut w_f = BitWriter::new(
        &mut sink_f,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err = UnparserEngine::new(&sch_f, &mut w_f)
        .unparse_document(&doc_f)
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::Unparse);

    // 2. Readable `file:` blob URI passes unparse validation, missing path fails.
    let xsd_blob = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="blob" type="xs:anyURI" dfdlx:objectKind="bytes" dfdl:lengthKind="explicit" dfdl:length="3"/>
        </xs:schema>"#
    );
    let sch_blob = SchemaCompiler::compat().compile_str(&xsd_blob).unwrap();
    let tmp_path =
        std::env::temp_dir().join(format!("dfdl_aud_m09_blob_{}.bin", std::process::id()));
    std::fs::write(&tmp_path, b"abc").unwrap();
    let ok_doc = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("blob"),
        ElementState::Value(DfdlValue::String(format!("file://{}", tmp_path.display()))),
    ));
    let mut sink_b = VecByteSink::new();
    let mut w_b = BitWriter::new(
        &mut sink_b,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let ok_res = UnparserEngine::new(&sch_blob, &mut w_b).unparse_document(&ok_doc);
    let _ = std::fs::remove_file(&tmp_path);
    assert!(ok_res.is_ok(), "readable file: URI should pass: {ok_res:?}");
    assert_eq!(sink_b.as_slice(), b"abc");

    // Percent-encoded space (`%20`) in `file:` blob URI resolves cleanly under `std`.
    let tmp_space_path =
        std::env::temp_dir().join(format!("dfdl aud m09 blob {}.bin", std::process::id()));
    std::fs::write(&tmp_space_path, b"xyz").unwrap();
    let encoded_path = tmp_space_path.display().to_string().replace(' ', "%20");
    let ok_space_doc = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("blob"),
        ElementState::Value(DfdlValue::String(format!("file://{encoded_path}"))),
    ));
    let mut sink_bs = VecByteSink::new();
    let mut w_bs = BitWriter::new(
        &mut sink_bs,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let ok_space_res = UnparserEngine::new(&sch_blob, &mut w_bs).unparse_document(&ok_space_doc);
    let _ = std::fs::remove_file(&tmp_space_path);
    assert!(
        ok_space_res.is_ok(),
        "percent-encoded file: URI should pass: {ok_space_res:?}"
    );
    assert_eq!(sink_bs.as_slice(), b"xyz");

    let bad_doc = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("blob"),
        ElementState::Value(DfdlValue::String(
            "file:///definitely_missing_dfdl_blob_xyz.bin".into(),
        )),
    ));
    let mut sink_b2 = VecByteSink::new();
    let mut w_b2 = BitWriter::new(
        &mut sink_b2,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert!(UnparserEngine::new(&sch_blob, &mut w_b2)
        .unparse_document(&bad_doc)
        .is_err());

    // 3. `xs:positiveInteger` value 0 fails unparse instead of swallowing coercion error.
    let xsd_pos = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="n" dfdl:lengthKind="explicit" dfdl:length="1">
            <xs:simpleType>
              <xs:restriction base="xs:nonNegativeInteger">
                <xs:minExclusive value="0"/>
              </xs:restriction>
            </xs:simpleType>
          </xs:element>
        </xs:schema>"#
    );
    let sch_pos = SchemaCompiler::compat().compile_str(&xsd_pos).unwrap();
    let doc_pos = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("n"),
        ElementState::Value(DfdlValue::Long(0)),
    ));
    let mut sink_p = VecByteSink::new();
    let mut w_p = BitWriter::new(
        &mut sink_p,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert!(UnparserEngine::new(&sch_pos, &mut w_p)
        .unparse_document(&doc_pos)
        .is_err());

    // 4. Explicit `lengthUnits="bits"` non-byte-multiple text string emits exact bit count (12 bits).
    let xsd_bits = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {TEXT_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="s" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="12" dfdl:lengthUnits="bits" dfdl:textPadKind="padChar" dfdl:textStringPadCharacter="%SP;" dfdl:fillByte="%#r0F;"/>
            <xs:element name="tail" type="xs:unsignedByte" dfdl:representation="binary" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:lengthUnits="bits" dfdl:alignment="1" dfdl:alignmentUnits="bits"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let sch_bits = SchemaCompiler::compat().compile_str(&xsd_bits).unwrap();
    let mut root_bits = InfosetElement::complex(QName::local("r"));
    root_bits
        .children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("s"),
            ElementState::Value(DfdlValue::String("A".into())),
        )));
    root_bits
        .children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("tail"),
            ElementState::Value(DfdlValue::UnsignedByte(0x05)),
        )));
    let doc_bits = InfosetDocument::with_root(root_bits);
    let mut sink_bits = VecByteSink::new();
    let mut w_bits = BitWriter::new(
        &mut sink_bits,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch_bits, &mut w_bits)
        .unparse_document(&doc_bits)
        .unwrap();
    w_bits.flush().unwrap();
    // 'A' (0x41 = 8 bits) + low 4 bits of fillByte 0x0F (0xF) + tail (0x5) = [0x41, 0xF5].
    assert_eq!(sink_bits.as_slice(), &[0x41, 0xF5]);

    // 5. `lengthKind="prefixed"` with `lengthUnits="bits"` and `xs:minLength="12"`:
    //    1-byte "A" pads to 12 bits (prefix 12 = 0x0C), while 2-byte "AB" (16 bits > 12 bits)
    //    emits NO extra trailing fill bits (prefix 16 = 0x10).
    let xsd_min_bits = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {TEXT_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:simpleType name="pfxU8" dfdl:representation="binary" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="bytes">
            <xs:restriction base="xs:unsignedByte"/>
          </xs:simpleType>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="s" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="pfxU8" dfdl:prefixIncludesPrefixLength="no" dfdl:lengthUnits="bits" dfdl:textPadKind="padChar" dfdl:textStringPadCharacter="%SP;" dfdl:fillByte="%#r0F;">
              <xs:simpleType>
                <xs:restriction base="xs:string">
                  <xs:minLength value="12"/>
                </xs:restriction>
              </xs:simpleType>
            </xs:element>
            <xs:element name="tail" type="xs:unsignedByte" dfdl:representation="binary" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:lengthUnits="bits" dfdl:alignment="1" dfdl:alignmentUnits="bits"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let sch_min_bits = SchemaCompiler::compat().compile_str(&xsd_min_bits).unwrap();
    for (text, expected_bytes) in [
        ("A", vec![0x0Cu8, 0x41, 0xF5]),
        ("AB", vec![0x10u8, 0x41, 0x42, 0x50]),
    ] {
        let mut root_min = InfosetElement::complex(QName::local("r"));
        root_min
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("s"),
                ElementState::Value(DfdlValue::String(text.into())),
            )));
        root_min
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("tail"),
                ElementState::Value(DfdlValue::UnsignedByte(0x05)),
            )));
        let doc_min = InfosetDocument::with_root(root_min);
        let mut sink_min = VecByteSink::new();
        let mut w_min = BitWriter::new(
            &mut sink_min,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch_min_bits, &mut w_min)
            .unparse_document(&doc_min)
            .unwrap();
        w_min.flush().unwrap();
        assert_eq!(
            sink_min.as_slice(),
            expected_bytes.as_slice(),
            "text={text}"
        );
    }
}

/// `AUD-M13`: `compute_check_digit` reduces modulo 10 per digit, layer parse/unparse
/// enforce 64 MiB buffer caps, and `IPv4ChecksumLayer::unparse_transform` accepts `>= 20` bytes.
#[test]
fn test_aud_m13_layers_limits_and_ipv4_symmetry() {
    // 1. Check digit mod-10 invariance across ASCII digits.
    assert_eq!(
        compute_check_digit(b"1234567890"),
        (1 + 2 + 3 + 4 + 5 + 6 + 7 + 8 + 9) % 10
    );
    assert_eq!(compute_check_digit(b"9999999999"), 0);

    // 2. Oversized length rejected with `ImplementationLimit` on `FixedLengthLayer` & `CheckDigitLayer`.
    let oversized: i64 = (64 * 1024 * 1024) + 1;
    let mut fl_vars = VariableMap::new();
    let fl_q = QName::with_namespace(
        "urn:org.apache.daffodil.layers.fixedLength",
        "fixedLength",
        None,
    );
    fl_vars.define_variable(fl_q, DfdlSimpleType::Long, Some(DfdlValue::Long(oversized)));
    let mut fl_ctx = LayerParseContext {
        variable_map: &mut fl_vars,
        bit_limit: None,
        current_position: 0,
    };
    let Err(fl_err) = FixedLengthLayer.parse_wrap(&[], &mut fl_ctx) else {
        panic!("expected ImplementationLimit error from FixedLengthLayer");
    };
    assert_eq!(fl_err.kind, DFDLErrorKind::ImplementationLimit);

    let mut cd_vars = VariableMap::new();
    let cd_q = QName::with_namespace("urn:org.apache.daffodil.layers.checkDigit", "length", None);
    cd_vars.define_variable(cd_q, DfdlSimpleType::Long, Some(DfdlValue::Long(oversized)));
    let mut cd_ctx = LayerParseContext {
        variable_map: &mut cd_vars,
        bit_limit: None,
        current_position: 0,
    };
    let Err(cd_err) = CheckDigitLayer.parse_wrap(&[], &mut cd_ctx) else {
        panic!("expected ImplementationLimit error from CheckDigitLayer");
    };
    assert_eq!(cd_err.kind, DFDLErrorKind::ImplementationLimit);

    // 3. `ByteSwapLayer` works normally on small buffers.
    let mut bs_vars = VariableMap::new();
    let mut bs_ctx = LayerUnparseContext {
        variable_map: &mut bs_vars,
        bit_length: 32,
    };
    let mut bs_buf = vec![0x01, 0x02, 0x03, 0x04];
    let bs_layer = ByteSwapLayer {
        word_size: SwapWordSize::Two,
    };
    assert!(bs_layer.unparse_transform(&mut bs_buf, &mut bs_ctx).is_ok());
    assert_eq!(bs_buf, vec![0x02, 0x01, 0x04, 0x03]);

    // 4. `IPv4ChecksumLayer::unparse_transform` accepts buffers >= 20 bytes symmetrically.
    let sample = [
        0x45u8, 0x00, 0x00, 0x3c, 0x1c, 0x46, 0x40, 0x00, 0x40, 0x06, 0x00, 0x00, 0xac, 0x10, 0x0a,
        0x63, 0xac, 0x10, 0x0a, 0x0c,
    ];
    let expected = compute_ipv4_checksum(&sample);
    let mut ip_vars = VariableMap::new();
    let ip_q = QName::with_namespace(
        "urn:org.apache.daffodil.layers.IPv4Checksum",
        "IPv4Checksum",
        None,
    );
    ip_vars.define_variable(ip_q, DfdlSimpleType::UnsignedShort, None);
    let mut ip_ctx = LayerUnparseContext {
        variable_map: &mut ip_vars,
        bit_length: 192,
    };
    let mut buf24 = vec![0u8; 24];
    buf24[..20].copy_from_slice(&sample);
    buf24[20..24].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
    assert!(IPv4ChecksumLayer
        .unparse_transform(&mut buf24, &mut ip_ctx)
        .is_ok());
    assert_eq!(&buf24[10..12], &expected.to_be_bytes());
    assert_eq!(&buf24[20..24], &[0xDE, 0xAD, 0xBE, 0xEF]);
}
