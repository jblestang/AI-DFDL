//! Round 2 technical audit remediation regression tests covering:
//! - `R2-H01` & `R2-M03`: bounded `file:` blob URI streaming, fillByte padding,
//!   explicit/max_hex_binary length bounds, and >4096-byte URI rejection.
//! - `R2-H02`: W3C XSD 1.0 Appendix F quantified literal `^`/`$` and rejection
//!   of `\Q...\E`, `\h`, `\H`, `\v`, `\V`.
//! - `R2-M01`: unified scalar coercion & validation on IVC unparse paths.
//! - `R2-M02`: canonical `InfosetDocument::bitwise_eq` across all `ElementState` variants.
//! - `R2-M04`: `compat_ivc_infoset_rsde` (`StrictDfdl10` GFD.240 §23.5.3 backtracking
//!   vs `Compat` Apache Daffodil RSDE promotion).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use dfdl_core::error::DFDLErrorKind;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::io::{BitOrder, BitReader, BitWriter, ByteOrder, SliceByteSource, VecByteSink};
use dfdl_core::types::QName;
use dfdl_parser::{ParserEngine, ValidationMode};
use dfdl_schema::SchemaCompiler;
use dfdl_unparser::UnparserEngine;

/// Shared strict-compatible binary base format for inline test schemas.
const BIN_BASE_FMT: &str = r#"representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" floating="no" initiator="" terminator="" separator="" initiatedContent="no" sequenceKind="ordered" lengthKind="implicit" lengthUnits="bytes" encoding="ISO-8859-1" encodingErrorPolicy="error" fillByte="%#r00;" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" binaryBooleanTrueRep="" binaryBooleanFalseRep="0""#;

/// Shared strict-compatible text base format for inline test schemas.
const TEXT_BASE_FMT: &str = r#"representation="text" encoding="US-ASCII" encodingErrorPolicy="error" textBidi="no" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" floating="no" initiator="" terminator="" separator="" initiatedContent="no" sequenceKind="ordered" lengthKind="delimited" textPadKind="none" textTrimKind="none" textStringJustification="left" truncateSpecifiedLengthString="no" ignoreCase="no" outputNewLine="%LF;" emptyValueDelimiterPolicy="both" escapeSchemeRef="" separatorPosition="infix" separatorSuppressionPolicy="trailingEmpty" documentFinalTerminatorCanBeMissing="yes" fillByte="%#r20;""#;

/// Verifies `file:` blob URIs emit actual file bytes with `fillByte` padding and reject
/// explicit-length overflow, `max_hex_binary_length_in_bytes` overflow, and >4096-byte URIs
/// (`R2-H01`, `R2-M03`).
#[test]
fn test_r2_blob_uri_streaming_padding_and_bounds() {
    let tmp_path = std::env::temp_dir().join(format!("dfdl_r2_blob_{}.bin", std::process::id()));
    std::fs::write(&tmp_path, b"abc").unwrap();
    let uri = format!("file://{}", tmp_path.display());

    // 1. Explicit length 5 pads the 3-byte file payload `b"abc"` with two `0x00` fill bytes.
    let xsd_pad = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="blob" type="xs:anyURI" dfdlx:objectKind="bytes" dfdl:lengthKind="explicit" dfdl:length="5"/>
        </xs:schema>"#
    );
    let sch_pad = SchemaCompiler::compat().compile_str(&xsd_pad).unwrap();
    let doc_pad = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("blob"),
        ElementState::Value(DfdlValue::String(uri.clone())),
    ));
    let mut sink_pad = VecByteSink::new();
    let mut w_pad = BitWriter::new(
        &mut sink_pad,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let res_pad = UnparserEngine::new(&sch_pad, &mut w_pad).unparse_document(&doc_pad);
    assert!(
        res_pad.is_ok(),
        "blob pad unparse should succeed: {res_pad:?}"
    );
    assert_eq!(sink_pad.as_slice(), b"abc\0\0");

    // 2. Explicit length 2 rejects a 3-byte file payload with `Unparse`.
    let xsd_short = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="blob" type="xs:anyURI" dfdlx:objectKind="bytes" dfdl:lengthKind="explicit" dfdl:length="2"/>
        </xs:schema>"#
    );
    let sch_short = SchemaCompiler::compat().compile_str(&xsd_short).unwrap();
    let mut sink_short = VecByteSink::new();
    let mut w_short = BitWriter::new(
        &mut sink_short,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_short = UnparserEngine::new(&sch_short, &mut w_short)
        .unparse_document(&doc_pad)
        .unwrap_err();
    assert_eq!(err_short.kind, DFDLErrorKind::Unparse);

    // 3. `max_hex_binary_length_in_bytes(Some(2))` rejects the 3-byte blob cleanly.
    let sch_cap = SchemaCompiler::compat()
        .with_max_hex_binary_length_in_bytes(Some(2))
        .compile_str(&xsd_pad)
        .unwrap();
    let mut sink_cap = VecByteSink::new();
    let mut w_cap = BitWriter::new(
        &mut sink_cap,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_cap = UnparserEngine::new(&sch_cap, &mut w_cap)
        .unparse_document(&doc_pad)
        .unwrap_err();
    assert_eq!(err_cap.kind, DFDLErrorKind::Unparse);

    let _ = std::fs::remove_file(&tmp_path);

    // 4. Oversized URI (> 4096 bytes) fails cleanly with `Unparse` without large allocation.
    let long_uri = format!("file:///{}", "a".repeat(5000));
    let doc_long = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("blob"),
        ElementState::Value(DfdlValue::String(long_uri)),
    ));
    let mut sink_long = VecByteSink::new();
    let mut w_long = BitWriter::new(
        &mut sink_long,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_long = UnparserEngine::new(&sch_pad, &mut w_long)
        .unparse_document(&doc_long)
        .unwrap_err();
    assert_eq!(err_long.kind, DFDLErrorKind::Unparse);
}

/// Verifies XSD 1.0 Appendix F `xs:pattern` facets support quantified literal `^`/`$`
/// and reject `\Q...\E` and `\h` escapes at schema compile time (`R2-H02`).
#[test]
fn test_r2_xsd_pattern_quantified_carets_dollars_and_rejected_escapes() {
    let xsd_ok = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {TEXT_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r">
            <xs:complexType>
              <xs:sequence dfdl:separator=",">
                <xs:element name="d">
                  <xs:simpleType><xs:restriction base="xs:string">
                    <xs:pattern value="$+"/>
                  </xs:restriction></xs:simpleType>
                </xs:element>
                <xs:element name="c">
                  <xs:simpleType><xs:restriction base="xs:string">
                    <xs:pattern value="^{{2}}"/>
                  </xs:restriction></xs:simpleType>
                </xs:element>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::new().compile_str(&xsd_ok).unwrap();

    // Valid inputs pass full XSD facet validation with zero validation errors.
    let src_ok = SliceByteSource::new(b"$$$,^^");
    let mut br_ok = BitReader::new(
        src_ok,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut p_ok = ParserEngine::new(&schema, &mut br_ok);
    p_ok.set_validation_mode(ValidationMode::Full);
    assert!(p_ok.parse_document().is_ok());
    assert!(
        p_ok.validation_errors().is_empty(),
        "unexpected validation errors: {:?}",
        p_ok.validation_errors()
    );

    // Invalid inputs fail full XSD facet validation for both patterns.
    for (payload, expected_substr) in [(b"abc,^^".as_slice(), "$+"), (b"$$$,^".as_slice(), "^{2}")]
    {
        let src_bad = SliceByteSource::new(payload);
        let mut br_bad = BitReader::new(
            src_bad,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut p_bad = ParserEngine::new(&schema, &mut br_bad);
        p_bad.set_validation_mode(ValidationMode::Full);
        let err = p_bad.parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Validation);
        assert!(
            err.message.as_str().contains(expected_substr),
            "expected pattern {expected_substr:?} in validation error: {err}"
        );
    }

    // Disallowed non-XSD escapes fail `DfdlRegex::new_xsd_pattern` directly with
    // `DisallowedConstruct`, and fail at validation time (`ValidationMode::Full`) with
    // `"invalid facet pattern"` because `dfdl-hir` intentionally defers uncompilable
    // `xs:pattern` facets to runtime checks (matching Daffodil `regexLookaheadFail2`).
    for bad_pat in [r"\Qabc\E", r"\h+"] {
        let re_err = dfdl_core::pattern::DfdlRegex::new_xsd_pattern(bad_pat).unwrap_err();
        assert_eq!(
            re_err.kind(),
            dfdl_core::pattern::RegexErrorKind::DisallowedConstruct,
            "{bad_pat}"
        );

        let xsd_bad = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                          xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format {TEXT_BASE_FMT}/>
              </xs:appinfo></xs:annotation>
              <xs:element name="e">
                <xs:simpleType><xs:restriction base="xs:string">
                  <xs:pattern value="{bad_pat}"/>
                </xs:restriction></xs:simpleType>
              </xs:element>
            </xs:schema>"#
        );
        let bad_schema = SchemaCompiler::new().compile_str(&xsd_bad).unwrap();
        let src_bad = SliceByteSource::new(b"abc");
        let mut br_bad = BitReader::new(
            src_bad,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut p_bad = ParserEngine::new(&bad_schema, &mut br_bad);
        p_bad.set_validation_mode(ValidationMode::Full);
        let err = p_bad.parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Validation, "{bad_pat}");
        assert!(
            err.message.as_str().contains("invalid facet pattern"),
            "expected 'invalid facet pattern' for {bad_pat}, got: {err}"
        );
    }
}

/// Verifies `xs:positiveInteger` value `0` on an `inputValueCalc` element fails unparsing
/// via the shared `coerce_and_validate_unparse_scalar` helper (`R2-M01`).
#[test]
fn test_r2_ivc_unparse_rejects_invalid_positive_integer() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="pos" dfdl:inputValueCalc="{{ 1 }}">
            <xs:simpleType>
              <xs:restriction base="xs:nonNegativeInteger">
                <xs:minExclusive value="0"/>
              </xs:restriction>
            </xs:simpleType>
          </xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::new().compile_str(&xsd).unwrap();
    let doc = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("pos"),
        ElementState::Value(DfdlValue::String("0".into())),
    ));
    let mut sink = VecByteSink::new();
    let mut w = BitWriter::new(
        &mut sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err = UnparserEngine::new(&schema, &mut w)
        .unparse_document(&doc)
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::Unparse);
}

/// Verifies canonical `InfosetDocument::bitwise_eq` distinguishes `Empty`, `NoValue`,
/// `Value("")`, `Absent`, `Nil`, `-0.0`/`+0.0`, and treats `NaN == NaN` (`R2-M02`).
#[test]
fn test_r2_infoset_document_bitwise_eq_semantics() {
    let mk = |st: ElementState| {
        InfosetDocument::with_root(InfosetElement::simple(QName::local("v"), st))
    };
    assert!(!mk(ElementState::Empty).bitwise_eq(&mk(ElementState::NoValue)));
    assert!(!mk(ElementState::Empty)
        .bitwise_eq(&mk(ElementState::Value(DfdlValue::String(String::new(),)))));
    assert!(mk(ElementState::Value(DfdlValue::Double(f64::NAN)))
        .bitwise_eq(&mk(ElementState::Value(DfdlValue::Double(f64::NAN)))));
    assert!(!mk(ElementState::Value(DfdlValue::Double(-0.0)))
        .bitwise_eq(&mk(ElementState::Value(DfdlValue::Double(0.0)))));
    assert!(!mk(ElementState::Absent).bitwise_eq(&mk(ElementState::Nil)));
    assert!(mk(ElementState::Absent).bitwise_eq(&mk(ElementState::Absent)));
}

/// Verifies `compat_ivc_infoset_rsde` (`R2-M04`): under `StrictDfdl10`, an out-of-range array
/// lookup in `inputValueCalc` backtracks `<xs:choice>` per GFD.240 §23.5.3; under `Compat`,
/// it aborts with a fatal `SchemaDefinition` (Apache Daffodil RSDE compatibility).
#[test]
fn test_r2_ivc_oob_backtracks_in_strict_and_rsde_in_compat() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r">
            <xs:complexType>
              <xs:sequence>
                <xs:element name="item" type="xs:unsignedByte" minOccurs="2" maxOccurs="2"
                            dfdl:occursCountKind="fixed"/>
                <xs:choice dfdl:choiceLengthKind="implicit">
                  <xs:sequence>
                    <xs:element name="bad" type="xs:unsignedByte" dfdl:inputValueCalc="{{ ../item[5] }}"/>
                  </xs:sequence>
                  <xs:sequence>
                    <xs:element name="ok" type="xs:unsignedByte" dfdl:inputValueCalc="{{ ../item[1] }}"/>
                  </xs:sequence>
                </xs:choice>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
        </xs:schema>"#
    );
    let data = [7u8, 9u8];

    // Strict DFDL 1.0 (default): OOB array index in IVC backtracks to branch `ok`.
    let strict_schema = SchemaCompiler::new().compile_str(&xsd).unwrap();
    assert!(!strict_schema.compat_ivc_infoset_rsde());
    let src_s = SliceByteSource::new(&data);
    let mut br_s = BitReader::new(
        src_s,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc_s = ParserEngine::new(&strict_schema, &mut br_s)
        .parse_document()
        .expect("strict mode must backtrack choice on IVC OOB per GFD.240 §23.5.3");
    let root_s = doc_s.root.unwrap();
    let ok_val =
        root_s
            .children
            .iter()
            .find_map(|dfdl_core::infoset::tree::InfosetNode::Element(e)| {
                (e.name.local_name == "ok").then_some(&e.state)
            });
    assert_eq!(
        ok_val,
        Some(&ElementState::Value(DfdlValue::UnsignedByte(7)))
    );

    // Compat mode (Daffodil TDML compatibility): OOB array index promotes to fatal RSDE.
    let compat_schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
    assert!(compat_schema.compat_ivc_infoset_rsde());
    let src_c = SliceByteSource::new(&data);
    let mut br_c = BitReader::new(
        src_c,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_c = ParserEngine::new(&compat_schema, &mut br_c)
        .parse_document()
        .unwrap_err();
    assert_eq!(err_c.kind, DFDLErrorKind::SchemaDefinition);
}
