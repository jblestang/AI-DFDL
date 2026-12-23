#![no_main]
//! Fuzz target exercising `JitCompiler` and `HybridRuntime` on arbitrary binary payloads.

use libfuzzer_sys::fuzz_target;

use dfdl_jit::{HybridRuntime, JitCompiler};
use dfdl_schema::SchemaCompiler;

const FIXED_SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
    xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
      alignment="1" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
      encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
      binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
      sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
      floating="no" leadingSkip="0" trailingSkip="0"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="pkt"><xs:complexType><xs:sequence>
    <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
    <xs:element name="a" type="xs:unsignedShort" dfdl:length="2"/>
    <xs:element name="b" type="xs:unsignedInt" dfdl:length="4"/>
  </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#;

fuzz_target!(|data: &[u8]| {
    if let Ok(schema) = SchemaCompiler::compat().compile_str(FIXED_SCHEMA) {
        if let Ok(dec) = JitCompiler::compile(&schema, None) {
            let mut rec = vec![0u8; dec.record_size()];
            let _ = dec.decode(data, &mut rec);
        }
        let hybrid = HybridRuntime::new(&schema);
        if let Ok(doc) = hybrid.parse_document(data) {
            let _ = hybrid.unparse_document(&doc);
        }
    }
});
