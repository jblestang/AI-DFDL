//! Fuzz target exercising `dfdl_parser::ParserEngine` and `dfdl_unparser::UnparserEngine`.

#![no_main]

use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::limits::ResourceLimits;
use dfdl_parser::ParserEngine;
use dfdl_schema::SchemaCompiler;
use dfdl_sir::semantic::SemanticSchema;
use dfdl_unparser::UnparserEngine;
use libfuzzer_sys::fuzz_target;

/// Compiles a small set of representative schemas covering binary, text, arrays, and choices.
fn build_compiled_schemas() -> Vec<SemanticSchema> {
    let xsds = [
            // Fixed binary header + choice payload.
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                                 alignment="8" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
                                 encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                                 binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                                 sequenceKind="ordered" initiatedContent="no"
                                 initiator="" terminator="" separator="" floating="no"
                                 leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="pkt"><xs:complexType><xs:sequence>
                    <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
                    <xs:choice dfdl:choiceDispatchKey="{ xs:string(./tag) }">
                        <xs:element name="a" type="xs:unsignedShort" dfdl:length="2" dfdl:choiceBranchKey="1"/>
                        <xs:element name="b" type="xs:string" dfdl:length="4" dfdl:choiceBranchKey="2"/>
                    </xs:choice>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // Delimited text sequence with repeating array.
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="text" encoding="UTF-8" encodingErrorPolicy="replace"
                                 byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                                 alignment="1" alignmentUnits="bytes" lengthKind="delimited"
                                 sequenceKind="ordered" initiatedContent="no"
                                 initiator="" terminator="" separator=""
                                 textPadKind="none" textTrimKind="none" fillByte="%#r20;"
                                 floating="no" leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="csv"><xs:complexType><xs:sequence dfdl:separator="," dfdl:separatorPosition="infix">
                    <xs:element name="item" type="xs:string" minOccurs="0" maxOccurs="16" dfdl:occursCountKind="parsed"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        ];
        xsds.iter()
            .filter_map(|x| SchemaCompiler::compat().compile_str(x).ok())
            .collect()
}

thread_local! {
    static SCHEMAS: Vec<SemanticSchema> = build_compiled_schemas();
}

fuzz_target!(|data: &[u8]| {
    let Some((&selector, payload)) = data.split_first() else {
        return;
    };
    SCHEMAS.with(|schemas| {
        let Some(schema) = schemas.get(usize::from(selector) % schemas.len().max(1)) else {
            return;
        };
        // Enforce tight limits so fuzzed payloads never exhaust memory or runtime.
        let mut limits = ResourceLimits::default();
        limits.max_array_occurrences = 32;
        limits.max_nesting_depth = 32;
        let mut reader = BitReader::new(
            SliceByteSource::new(payload),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser = ParserEngine::new(schema, &mut reader);
        parser.set_limits(limits);
        if let Ok(doc) = parser.parse_document() {
            // Round-trip successful parses through the unparser without expecting byte identity.
            let mut writer = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut unparser = UnparserEngine::new(schema, &mut writer);
            unparser.set_limits(limits);
            let _ = unparser.unparse_document(&doc);
        }
    });
});
