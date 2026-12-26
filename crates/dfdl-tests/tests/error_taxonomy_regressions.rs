//! Integration tests verifying the coupled two-level [`ErrorClass`] taxonomy across
//! Schema Definition Errors (`SdeKind`), runtime Parse errors (`ParseKind`), runtime
//! Unparse errors (`UnparseKind`), Validation errors (`ValidationKind`), and
//! Implementation Limits (`LimitKind`), including `R3-M03` (`NotSimpleValue` fatal SDE).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use dfdl_core::error::{
    DFDLErrorKind, ErrorClass, LimitKind, ParseKind, SdeKind, UnparseKind, ValidationKind,
};
use dfdl_core::expr::variables::VariableMap;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement};
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::{BitOrder, BitReader, BitWriter, ByteOrder, SliceByteSource, VecByteSink};
use dfdl_core::kernel::layer::{Layer, LayerParseContext};
use dfdl_core::types::QName;
use dfdl_layers::fixed_length::FixedLengthLayer;
use dfdl_layers::MAX_LAYER_BUFFER_LEN;
use dfdl_parser::{ParserEngine, ValidationMode};
use dfdl_schema::SchemaCompiler;
use dfdl_unparser::UnparserEngine;

/// Strict-compatible binary base format shared across inline test schemas.
const BIN_BASE_FMT: &str = r#"representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" floating="no" initiator="" terminator="" separator="" initiatedContent="no" sequenceKind="ordered" lengthKind="implicit" lengthUnits="bytes" encoding="ISO-8859-1" encodingErrorPolicy="error" fillByte="%#r00;" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" binaryBooleanTrueRep="" binaryBooleanFalseRep="0""#;

/// Strict-compatible text base format shared across inline test schemas.
const TEXT_BASE_FMT: &str = r#"representation="text" encoding="US-ASCII" encodingErrorPolicy="error" textBidi="no" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" floating="no" initiator="" terminator="" separator="" initiatedContent="no" sequenceKind="ordered" lengthKind="delimited" textPadKind="none" textTrimKind="none" textStringJustification="left" truncateSpecifiedLengthString="no" ignoreCase="no" outputNewLine="%LF;" emptyValueDelimiterPolicy="both" escapeSchemeRef="" separatorPosition="infix" separatorSuppressionPolicy="trailingEmpty" documentFinalTerminatorCanBeMissing="yes" fillByte="%#r20;""#;

/// Verifies Level-2 `SdeKind` classifications including `R3-M03` (`NotSimpleValue`).
#[test]
fn test_taxonomy_sde_subtypes_and_r3_m03_not_simple_value() {
    // 1. Malformed XML schema -> MalformedSchemaXml.
    let err_xml = SchemaCompiler::new()
        .compile_str("<xs:schema><unclosed>")
        .unwrap_err();
    assert_eq!(err_xml.kind, DFDLErrorKind::SchemaDefinition);
    assert_eq!(err_xml.sde_kind(), Some(SdeKind::MalformedSchemaXml));

    // 2. Missing mandatory property under StrictDfdl10 -> MissingRequiredProperty.
    let xsd_missing = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                    xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:element name="a" type="xs:int"/>
    </xs:schema>"#;
    let err_missing = SchemaCompiler::new().compile_str(xsd_missing).unwrap_err();
    assert_eq!(
        err_missing.sde_kind(),
        Some(SdeKind::MissingRequiredProperty)
    );

    // 3. Invalid lengthPattern regex -> InvalidRegex.
    let xsd_regex = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {TEXT_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="a" type="xs:string" dfdl:lengthKind="pattern" dfdl:lengthPattern="[unclosed"/>
        </xs:schema>"#
    );
    let err_regex = SchemaCompiler::new().compile_str(&xsd_regex).unwrap_err();
    assert_eq!(err_regex.sde_kind(), Some(SdeKind::InvalidRegex));

    // 4. Invalid textNumberPattern -> InvalidNumberPattern.
    let xsd_num_pat = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {TEXT_BASE_FMT} textNumberRep="standard" textNumberCheckPolicy="lax"
                         textNumberPadCharacter="%SP;" textNumberJustification="right"
                         textNumberRounding="explicit" textNumberRoundingMode="roundHalfEven"
                         textNumberRoundingIncrement="0" textStandardDecimalSeparator="."
                         textStandardGroupingSeparator="," textStandardExponentRep="E"
                         textStandardZeroRep="" textStandardInfinityRep="Inf"
                         textStandardNaNRep="NaN"/>
          </xs:appinfo></xs:annotation>
          <xs:element name="n" type="xs:int" dfdl:textNumberPattern=";00"/>
        </xs:schema>"#
    );
    let err_np = SchemaCompiler::new().compile_str(&xsd_num_pat).unwrap_err();
    assert_eq!(err_np.sde_kind(), Some(SdeKind::InvalidNumberPattern));

    // 5. Disallowed extension under `disallow_extensions = true` -> DisallowedExtension.
    let xsd_ext = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="b" type="xs:anyURI" dfdlx:objectKind="bytes" dfdl:lengthKind="explicit" dfdl:length="1"/>
        </xs:schema>"#
    );
    let err_ext = SchemaCompiler::new()
        .with_disallow_extensions(true)
        .compile_str(&xsd_ext)
        .unwrap_err();
    assert_eq!(err_ext.sde_kind(), Some(SdeKind::DisallowedExtension));

    // 6. R3-M03: `inputValueCalc` reading a complex element aborts `<xs:choice>` with
    //    `SchemaDefinition(SdeKind::NotSimpleValue)` even under StrictDfdl10.
    let xsd_nsv = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r">
            <xs:complexType>
              <xs:sequence>
                <xs:element name="cx"><xs:complexType><xs:sequence>
                  <xs:element name="inner" type="xs:unsignedByte"/>
                </xs:sequence></xs:complexType></xs:element>
                <xs:choice dfdl:choiceLengthKind="implicit">
                  <xs:sequence>
                    <xs:element name="bad" type="xs:int" dfdl:inputValueCalc="{{ ../cx }}"/>
                  </xs:sequence>
                  <xs:sequence>
                    <xs:element name="ok" type="xs:int" dfdl:inputValueCalc="{{ 42 }}"/>
                  </xs:sequence>
                </xs:choice>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
        </xs:schema>"#
    );
    let sch_nsv = SchemaCompiler::new().compile_str(&xsd_nsv).unwrap();
    let mut br = BitReader::new(
        SliceByteSource::new(&[1u8]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_nsv = ParserEngine::new(&sch_nsv, &mut br)
        .parse_document()
        .unwrap_err();
    assert_eq!(err_nsv.kind, DFDLErrorKind::SchemaDefinition);
    assert_eq!(err_nsv.sde_kind(), Some(SdeKind::NotSimpleValue));
}

/// Verifies runtime `ParseKind`, `UnparseKind`, `ValidationKind`, and `LimitKind` subtypes.
#[test]
fn test_taxonomy_runtime_parse_unparse_validation_and_limits() {
    // 1. Parse InsufficientData.
    let xsd_bin = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="n" type="xs:unsignedInt"/>
        </xs:schema>"#
    );
    let sch_bin = SchemaCompiler::new().compile_str(&xsd_bin).unwrap();
    let mut br_eof = BitReader::new(
        SliceByteSource::new(&[0x01]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_eof = ParserEngine::new(&sch_bin, &mut br_eof)
        .parse_document()
        .unwrap_err();
    assert_eq!(err_eof.parse_kind(), Some(ParseKind::InsufficientData));

    // 2. Parse AssertionFailed.
    let xsd_assert = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="n" type="xs:unsignedByte">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:assert test="{{ . eq 99 }}"/>
            </xs:appinfo></xs:annotation>
          </xs:element>
        </xs:schema>"#
    );
    let sch_assert = SchemaCompiler::new().compile_str(&xsd_assert).unwrap();
    let mut br_assert = BitReader::new(
        SliceByteSource::new(&[1u8]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_assert = ParserEngine::new(&sch_assert, &mut br_assert)
        .parse_document()
        .unwrap_err();
    assert_eq!(err_assert.parse_kind(), Some(ParseKind::AssertionFailed));

    // 3. Parse FnError (XPath `fn:error()`).
    let xsd_fnerr = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:fn="http://www.w3.org/2005/xpath-functions">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="n" type="xs:unsignedByte" dfdl:inputValueCalc="{{ fn:error() }}"/>
        </xs:schema>"#
    );
    let sch_fnerr = SchemaCompiler::new().compile_str(&xsd_fnerr).unwrap();
    let mut br_fnerr = BitReader::new(
        SliceByteSource::new(&[]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_fnerr = ParserEngine::new(&sch_fnerr, &mut br_fnerr)
        .parse_document()
        .unwrap_err();
    assert_eq!(err_fnerr.parse_kind(), Some(ParseKind::FnError));

    // 4. Parse SeparatorMismatch.
    let xsd_sep = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {TEXT_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType>
            <xs:sequence dfdl:separator=",">
              <xs:element name="a" type="xs:string"/>
              <xs:element name="b" type="xs:string"/>
            </xs:sequence>
          </xs:complexType></xs:element>
        </xs:schema>"#
    );
    let sch_sep = SchemaCompiler::new().compile_str(&xsd_sep).unwrap();
    let mut br_sep = BitReader::new(
        SliceByteSource::new(b"hello"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_sep = ParserEngine::new(&sch_sep, &mut br_sep)
        .parse_document()
        .unwrap_err();
    assert_eq!(err_sep.parse_kind(), Some(ParseKind::SeparatorMismatch));

    // 5. Validation error under ValidationMode::Full.
    let xsd_val = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="n">
            <xs:simpleType><xs:restriction base="xs:unsignedByte">
              <xs:maxInclusive value="10"/>
            </xs:restriction></xs:simpleType>
          </xs:element>
        </xs:schema>"#
    );
    let sch_val = SchemaCompiler::new().compile_str(&xsd_val).unwrap();
    let mut br_val = BitReader::new(
        SliceByteSource::new(&[50u8]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut p_val = ParserEngine::new(&sch_val, &mut br_val);
    p_val.set_validation_mode(ValidationMode::Full);
    let err_val = p_val.parse_document().unwrap_err();
    assert_eq!(err_val.kind, DFDLErrorKind::Validation);
    assert!(matches!(
        err_val.class(),
        ErrorClass::Validation(ValidationKind::FacetRange)
    ));

    // 6. Unparse BlobUriInvalid & BlobReadFailed.
    let xsd_blob = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {BIN_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:element name="b" type="xs:anyURI" dfdlx:objectKind="bytes" dfdl:lengthKind="explicit" dfdl:length="4"/>
        </xs:schema>"#
    );
    let sch_blob = SchemaCompiler::compat().compile_str(&xsd_blob).unwrap();
    let doc_http = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("b"),
        ElementState::Value(DfdlValue::String("http://example.com/x".into())),
    ));
    let mut s1 = VecByteSink::new();
    let mut w1 = BitWriter::new(
        &mut s1,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_http = UnparserEngine::new(&sch_blob, &mut w1)
        .unparse_document(&doc_http)
        .unwrap_err();
    assert_eq!(err_http.unparse_kind(), Some(UnparseKind::BlobUriInvalid));

    let doc_miss = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("b"),
        ElementState::Value(DfdlValue::String("file:///no_such_blob_tax_xyz.bin".into())),
    ));
    let mut s2 = VecByteSink::new();
    let mut w2 = BitWriter::new(
        &mut s2,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_miss = UnparserEngine::new(&sch_blob, &mut w2)
        .unparse_document(&doc_miss)
        .unwrap_err();
    assert_eq!(err_miss.unparse_kind(), Some(UnparseKind::BlobReadFailed));

    // 7. ImplementationLimit subtypes: SchemaBytes and LayerBufferLen.
    let err_sb = SchemaCompiler::new()
        .with_max_schema_bytes(16)
        .compile_str(&xsd_bin)
        .unwrap_err();
    assert_eq!(err_sb.limit_kind(), Some(LimitKind::SchemaBytes));

    let mut fl_vars = VariableMap::new();
    let fl_q = QName::with_namespace(
        "urn:org.apache.daffodil.layers.fixedLength",
        "fixedLength",
        None,
    );
    fl_vars.define_variable(
        fl_q,
        DfdlSimpleType::Long,
        Some(DfdlValue::Long(
            i64::try_from(MAX_LAYER_BUFFER_LEN + 1).unwrap(),
        )),
    );
    let mut fl_ctx = LayerParseContext {
        variable_map: &mut fl_vars,
        bit_limit: None,
        current_position: 0,
    };
    let Err(err_lb) = FixedLengthLayer.parse_wrap(&[], &mut fl_ctx) else {
        panic!("FixedLengthLayer must reject lengths > MAX_LAYER_BUFFER_LEN");
    };
    assert_eq!(err_lb.limit_kind(), Some(LimitKind::LayerBufferLen));
}
