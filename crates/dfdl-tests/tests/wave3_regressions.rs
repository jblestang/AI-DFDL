//! Wave 3 audit regression tests exercising end-to-end parser/unparser behavior
//! for `AUD-13`, `AUD-18`, and `AUD-19`.

#![allow(clippy::unwrap_used)]

use dfdl_core::error::DFDLErrorKind;
use dfdl_core::infoset::tree::InfosetBuilder;
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_parser::ParserEngine;
use dfdl_schema::compiler::SchemaCompiler;
use dfdl_unparser::UnparserEngine;

/// Baseline GFD.240 format attributes for strict-mode test schemas.
const BASE_FMT: &str = r##"alignment="1" alignmentUnits="bytes" binaryFloatRep="ieee"
  binaryNumberCheckPolicy="lax" binaryNumberRep="binary" bitOrder="mostSignificantBitFirst"
  byteOrder="bigEndian" calendarCenturyStart="53" calendarCheckPolicy="strict"
  calendarDaysInFirstWeek="4" calendarFirstDayOfWeek="Sunday" calendarLanguage="en"
  documentFinalTerminatorCanBeMissing="no" emptyElementParsePolicy="treatAsEmpty"
  emptyValueDelimiterPolicy="both" encoding="US-ASCII" encodingErrorPolicy="replace"
  escapeSchemeRef="" extraEscapedCharacters="" fillByte="%#r20;" floating="no"
  ignoreCase="no" initiatedContent="no" initiator="" leadingSkip="0" lengthKind="explicit"
  lengthUnits="bytes" occursCountKind="implicit" outputNewLine="%LF;" representation="text"
  separator="" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty"
  sequenceKind="ordered" terminator="" textBidi="no" textNumberCheckPolicy="lax"
  textNumberPattern="#,##0.###;-#,##0.###" textNumberRep="standard"
  textNumberRounding="pattern" textPadKind="none" textStandardBase="10"
  textStandardDecimalSeparator="." textStandardGroupingSeparator=","
  textStandardZeroRep="" textTrimKind="none" trailingSkip="0"
  truncateSpecifiedLengthString="no""##;

/// Verifies `nilKind="logicalValue"` on a `dfdlx:repType` element matches the mapped
/// logical value on parse and maps the logical nil back to the wire representation
/// on unparse (`AUD-13`).
#[test]
fn test_aud13_logical_nil_on_reptype_round_trips() {
    let xml = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
             xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
             xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
             <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
               <dfdl:format {BASE_FMT}/>
             </xs:appinfo></xs:annotation>
             <xs:simpleType name="repU8" dfdl:representation="binary" dfdl:lengthKind="implicit">
               <xs:restriction base="xs:unsignedByte"/>
             </xs:simpleType>
             <xs:simpleType name="codeT" dfdlx:repType="repU8">
               <xs:restriction base="xs:string">
                 <xs:enumeration value="NONE" dfdlx:repValues="0"/>
                 <xs:enumeration value="ONE" dfdlx:repValues="1"/>
               </xs:restriction>
             </xs:simpleType>
             <xs:element name="root" type="codeT" nillable="true"
               dfdl:nilKind="logicalValue" dfdl:nilValue="NONE"/>
           </xs:schema>"#
    );
    let sch = SchemaCompiler::new().compile_str(&xml).unwrap();
    let mut rd = BitReader::new(
        SliceByteSource::new(&[0x00]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
    let root = doc.root.as_ref().unwrap();
    assert_eq!(root.state, dfdl_core::infoset::ElementState::Nil);

    let mut wr = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch, &mut wr)
        .unparse_document(&doc)
        .unwrap();
    assert_eq!(wr.into_sink().into_vec(), vec![0x00]);
}

/// Verifies `try_parse_nil` rejects dynamic `%WSP*;` initiator under
/// `dfdl:initiatedContent="yes"` with `DFDLErrorKind::SchemaDefinition` (`AUD-13`).
#[test]
fn test_aud13_dynamic_wsp_star_nil_initiator_rejected() {
    let xml = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
             xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
             <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
               <dfdl:format {BASE_FMT}/>
             </xs:appinfo></xs:annotation>
             <xs:element name="root"><xs:complexType>
               <xs:sequence dfdl:initiatedContent="yes">
                 <xs:element name="hdr" type="xs:string" dfdl:length="5"/>
                 <xs:element name="val" type="xs:string" nillable="true"
                   dfdl:nilKind="literalValue" dfdl:nilValue="N"
                   dfdl:nilValueDelimiterPolicy="both"
                   dfdl:initiator="{{ ../hdr }}" dfdl:length="1"/>
               </xs:sequence>
             </xs:complexType></xs:element>
           </xs:schema>"#
    );
    // Avoid `hdr` failing initiatedContent itself by giving it a literal initiator.
    let xml = xml.replace(
        r#"<xs:element name="hdr" type="xs:string" dfdl:length="5"/>"#,
        r#"<xs:element name="hdr" type="xs:string" dfdl:initiator="H" dfdl:length="6"/>"#,
    );
    let sch = SchemaCompiler::new().compile_str(&xml).unwrap();
    let mut rd = BitReader::new(
        SliceByteSource::new(b"H%WSP*;N"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err = ParserEngine::new(&sch, &mut rd)
        .parse_document()
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
}

/// Verifies `ParserEngine::parse_document_into` strips hidden groups automatically so callers
/// never observe `dfdl:hiddenGroupRef` subtrees in `builder.take_document()` (`AUD-18`).
#[test]
fn test_aud18_parse_document_into_strips_hidden_groups() {
    let xml = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
             xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
             <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
               <dfdl:format {BASE_FMT}/>
             </xs:appinfo></xs:annotation>
             <xs:group name="hg"><xs:sequence>
               <xs:element name="pad" type="xs:string" default="X" dfdl:length="1"/>
             </xs:sequence></xs:group>
             <xs:element name="root"><xs:complexType><xs:sequence>
               <xs:sequence dfdl:hiddenGroupRef="hg"/>
               <xs:element name="vis" type="xs:string" dfdl:length="1"/>
             </xs:sequence></xs:complexType></xs:element>
           </xs:schema>"#
    );
    let sch = SchemaCompiler::new().compile_str(&xml).unwrap();
    let mut rd = BitReader::new(
        SliceByteSource::new(b"XY"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut builder = InfosetBuilder::new();
    ParserEngine::new(&sch, &mut rd)
        .parse_document_into(&mut builder)
        .unwrap();
    // Call `take_document()` directly WITHOUT `.into_stripped_hidden()`.
    let doc = builder.take_document().unwrap();
    assert!(
        !dfdl_core::infoset::tree::InfosetDocument::has_hidden_elements(doc.root.as_ref().unwrap())
    );
    let root = doc.root.unwrap();
    assert_eq!(root.children.len(), 1);
}

/// Verifies fatal non-`Parse` errors inside complex occurrences are NOT prefixed with
/// `"Parse Error:"` (`AUD-19`).
#[test]
fn test_aud19_complex_fatal_error_not_double_prefixed_with_parse_error() {
    let xml = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
             xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
             <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
               <dfdl:format {BASE_FMT}/>
             </xs:appinfo></xs:annotation>
             <xs:element name="root"><xs:complexType><xs:sequence>
               <xs:element name="dt" type="xs:date" dfdl:length="11"
                 dfdl:calendarPatternKind="implicit" dfdl:calendarTimeZone="UTC"/>
             </xs:sequence></xs:complexType></xs:element>
           </xs:schema>"#
    );
    let sch = SchemaCompiler::new().compile_str(&xml).unwrap();
    let mut rd = BitReader::new(
        SliceByteSource::new(b"10000-01-01"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err = ParserEngine::new(&sch, &mut rd)
        .parse_document()
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::ImplementationLimit);
    assert!(
        !err.message.as_str().starts_with("Parse Error: Failed to populate"),
        "fatal ImplementationLimit must not be prefixed with 'Parse Error: Failed to populate', got: {}",
        err.message.as_str()
    );
}
