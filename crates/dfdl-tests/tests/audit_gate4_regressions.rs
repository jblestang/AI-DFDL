//! Gate 4 audit remediation regression tests covering:
//! `AUD-M14`, `AUD-M15`, `AUD-L04`, centralized `MAX_LAYER_BUFFER_LEN`,
//! refactored `validate_unparse_value_core` typed paths, and percent-encoded
//! `file:` blob URI validation.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use dfdl_core::error::DFDLErrorKind;
use dfdl_core::expr::variables::VariableMap;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement};
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::{BitOrder, BitWriter, ByteOrder, VecByteSink};
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerUnparseContext};
use dfdl_core::types::QName;
use dfdl_layers::byteswap::{ByteSwapLayer, SwapWordSize};
use dfdl_layers::check_digit::CheckDigitLayer;
use dfdl_layers::fixed_length::FixedLengthLayer;
use dfdl_layers::MAX_LAYER_BUFFER_LEN;
use dfdl_schema::SchemaCompiler;
use dfdl_unparser::UnparserEngine;

/// Shared strict-compatible binary base format for concise inline test schemas.
const BIN_BASE_FMT: &str = r#"representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" floating="no" initiator="" terminator="" separator="" initiatedContent="no" sequenceKind="ordered" lengthKind="implicit" lengthUnits="bytes" encoding="ISO-8859-1" encodingErrorPolicy="error" fillByte="%#r00;" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" binaryBooleanTrueRep="" binaryBooleanFalseRep="0""#;

/// Shared strict-compatible text base format for concise inline test schemas.
const TEXT_BASE_FMT: &str = r#"representation="text" encoding="US-ASCII" encodingErrorPolicy="error" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" floating="no" initiator="" terminator="" separator="" initiatedContent="no" sequenceKind="ordered" lengthKind="delimited" textPadKind="none" textTrimKind="none" textStringJustification="left" truncateSpecifiedLengthString="no" ignoreCase="no" outputNewLine="%LF;" emptyValueDelimiterPolicy="both" escapeSchemeRef="" separatorPosition="infix" separatorSuppressionPolicy="trailingEmpty" documentFinalTerminatorCanBeMissing="yes" fillByte="%#r20;""#;

/// Verifies centralized `MAX_LAYER_BUFFER_LEN` (`64 MiB`) is exported and enforced
/// uniformly across `fixedLength`, `checkDigit`, and `byteSwap` layers (`AUD-M13`).
#[test]
fn test_gate4_centralized_max_layer_buffer_len() {
    assert_eq!(MAX_LAYER_BUFFER_LEN, 64 * 1024 * 1024);
    let oversized = i64::try_from(MAX_LAYER_BUFFER_LEN + 1).unwrap();

    // FixedLengthLayer enforces centralized cap.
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
        panic!("FixedLengthLayer must reject lengths > MAX_LAYER_BUFFER_LEN");
    };
    assert_eq!(fl_err.kind, DFDLErrorKind::ImplementationLimit);

    // CheckDigitLayer enforces centralized cap.
    let mut cd_vars = VariableMap::new();
    let cd_q = QName::with_namespace("urn:org.apache.daffodil.layers.checkDigit", "length", None);
    cd_vars.define_variable(cd_q, DfdlSimpleType::Long, Some(DfdlValue::Long(oversized)));
    let mut cd_ctx = LayerParseContext {
        variable_map: &mut cd_vars,
        bit_limit: None,
        current_position: 0,
    };
    let Err(cd_err) = CheckDigitLayer.parse_wrap(&[], &mut cd_ctx) else {
        panic!("CheckDigitLayer must reject lengths > MAX_LAYER_BUFFER_LEN");
    };
    assert_eq!(cd_err.kind, DFDLErrorKind::ImplementationLimit);

    // ByteSwapLayer still accepts normal buffers within cap.
    let mut bs_vars = VariableMap::new();
    let mut bs_ctx = LayerUnparseContext {
        variable_map: &mut bs_vars,
        bit_length: 32,
    };
    let mut buf = vec![0xAA, 0xBB, 0xCC, 0xDD];
    let bs = ByteSwapLayer {
        word_size: SwapWordSize::Four,
    };
    assert!(bs.unparse_transform(&mut buf, &mut bs_ctx).is_ok());
    assert_eq!(buf, vec![0xDD, 0xCC, 0xBB, 0xAA]);
}

/// Verifies refactored `validate_unparse_value_core` helpers preserve edge-case
/// validation across signed/unsigned ints, `-0`, floats, booleans, calendars, and decimals.
#[test]
fn test_gate4_refactored_unparse_validation_matrix() {
    let cases: &[(&str, &str, DfdlValue, bool)] = &[
        // Signed integer bounds.
        (
            BIN_BASE_FMT,
            "xs:byte",
            DfdlValue::String("127".into()),
            true,
        ),
        (
            BIN_BASE_FMT,
            "xs:byte",
            DfdlValue::String("128".into()),
            false,
        ),
        (BIN_BASE_FMT, "xs:short", DfdlValue::Int(-32768), true),
        (BIN_BASE_FMT, "xs:short", DfdlValue::Int(32768), false),
        // Unsigned integer `-0` acceptance vs negative rejection.
        (
            BIN_BASE_FMT,
            "xs:unsignedByte",
            DfdlValue::String("-0".into()),
            true,
        ),
        (
            BIN_BASE_FMT,
            "xs:unsignedByte",
            DfdlValue::String("-1".into()),
            false,
        ),
        (
            BIN_BASE_FMT,
            "xs:unsignedInt",
            DfdlValue::String("-00".into()),
            true,
        ),
        (
            BIN_BASE_FMT,
            "xs:unsignedLong",
            DfdlValue::String("-5".into()),
            false,
        ),
        // Finite Double -> Float overflow rejection, non-finite preservation.
        (BIN_BASE_FMT, "xs:float", DfdlValue::Double(1.0e300), false),
        (
            BIN_BASE_FMT,
            "xs:float",
            DfdlValue::Double(f64::INFINITY),
            true,
        ),
        (
            BIN_BASE_FMT,
            "xs:double",
            DfdlValue::String("nan".into()),
            false,
        ),
        (
            BIN_BASE_FMT,
            "xs:double",
            DfdlValue::String("NaN".into()),
            true,
        ),
        // Boolean canonical lexical space.
        (
            TEXT_BASE_FMT,
            "xs:boolean",
            DfdlValue::String("true".into()),
            true,
        ),
        (
            TEXT_BASE_FMT,
            "xs:boolean",
            DfdlValue::String("TRUE".into()),
            false,
        ),
        // Calendar validation.
        (
            TEXT_BASE_FMT,
            "xs:date",
            DfdlValue::String("2026-02-28".into()),
            true,
        ),
        (
            TEXT_BASE_FMT,
            "xs:date",
            DfdlValue::String("2026-02-29".into()),
            false,
        ),
        (
            TEXT_BASE_FMT,
            "xs:time",
            DfdlValue::String("23:59:59".into()),
            true,
        ),
        (
            TEXT_BASE_FMT,
            "xs:time",
            DfdlValue::String("25:00:00".into()),
            false,
        ),
        // Arbitrary-precision integer / nonNegativeInteger / decimal.
        (
            TEXT_BASE_FMT,
            "xs:nonNegativeInteger",
            DfdlValue::String("-0".into()),
            true,
        ),
        (
            TEXT_BASE_FMT,
            "xs:nonNegativeInteger",
            DfdlValue::String("-1".into()),
            false,
        ),
        (
            TEXT_BASE_FMT,
            "xs:integer",
            DfdlValue::String("12.3".into()),
            false,
        ),
        (
            TEXT_BASE_FMT,
            "xs:decimal",
            DfdlValue::String("12.34".into()),
            true,
        ),
    ];

    for (base_fmt, ty, val, expect_ok) in cases {
        let extra = if *base_fmt == TEXT_BASE_FMT {
            if *ty == "xs:boolean" {
                r#" dfdl:textBooleanTrueRep="true" dfdl:textBooleanFalseRep="false""#
            } else if matches!(*ty, "xs:date" | "xs:time") {
                r#" dfdl:calendarPatternKind="implicit" dfdl:calendarLanguage="en" dfdl:calendarTimeZone="UTC" dfdl:calendarCheckPolicy="lax" dfdl:calendarFirstDayOfWeek="Sunday" dfdl:calendarDaysInFirstWeek="4" dfdl:calendarObserveDST="no" dfdl:calendarCenturyStart="50""#
            } else {
                r##" dfdl:textNumberRep="standard" dfdl:textNumberPattern="#0.##" dfdl:textNumberCheckPolicy="lax" dfdl:textStandardDecimalSeparator="." dfdl:textStandardGroupingSeparator="," dfdl:textStandardExponentRep="E" dfdl:textStandardBase="10" dfdl:textStandardZeroRep="" dfdl:textStandardInfinityRep="Inf" dfdl:textStandardNaNRep="NaN" dfdl:textNumberRounding="explicit" dfdl:textNumberRoundingMode="roundHalfEven" dfdl:textNumberRoundingIncrement="0""##
            }
        } else {
            ""
        };
        let xsd = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                          xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format {base_fmt}/>
              </xs:appinfo></xs:annotation>
              <xs:element name="v" type="{ty}"{extra}/>
            </xs:schema>"#
        );
        let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("v"),
            ElementState::Value(val.clone()),
        ));
        let mut sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            &mut sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let res = UnparserEngine::new(&schema, &mut writer).unparse_document(&doc);
        assert_eq!(
            res.is_ok(),
            *expect_ok,
            "type={ty} val={val:?}: expected ok={expect_ok}, got {res:?}"
        );
    }
}

/// Verifies percent-encoded `file:` blob URI validation succeeds for readable files
/// and rejects invalid percent escapes cleanly (`AUD-M09`).
#[test]
fn test_gate4_blob_uri_percent_decoding() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="blob" type="xs:anyURI" dfdlx:objectKind="bytes" dfdl:lengthKind="explicit" dfdl:length="4"/>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
    let path = std::env::temp_dir().join(format!("dfdl gate4 blob {}.bin", std::process::id()));
    std::fs::write(&path, b"test").unwrap();
    let uri = format!(
        "file://localhost{}",
        path.display().to_string().replace(' ', "%20")
    );
    let ok_doc = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("blob"),
        ElementState::Value(DfdlValue::String(uri)),
    ));
    let mut s1 = VecByteSink::new();
    let mut w1 = BitWriter::new(
        &mut s1,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let ok_res = UnparserEngine::new(&schema, &mut w1).unparse_document(&ok_doc);
    let _ = std::fs::remove_file(&path);
    assert!(
        ok_res.is_ok(),
        "localhost + %20 file URI should pass: {ok_res:?}"
    );
    assert_eq!(s1.as_slice(), b"test");

    let bad_doc = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("blob"),
        ElementState::Value(DfdlValue::String("file:///bad%ZZescape".into())),
    ));
    let mut s2 = VecByteSink::new();
    let mut w2 = BitWriter::new(
        &mut s2,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert!(UnparserEngine::new(&schema, &mut w2)
        .unparse_document(&bad_doc)
        .is_err());
}

/// Verifies `DFDLErrorKind` can be matched with wildcard arm cleanly (`#[non_exhaustive]`, `AUD-L04`).
#[test]
fn test_gate4_non_exhaustive_error_kind_match() {
    let kind = DFDLErrorKind::ImplementationLimit;
    let is_fatal = matches!(
        kind,
        DFDLErrorKind::SchemaDefinition
            | DFDLErrorKind::ImplementationLimit
            | DFDLErrorKind::InternalInvariant
    );
    assert!(is_fatal);
}
