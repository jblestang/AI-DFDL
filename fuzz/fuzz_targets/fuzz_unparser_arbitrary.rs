#![no_main]
//! Fuzz target exercising `UnparserEngine` on arbitrary `InfosetDocument` trees.

use libfuzzer_sys::fuzz_target;

use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::DfdlValue;
use dfdl_core::io::{BitOrder, BitWriter, ByteOrder, VecByteSink};
use dfdl_core::limits::ResourceLimits;
use dfdl_core::types::QName;
use dfdl_schema::SchemaCompiler;
use dfdl_unparser::UnparserEngine;

const SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
      alignment="1" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
      encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
      binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
      sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
      floating="no" leadingSkip="0" trailingSkip="0"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="r"><xs:complexType><xs:sequence>
    <xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/>
    <xs:element name="b" type="xs:string" dfdl:representation="text" dfdl:alignment="8" dfdl:alignmentUnits="bits" dfdl:length="4" dfdl:textPadKind="padChar" dfdl:textStringPadCharacter="%SP;" dfdl:textStringJustification="left" dfdl:truncateSpecifiedLengthString="no"/>
  </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#;

fuzz_target!(|data: &[u8]| {
    if let Ok(schema) = SchemaCompiler::compat().compile_str(SCHEMA) {
        let a_val = data.first().copied().unwrap_or(0);
        let b_str = core::str::from_utf8(data.get(1..).unwrap_or(&[])).unwrap_or("");
        let mut root = InfosetElement::complex(QName::local("r"));
        root.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::Value(DfdlValue::UnsignedByte(a_val)),
        )));
        root.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("b"),
            ElementState::Value(DfdlValue::String(b_str.to_string())),
        )));
        let doc = InfosetDocument::with_root(root);
        let sink = VecByteSink::with_max_bytes(4096);
        let mut writer = BitWriter::new(sink, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let _ = UnparserEngine::new(&schema, &mut writer)
            .with_limits(ResourceLimits::default())
            .unparse_document(&doc);
    }
});
