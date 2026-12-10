//! Unit tests for the TDML parser, runner, document assembly, and infoset verifier.

use alloc::format;
use alloc::string::{String, ToString};

use dfdl_core::error::DFDLResult;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::io::bitstream::BitReader;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::ParserEngine;
use dfdl_core::types::QName;
use dfdl_schema::SchemaCompiler;

use super::parser::read_xml_file_to_string;
use super::*;

    /// Parses `n` one-byte occurrences of an unbounded array under an optional `maxOccursBounds`.
    fn parse_n(n: usize, bound: Option<usize>) -> DFDLResult<InfosetDocument> {
        let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="explicit" representation="binary"/>
            <xs:element name="r"><xs:complexType><xs:sequence>
              <xs:element name="a" type="xs:unsignedByte" dfdl:length="1" minOccurs="0" maxOccurs="unbounded" dfdl:occursCountKind="parsed"/>
            </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#;
        let schema = SchemaCompiler::new()
            .with_max_occurs_bounds(bound)
            .compile_str(xml)
            .unwrap();
        let bytes = alloc::vec![7u8; n];
        let mut reader = BitReader::new(
            SliceByteSource::new(&bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        reader.set_bit_limit(Some(n * 8));
        ParserEngine::new(&schema, &mut reader).parse_document()
    }

    /// The tunable errors only when more occurrences remain beyond the bound.
    #[test]
    fn test_max_occurs_bounds_tunable() {
        assert!(parse_n(5, None).is_ok());
        assert!(parse_n(3, Some(3)).is_ok());
        assert!(parse_n(4, Some(3)).is_err());
        let err = parse_n(5, Some(3)).unwrap_err();
        assert!(err.message.to_string().contains("maxOccursBounds"));
        assert!(parse_n(2, Some(3)).is_ok());
    }

    /// With the tunable on, a text element lacking `encodingErrorPolicy` is a schema error;
    /// defining the property (or leaving the tunable off) compiles fine.
    #[test]
    fn test_require_encoding_error_policy_tunable() {
        let schema = |policy: &str| {
            alloc::format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format representation="text" lengthKind="explicit" encoding="US-ASCII" {policy}/>
                <xs:element name="r" type="xs:string" dfdl:length="1"/>
            </xs:schema>"#
            )
        };
        let strict = SchemaCompiler::new().with_require_encoding_error_policy(true);
        let err = strict.compile_str(&schema("")).unwrap_err();
        assert!(err
            .message
            .to_string()
            .contains("encodingErrorPolicy is not defined"));
        assert!(strict
            .compile_str(&schema("encodingErrorPolicy=\"replace\""))
            .is_ok());
        assert!(SchemaCompiler::new().compile_str(&schema("")).is_ok());
    }

    /// `requireTextBidiProperty` / `requireFloatingProperty` reject text elements lacking the property.
    #[test]
    fn test_require_text_bidi_and_floating_tunables() {
        let schema = |extra: &str| {
            alloc::format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format representation="text" lengthKind="explicit" encoding="US-ASCII" {extra}/>
                <xs:element name="r" type="xs:string" dfdl:length="1"/>
            </xs:schema>"#
            )
        };
        let bidi = SchemaCompiler::new().with_require_text_bidi(true);
        let err = bidi.compile_str(&schema("floating=\"no\"")).unwrap_err();
        assert!(err.message.to_string().contains("textBidi is not defined"));
        assert!(bidi.compile_str(&schema("textBidi=\"no\"")).is_ok());
        let fl = SchemaCompiler::new().with_require_floating(true);
        let err = fl.compile_str(&schema("textBidi=\"no\"")).unwrap_err();
        assert!(err.message.to_string().contains("floating is not defined"));
        assert!(fl.compile_str(&schema("floating=\"no\"")).is_ok());
        assert!(SchemaCompiler::new().compile_str(&schema("")).is_ok());
    }

    /// Compiles `body` (a root element) with a text/delimited default format and parses `data`.
    fn parse_text(body: &str, data: &str) -> DFDLResult<InfosetDocument> {
        let xml = alloc::format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text" encoding="UTF-8" textNumberRep="standard" textStandardDecimalSeparator="." textStandardGroupingSeparator="," initiator="" terminator="" separator=""/>
            {body}
        </xs:schema>"#
        );
        let schema = SchemaCompiler::new().compile_str(&xml).unwrap();
        let bytes = data.as_bytes();
        let mut reader = BitReader::new(
            SliceByteSource::new(bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        reader.set_bit_limit(Some(bytes.len() * 8));
        ParserEngine::new(&schema, &mut reader).parse_document()
    }

    /// With several matching initiator alternatives the longest is consumed (DFDL §12.3.2).
    #[test]
    fn test_longest_delimiter_alternative_wins() {
        let body = r#"<xs:element name="r" type="xs:int" dfdl:initiator="{{ {{ ["/>"#;
        assert!(
            parse_text(body, "{{12").is_ok(),
            "the two-char alternative is longer"
        );
        assert!(parse_text(body, "{12").is_ok());
        assert!(parse_text(body, "[12").is_ok());
    }

    /// occursCountKind="parsed" parses past maxOccurs; `implicit` stops at it.
    #[test]
    fn test_parsed_occurs_ignores_max_occurs() {
        let body = |kind: &str| {
            alloc::format!(
                r#"<xs:element name="r"><xs:complexType><xs:sequence dfdl:separator="|">
                <xs:element name="a" type="xs:int" maxOccurs="2" dfdl:occursCountKind="{kind}"/>
                </xs:sequence></xs:complexType></xs:element>"#
            )
        };
        assert!(parse_text(&body("parsed"), "1|2|3|4").is_ok());
        assert!(parse_text(&body("implicit"), "1|2|3|4").is_err());
    }
    /// A sequence takes its separator from the schema-level default dfdl:format (DFDL §7.1).
    #[test]
    fn test_sequence_inherits_default_format_separator() {
        let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text" encoding="UTF-8" textNumberRep="standard" initiator="" terminator="" separator="." occursCountKind="parsed"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="e1"><xs:complexType><xs:sequence>
                <xs:element name="inty" type="xs:int" maxOccurs="unbounded"/>
                </xs:sequence></xs:complexType></xs:element></xs:schema>"#;
        let schema = SchemaCompiler::new().compile_str(xml).unwrap();
        let bytes = b"1.2.3";
        let mut reader = BitReader::new(
            SliceByteSource::new(bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        reader.set_bit_limit(Some(40));
        let r = ParserEngine::new(&schema, &mut reader).parse_document();
        let doc = r.unwrap();
        let count = doc.root.as_ref().map_or(0, |e| e.children.len());
        assert_eq!(count, 3);
    }

    /// Returns the text of the first child of the root of a parsed document.
    fn first_child_text(doc: &InfosetDocument) -> String {
        let root = doc.root.as_ref().unwrap();
        match root.state {
            ElementState::Value(ref v) => alloc::format!("{v}"),
            _ => String::new(),
        }
    }

    /// xs:integer accepts an all-zero fraction beyond i64 range and rejects a non-zero one.
    #[test]
    fn test_integer_text_pattern_zero_fraction() {
        let body =
            r####"<xs:element name="n" type="xs:integer" dfdl:textNumberPattern="###0.0##"/>"####;
        let doc = parse_text(body, "9223372036854775808.000").unwrap();
        assert_eq!(first_child_text(&doc), "9223372036854775808");
        assert!(parse_text(body, "12.5").is_err());
    }

    /// Whitespace literals in a strict pattern's affixes are consumed with the number.
    #[test]
    fn test_strict_pattern_whitespace_affixes() {
        let body = r#"<xs:element name="n" type="xs:int" dfdl:textNumberCheckPolicy="strict" dfdl:textNumberPattern="    0000    "/>"#;
        let doc = parse_text(body, "    0052    ").unwrap();
        assert_eq!(first_child_text(&doc), "52");
    }

    /// Text in `x-dfdl-bits-lsbf` becomes one bit per character, least significant bit first.
    #[test]
    fn test_assemble_sub_byte_text_part() {
        let part = TdmlDocumentPart {
            part_type: String::from("text"),
            content: String::from("10110110"),
            bit_order: Some(String::from("LSBFirst")),
            byte_order: None,
            encoding: Some(String::from("x-dfdl-bits-lsbf")),
            replace_dfdl_entities: false,
        };
        let (bytes, bits) =
            TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[part], None).unwrap();
        assert_eq!((bytes, bits), (alloc::vec![0x6D], 8));
    }

    /// An LSBF + RTL bits part is read like a number: whole string reversed, bytes emitted LSB first.
    #[test]
    fn test_assemble_bits_part_lsbf_rtl() {
        let part = TdmlDocumentPart {
            part_type: String::from("bits"),
            content: String::from("1111 1 011| 010 001 11|101 11101"),
            bit_order: Some(String::from("LSBFirst")),
            byte_order: Some(String::from("RTL")),
            encoding: None,
            replace_dfdl_entities: false,
        };
        let (bytes, bits) =
            TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[part], None).unwrap();
        assert_eq!((bytes, bits), (alloc::vec![189, 71, 251], 24));
    }

    #[test]
    fn test_replace_dfdl_entities_in_text() {
        let input = "%CR;%LF;%LF;%CR;%SP;%HT;%NUL;%%%#x41;%#66;%#X43;normal";
        let out = TdmlRunner::replace_dfdl_entities_in_text(input).unwrap();
        assert_eq!(out, "\r\n\n\r \t\0%ABCnormal");

        // Lone percent or unclosed prefix without ';' remains literal, while malformed closed
        // numeric entities return an error instead of being silently dropped.
        assert_eq!(TdmlRunner::replace_dfdl_entities_in_text("%").unwrap(), "%");
        assert_eq!(TdmlRunner::replace_dfdl_entities_in_text("%#x").unwrap(), "%#x");
        assert!(TdmlRunner::replace_dfdl_entities_in_text("%#x;").is_err());
        assert!(TdmlRunner::replace_dfdl_entities_in_text("%#;").is_err());
        assert!(TdmlRunner::replace_dfdl_entities_in_text("%#xD800;").is_err());
    }

    #[test]
    fn test_assemble_document_parts_comprehensive() {
        // Hex and byte parts
        let hex_part = TdmlDocumentPart {
            part_type: String::from("hex"),
            content: String::from("DE AD BE EF"),
            bit_order: None,
            byte_order: None,
            encoding: None,
            replace_dfdl_entities: false,
        };
        let byte_part = TdmlDocumentPart {
            part_type: String::from("byte"),
            content: String::from("01 02"),
            bit_order: None,
            byte_order: None,
            encoding: None,
            replace_dfdl_entities: false,
        };
        let bytes = TdmlRunner::assemble_document_bytes(&[hex_part, byte_part]);
        assert_eq!(bytes, alloc::vec![0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02]);

        // Text part with entity replacement
        let text_part = TdmlDocumentPart {
            part_type: String::from("text"),
            content: String::from("Hello%SP;World"),
            bit_order: None,
            byte_order: None,
            encoding: Some(String::from("UTF-8")),
            replace_dfdl_entities: true,
        };
        let bytes_txt = TdmlRunner::assemble_document_bytes(&[text_part]);
        assert_eq!(bytes_txt, b"Hello World");

        // Bits part standard MSBF
        let bits_part = TdmlDocumentPart {
            part_type: String::from("bits"),
            content: String::from("10101010 01010101"),
            bit_order: Some(String::from("MSBFirst")),
            byte_order: None,
            encoding: None,
            replace_dfdl_entities: false,
        };
        let (bits_bytes, total_bits) =
            TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[bits_part], None).unwrap();
        assert_eq!((bits_bytes, total_bits), (alloc::vec![0xAA, 0x55], 16));

        // Missing file part -> Error
        let file_part = TdmlDocumentPart {
            part_type: String::from("file"),
            content: String::from("non_existent_file_xyz_123.bin"),
            bit_order: None,
            byte_order: None,
            encoding: None,
            replace_dfdl_entities: false,
        };
        let err = TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[file_part], None)
            .unwrap_err();
        assert!(err.to_string().contains("not found"));

        // Unknown documentPart type -> Error (P2-5)
        let other_part = TdmlDocumentPart {
            part_type: String::from("raw"),
            content: String::from("ABC"),
            bit_order: None,
            byte_order: None,
            encoding: None,
            replace_dfdl_entities: false,
        };
        let other_err = TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[other_part], None)
            .unwrap_err();
        assert!(other_err.to_string().contains("unknown documentPart type"));
    }

    #[test]
    fn test_parse_infoset_xml_and_comparison_edges() {
        // Nilled document
        let nil_xml = r#"<dfdlInfoset><root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true"/></dfdlInfoset>"#;
        let doc = TdmlRunner::parse_infoset_xml(nil_xml).unwrap();
        assert!(doc.root.as_ref().unwrap().state == ElementState::Nil);
        assert!(TdmlRunner::verify_infoset(&doc, nil_xml));

        // Invalid xsi:nil boolean -> error
        let bad_nil =
            r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="maybe"/>"#;
        assert!(TdmlRunner::parse_infoset_xml(bad_nil).is_err());

        // Simple nilled element with text content -> error
        let text_nil = r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true">content</root>"#;
        assert!(TdmlRunner::parse_infoset_xml(text_nil).is_err());

        // Complex nilled element with child element -> error
        let comp_nil = r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true"><child/></root>"#;
        assert!(TdmlRunner::parse_infoset_xml(comp_nil).is_err());

        // Parsed types: boolean, integer, long, string prefixes
        let types_xml = r#"<root>
          <b>true</b>
          <n>42</n>
          <big>999999999999</big>
          <s_lead>0123</s_lead>
          <s_plus>+0123</s_plus>
          <s>hello</s>
        </root>"#;
        let doc_types = TdmlRunner::parse_infoset_xml(types_xml).unwrap();
        assert!(TdmlRunner::verify_infoset(&doc_types, types_xml));

        // Compare stringified float literal: DfdlValue::String MUST NOT get float epsilon tolerance
        let f_str_doc1 = TdmlRunner::parse_infoset_xml("<root><f>1.00000001</f></root>").unwrap();
        let f_str_doc2 = TdmlRunner::parse_infoset_xml("<root><f>1.0</f></root>").unwrap();
        assert!(!TdmlRunner::compare_infoset_elements(
            f_str_doc1.root.as_ref().unwrap(),
            f_str_doc2.root.as_ref().unwrap()
        ));

        // Compare actual DfdlValue::Float (1e-6 tolerance) and DfdlValue::Double (1e-14 tolerance)
        let mut f32_doc = TdmlRunner::parse_infoset_xml("<root><f/></root>").unwrap();
        if let Some(dfdl_core::infoset::tree::InfosetNode::Element(ref mut f)) =
            f32_doc.root.as_mut().and_then(|r| r.children.first_mut())
        {
            f.state = ElementState::Value(dfdl_core::infoset::value::DfdlValue::Float(1.000_000_1));
        }
        assert!(TdmlRunner::compare_infoset_elements(
            f32_doc.root.as_ref().unwrap(),
            f_str_doc2.root.as_ref().unwrap()
        ));

        let mut f64_far_doc = TdmlRunner::parse_infoset_xml("<root><f/></root>").unwrap();
        if let Some(dfdl_core::infoset::tree::InfosetNode::Element(ref mut f)) =
            f64_far_doc.root.as_mut().and_then(|r| r.children.first_mut())
        {
            f.state = ElementState::Value(dfdl_core::infoset::value::DfdlValue::Double(1.000_000_1));
        }
        assert!(!TdmlRunner::compare_infoset_elements(
            f64_far_doc.root.as_ref().unwrap(),
            f_str_doc2.root.as_ref().unwrap()
        ));

        let mut f64_near_doc = TdmlRunner::parse_infoset_xml("<root><f/></root>").unwrap();
        if let Some(dfdl_core::infoset::tree::InfosetNode::Element(ref mut f)) =
            f64_near_doc.root.as_mut().and_then(|r| r.children.first_mut())
        {
            f.state = ElementState::Value(dfdl_core::infoset::value::DfdlValue::Double(1.0 + 1e-15));
        }
        assert!(TdmlRunner::compare_infoset_elements(
            f64_near_doc.root.as_ref().unwrap(),
            f_str_doc2.root.as_ref().unwrap()
        ));

        // Compare float mismatch
        let f_doc3 = TdmlRunner::parse_infoset_xml("<root><f>2.5</f></root>").unwrap();
        assert!(!TdmlRunner::compare_infoset_elements(
            f32_doc.root.as_ref().unwrap(),
            f_doc3.root.as_ref().unwrap()
        ));

        // Compare name mismatch
        let name_doc = TdmlRunner::parse_infoset_xml("<different/>").unwrap();
        assert!(!TdmlRunner::compare_infoset_elements(
            f32_doc.root.as_ref().unwrap(),
            name_doc.root.as_ref().unwrap()
        ));

        // Empty expected XML must fail verification rather than silently passing
        assert!(!TdmlRunner::verify_infoset(&doc_types, "   "));
    }

    #[test]
    fn test_tdml_suite_parsing_and_report() {
        let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://daffodil.apache.org/tdml"
          xmlns:xs="http://www.w3.org/2001/XMLSchema"
          xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
          suiteName="SimpleSuite">
          <tdml:defineSchema name="s1">
            <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
              <xs:element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5"/>
            </xs:schema>
          </tdml:defineSchema>
          <tdml:parserTestCase name="test_p1" root="root" model="s1">
            <tdml:document>
              <tdml:documentPart type="text">Hello</tdml:documentPart>
            </tdml:document>
            <tdml:infoset>
              <tdml:dfdlInfoset>
                <root>Hello</root>
              </tdml:dfdlInfoset>
            </tdml:infoset>
          </tdml:parserTestCase>
          <tdml:unparserTestCase name="test_u1" root="root" model="s1">
            <tdml:infoset>
              <tdml:dfdlInfoset>
                <root>World</root>
              </tdml:dfdlInfoset>
            </tdml:infoset>
            <tdml:document>
              <tdml:documentPart type="text">World</tdml:documentPart>
            </tdml:document>
          </tdml:unparserTestCase>
        </tdml:testSuite>"#;

        let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
        assert_eq!(suite.suite_name, "SimpleSuite");
        assert_eq!(suite.test_cases.len(), 2);
        assert_eq!(suite.embedded_schemas.len(), 1);

        let report = TdmlRunner::run_suite(&suite, "");
        assert_eq!(report.passed, 2);
        assert_eq!(report.failed, 0);

        // Report helper add_failure
        let mut rep = TdmlReport::default();
        rep.add_failure(String::from("failure reason"));
        assert_eq!(rep.failed, 1);
        assert_eq!(rep.failure_messages.len(), 1);
    }

    #[test]
    fn test_tdml_xml_encoding_detection() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("tdml_test_{}_{}", std::process::id(), nanos));
        let _ = std::fs::create_dir_all(&dir);

        // Test UTF-8 with BOM
        let p_utf8_bom = dir.join("test_utf8_bom.xml");
        let mut data_utf8_bom = alloc::vec![0xEF, 0xBB, 0xBF];
        data_utf8_bom.extend_from_slice(b"<root>hello</root>");
        std::fs::write(&p_utf8_bom, data_utf8_bom).unwrap();
        let res_utf8_bom = read_xml_file_to_string(&p_utf8_bom).unwrap();
        assert_eq!(res_utf8_bom, "<root>hello</root>");
        let _ = std::fs::remove_file(&p_utf8_bom);

        // Test UTF-16 BE with BOM
        let p_utf16_be_bom = dir.join("test_utf16_be_bom.xml");
        let mut data_utf16_be_bom = alloc::vec![0xFE, 0xFF];
        for b in "<root>be_bom</root>".encode_utf16() {
            data_utf16_be_bom.extend_from_slice(&b.to_be_bytes());
        }
        std::fs::write(&p_utf16_be_bom, data_utf16_be_bom).unwrap();
        let res_utf16_be_bom = read_xml_file_to_string(&p_utf16_be_bom).unwrap();
        assert_eq!(res_utf16_be_bom, "<root>be_bom</root>");
        let _ = std::fs::remove_file(&p_utf16_be_bom);

        // Test UTF-16 LE with BOM
        let p_utf16_le_bom = dir.join("test_utf16_le_bom.xml");
        let mut data_utf16_le_bom = alloc::vec![0xFF, 0xFE];
        for b in "<root>le_bom</root>".encode_utf16() {
            data_utf16_le_bom.extend_from_slice(&b.to_le_bytes());
        }
        std::fs::write(&p_utf16_le_bom, data_utf16_le_bom).unwrap();
        let res_utf16_le_bom = read_xml_file_to_string(&p_utf16_le_bom).unwrap();
        assert_eq!(res_utf16_le_bom, "<root>le_bom</root>");
        let _ = std::fs::remove_file(&p_utf16_le_bom);

        // Test UTF-16 BE without BOM
        let p_utf16_be = dir.join("test_utf16_be.xml");
        let mut data_utf16_be = alloc::vec![];
        for b in "<?xml version=\"1.0\"?><root>be</root>".encode_utf16() {
            data_utf16_be.extend_from_slice(&b.to_be_bytes());
        }
        std::fs::write(&p_utf16_be, data_utf16_be).unwrap();
        let res_utf16_be = read_xml_file_to_string(&p_utf16_be).unwrap();
        assert_eq!(res_utf16_be, "<?xml version=\"1.0\"?><root>be</root>");
        let _ = std::fs::remove_file(&p_utf16_be);

        // Test UTF-16 LE without BOM
        let p_utf16_le = dir.join("test_utf16_le.xml");
        let mut data_utf16_le = alloc::vec![];
        for b in "<?xml version=\"1.0\"?><root>le</root>".encode_utf16() {
            data_utf16_le.extend_from_slice(&b.to_le_bytes());
        }
        std::fs::write(&p_utf16_le, data_utf16_le).unwrap();
        let res_utf16_le = read_xml_file_to_string(&p_utf16_le).unwrap();
        assert_eq!(res_utf16_le, "<?xml version=\"1.0\"?><root>le</root>");
        let _ = std::fs::remove_file(&p_utf16_le);

        // Test fallback (lossy UTF-8)
        let p_lossy = dir.join("test_lossy.xml");
        std::fs::write(&p_lossy, alloc::vec![0x80, 0x81]).unwrap();
        let res_lossy = read_xml_file_to_string(&p_lossy).unwrap();
        assert!(!res_lossy.is_empty());
        let _ = std::fs::remove_file(&p_lossy);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_tdml_config_and_document_parts() {
        // TDML XML containing config with bindings and tunables, plus multi-part documents
        let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://daffodil.apache.org/tdml"
          xmlns:xs="http://www.w3.org/2001/XMLSchema"
          xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
          xmlns:ex="http://example.com"
          suiteName="ConfigSuite">
          <tdml:defineConfig name="cfgB">
            <tdml:externalVariableBindings>
              <tdml:bind name="ex:v_cdata"><![CDATA[initial_cdata]]></tdml:bind>
            </tdml:externalVariableBindings>
          </tdml:defineConfig>
          <tdml:defineConfig name="cfgA">
            <tdml:externalVariableBindings>
              <tdml:bind name="ex:v1">val1</tdml:bind>
              <tdml:bind name="ex:v2"><![CDATA[cdata_val]]></tdml:bind>
            </tdml:externalVariableBindings>
            <tdml:tunables>
              <maxFieldContentLengthInBytes>2048</maxFieldContentLengthInBytes>
            </tdml:tunables>
          </tdml:defineConfig>
          <tdml:defineSchema name="s_cfg">
            <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" targetNamespace="http://example.com" elementFormDefault="unqualified">
              <xs:annotation>
                <xs:appinfo source="http://www.ogf.org/dfdl/">
                  <dfdl:defineVariable name="v1" type="xs:string" external="true"/>
                  <dfdl:defineVariable name="v2" type="xs:string" external="true"/>
                </xs:appinfo>
              </xs:annotation>
              <xs:element name="elem" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="4"/>
            </xs:schema>
          </tdml:defineSchema>
          <tdml:parserTestCase name="tc_parts" root="elem" model="s_cfg" config="cfgA">
            <tdml:document>
              <tdml:documentPart type="text" replaceDFDLEntities="true" encoding="utf-8">AB</tdml:documentPart>
              <tdml:documentPart type="byte" bitOrder="mostSignificantBitFirst" byteOrder="bigEndian">43 44</tdml:documentPart>
            </tdml:document>
            <tdml:infoset>
              <tdml:dfdlInfoset>
                <elem myAttr="123">ABCD</elem>
              </tdml:dfdlInfoset>
            </tdml:infoset>
          </tdml:parserTestCase>
          <tdml:parserTestCase name="tc_err" root="elem" model="s_cfg">
            <tdml:document>
              <tdml:documentPart type="text">ZZ</tdml:documentPart>
            </tdml:document>
            <tdml:errors>
              <tdml:error><![CDATA[Parse Error]]></tdml:error>
            </tdml:errors>
          </tdml:parserTestCase>
          <tdml:parserTestCase name="tc_ibm_model" root="elem" model="IBMdefined/GeneralPurposeFormat.xsd">
            <tdml:document>
              <tdml:documentPart type="text">ZZ</tdml:documentPart>
            </tdml:document>
            <tdml:errors>
              <tdml:error>Error</tdml:error>
            </tdml:errors>
          </tdml:parserTestCase>
        </tdml:testSuite>"#;

        let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
        assert_eq!(suite.suite_name, "ConfigSuite");
        assert_eq!(suite.configs.len(), 2);
        assert_eq!(suite.external_variable_bindings.len(), 2);

        let report = TdmlRunner::run_suite(&suite, "");
        assert_eq!(report.passed, 3);
    }

    #[test]
    fn test_tdml_runner_file_part_and_debug_clusters() {
        // Set debug env vars to exercise diagnostic cluster summary reporting
        std::env::set_var("TDML_DEBUG", "1");
        std::env::set_var("TDML_DEBUG_COMPARE", "1");

        let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://daffodil.apache.org/tdml"
          xmlns:xs="http://www.w3.org/2001/XMLSchema"
          xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
          suiteName="FileAndDebugSuite">
          <tdml:defineSchema name="s_f">
            <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
              <xs:element name="fElem" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="4"/>
            </xs:schema>
          </tdml:defineSchema>
          <tdml:parserTestCase name="tc_file_err_expected" root="fElem" model="s_f">
            <tdml:document>
              <tdml:documentPart type="file">non_existent_file_xyz.dat</tdml:documentPart>
            </tdml:document>
            <tdml:errors>
              <tdml:error>was not found</tdml:error>
            </tdml:errors>
          </tdml:parserTestCase>
          <tdml:parserTestCase name="tc_file_err_unexpected" root="fElem" model="s_f">
            <tdml:document>
              <tdml:documentPart type="file">non_existent_file_abc.dat</tdml:documentPart>
            </tdml:document>
          </tdml:parserTestCase>
          <tdml:parserTestCase name="tc_compare_name_mismatch" root="fElem" model="s_f">
            <tdml:document>
              <tdml:documentPart type="text">AAAA</tdml:documentPart>
            </tdml:document>
            <tdml:infoset>
              <tdml:dfdlInfoset>
                <otherElem>ZZZZ</otherElem>
              </tdml:dfdlInfoset>
            </tdml:infoset>
          </tdml:parserTestCase>
          <tdml:parserTestCase name="tc_distinct_bos" root="fElem" model="s_f">
            <tdml:document>
              <tdml:documentPart type="bits" bitOrder="mostSignificantBitFirst">1010</tdml:documentPart>
              <tdml:documentPart type="bits" bitOrder="leastSignificantBitFirst">0101</tdml:documentPart>
            </tdml:document>
            <tdml:errors>
              <tdml:error>Must specify bitOrder</tdml:error>
            </tdml:errors>
          </tdml:parserTestCase>
          <tdml:parserTestCase name="tc_no_infoset" root="fElem" model="s_f">
            <tdml:document>
              <tdml:documentPart type="text">PASS</tdml:documentPart>
            </tdml:document>
          </tdml:parserTestCase>
          <tdml:unparserTestCase name="tc_unp_file_err_exp" root="fElem" model="s_f">
            <tdml:infoset><tdml:dfdlInfoset><fElem>PASS</fElem></tdml:dfdlInfoset></tdml:infoset>
            <tdml:document>
              <tdml:documentPart type="file">unp_missing_1.dat</tdml:documentPart>
            </tdml:document>
            <tdml:errors>
              <tdml:error>was not found</tdml:error>
            </tdml:errors>
          </tdml:unparserTestCase>
          <tdml:unparserTestCase name="tc_unp_file_err_unexp" root="fElem" model="s_f">
            <tdml:infoset><tdml:dfdlInfoset><fElem>PASS</fElem></tdml:dfdlInfoset></tdml:infoset>
            <tdml:document>
              <tdml:documentPart type="file">unp_missing_2.dat</tdml:documentPart>
            </tdml:document>
          </tdml:unparserTestCase>
          <tdml:unparserTestCase name="tc_unp_len_diff_exp" root="fElem" model="s_f">
            <tdml:infoset><tdml:dfdlInfoset><fElem>PASS</fElem></tdml:dfdlInfoset></tdml:infoset>
            <tdml:document><tdml:documentPart type="text">PA</tdml:documentPart></tdml:document>
            <tdml:errors><tdml:error>doesn't match expected length</tdml:error></tdml:errors>
          </tdml:unparserTestCase>
          <tdml:unparserTestCase name="tc_unp_no_infoset" root="fElem" model="s_f">
            <tdml:document><tdml:documentPart type="text">PASS</tdml:documentPart></tdml:document>
          </tdml:unparserTestCase>
          <tdml:unparserTestCase name="tc_unp_bad_infoset_exp" root="fElem" model="s_f">
            <tdml:infoset><![CDATA[<unclosed]]></tdml:infoset>
            <tdml:document><tdml:documentPart type="text">PASS</tdml:documentPart></tdml:document>
            <tdml:errors><tdml:error>unclosed</tdml:error></tdml:errors>
          </tdml:unparserTestCase>
          <tdml:unparserTestCase name="tc_unp_bad_infoset_unexp" root="fElem" model="s_f">
            <tdml:infoset><![CDATA[<unclosed]]></tdml:infoset>
            <tdml:document><tdml:documentPart type="text">PASS</tdml:documentPart></tdml:document>
          </tdml:unparserTestCase>
          <tdml:unparserTestCase name="tc_exp_unp_err_succ" root="fElem" model="s_f">
            <tdml:infoset><tdml:dfdlInfoset><fElem>PASS</fElem></tdml:dfdlInfoset></tdml:infoset>
            <tdml:document><tdml:documentPart type="text">PASS</tdml:documentPart></tdml:document>
            <tdml:errors><tdml:error>ShouldFail</tdml:error></tdml:errors>
          </tdml:unparserTestCase>
          <tdml:parserTestCase name="tc_schema_comp_fail" root="badElem" model="nonExistentSchema.xsd">
            <tdml:document><tdml:documentPart type="text">1</tdml:documentPart></tdml:document>
          </tdml:parserTestCase>
          <tdml:parserTestCase name="tc_err_msg_mismatch" root="fElem" model="s_f">
            <tdml:document><tdml:documentPart type="file">non_existent_file_xyz.dat</tdml:documentPart></tdml:document>
            <tdml:errors><tdml:error>someNonExistentExpectedString</tdml:error></tdml:errors>
          </tdml:parserTestCase>
        </tdml:testSuite>"#;

        let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
        let report =
            TdmlRunner::run_suite_with_base_dir(&suite, "", Some(std::path::Path::new(".")));
        assert_eq!(report.passed, 5);
        assert_eq!(report.failed, 9);
        assert!(
            report
                .failure_messages
                .iter()
                .any(|m| m.contains("tc_no_infoset")),
            "expected tc_no_infoset to fail without an infoset or error"
        );
        assert!(
            report
                .failure_messages
                .iter()
                .any(|m| m.contains("tc_unp_no_infoset")),
            "expected tc_unp_no_infoset to fail without an infoset"
        );

        std::env::remove_var("TDML_DEBUG");
        std::env::remove_var("TDML_DEBUG_COMPARE");
    }

    #[test]
    fn test_matches_expected_error_precision() {
        use dfdl_core::error::{DFDLError, DFDLErrorKind};

        let sde = DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Property separator cannot be empty string",
        );
        let pe = DFDLError::new(
            DFDLErrorKind::Parse,
            "Delimiter not found while parsing Field2",
        );

        // 1. Semantic match
        assert!(TdmlRunner::matches_expected_error(
            &sde,
            &[String::from("Schema Definition Error")]
        ));
        assert!(TdmlRunner::matches_expected_error(
            &pe,
            &[String::from("Parse Error")]
        ));

        // 2. Specific message substring match
        assert!(TdmlRunner::matches_expected_error(
            &sde,
            &[String::from("separator cannot be empty")]
        ));
        assert!(TdmlRunner::matches_expected_error(
            &pe,
            &[String::from("Delimiter not found")]
        ));

        // 3. Mismatch detection (should return false)
        assert!(!TdmlRunner::matches_expected_error(
            &sde,
            &[String::from("TotallyUnrelatedErrorString")]
        ));
        assert!(!TdmlRunner::matches_expected_error(
            &pe,
            &[String::from("Schema Definition Error")]
        ));
    }

    #[test]
    fn test_verify_infoset_strict_no_substring_bypass() {
        use dfdl_core::infoset::tree::InfosetNode;
        use dfdl_core::infoset::value::DfdlValue;

        let actual = TdmlRunner::parse_infoset_xml("<root><field>WRONG</field></root>").unwrap();
        assert!(!TdmlRunner::verify_infoset(
            &actual,
            "<root><field>EXPECTED</field></root>"
        ));

        let lead_zero = TdmlRunner::parse_infoset_xml("<root><s>01</s></root>").unwrap();
        assert!(!TdmlRunner::verify_infoset(
            &lead_zero,
            "<root><s>1</s></root>"
        ));

        let non_empty = TdmlRunner::parse_infoset_xml("<root><v>abc</v></root>").unwrap();
        assert!(!TdmlRunner::verify_infoset(&non_empty, "<root><v/></root>"));

        let mut empty_str_doc = TdmlRunner::parse_infoset_xml("<root><v/></root>").unwrap();
        if let Some(ref mut r) = empty_str_doc.root {
            if let Some(InfosetNode::Element(ref mut v)) = r.children.first_mut() {
                v.state = ElementState::Value(DfdlValue::String(String::new()));
            }
        }
        assert!(TdmlRunner::verify_infoset(
            &empty_str_doc,
            "<root><v/></root>"
        ));

        let nan_a = TdmlRunner::parse_infoset_xml("<root><f>NaN</f></root>").unwrap();
        let mut nan_b = TdmlRunner::parse_infoset_xml("<root><f/></root>").unwrap();
        if let Some(ref mut r) = nan_b.root {
            if let Some(InfosetNode::Element(ref mut f)) = r.children.first_mut() {
                f.state = ElementState::Value(DfdlValue::Double(f64::NAN));
            }
        }
        assert!(TdmlRunner::verify_infoset(
            &nan_b,
            "<root><f>NaN</f></root>"
        ));
        assert!(!TdmlRunner::verify_infoset(
            &nan_a,
            "<root><f>1.0</f></root>"
        ));

        // Leaf whitespace preservation, PUA remapping, and Z/+00:00 normalization
        let spaces_doc = TdmlRunner::parse_infoset_xml("<root><spaces>      </spaces></root>").unwrap();
        let InfosetNode::Element(spaces_child) = spaces_doc.root.as_ref().unwrap().children.first().unwrap();
        assert_eq!(spaces_child.state, ElementState::Value(DfdlValue::String("      ".to_string())));

        let mut raw_nul_doc = TdmlRunner::parse_infoset_xml("<root><foo/></root>").unwrap();
        if let Some(ref mut r) = raw_nul_doc.root {
            if let Some(InfosetNode::Element(ref mut foo)) = r.children.first_mut() {
                foo.state = ElementState::Value(DfdlValue::String("\0\0\0".to_string()));
            }
        }
        assert!(TdmlRunner::verify_infoset(
            &raw_nul_doc,
            "<root><foo>\u{E000}\u{E000}\u{E000}</foo></root>"
        ));

        let mut dt_doc = TdmlRunner::parse_infoset_xml("<root><ts/></root>").unwrap();
        if let Some(ref mut r) = dt_doc.root {
            if let Some(InfosetNode::Element(ref mut ts)) = r.children.first_mut() {
                ts.state = ElementState::Value(DfdlValue::DateTime("2003-10-11T22:14:15Z".to_string()));
            }
        }
        assert!(TdmlRunner::verify_infoset(
            &dt_doc,
            "<root><ts>2003-10-11T22:14:15+00:00</ts></root>"
        ));

        // Continuous bit/byte packing across unaligned parts
        let unaligned_parts = alloc::vec![
            TdmlDocumentPart {
                part_type: "bits".to_string(),
                content: "0000011".to_string(),
                encoding: None,
                replace_dfdl_entities: false,
                bit_order: None,
                byte_order: None,
            },
            TdmlDocumentPart {
                part_type: "byte".to_string(),
                content: "FFFFFF".to_string(),
                encoding: None,
                replace_dfdl_entities: false,
                bit_order: None,
                byte_order: None,
            },
            TdmlDocumentPart {
                part_type: "bits".to_string(),
                content: "0".to_string(),
                encoding: None,
                replace_dfdl_entities: false,
                bit_order: None,
                byte_order: None,
            },
        ];
        let (packed_bytes, packed_bits) =
            TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&unaligned_parts, None).unwrap();
        assert_eq!(packed_bits, 32);
        assert_eq!(packed_bytes, alloc::vec![0x07, 0xFF, 0xFF, 0xFE]);

        // XML 1.0 §2.11 EOL normalization (\r\n / \r -> \n) in expected string infosets
        // including strings containing '.' and 'e' (must not trigger float lexical matching)
        let mut eol_doc = TdmlRunner::parse_infoset_xml("<root><s/></root>").unwrap();
        if let Some(ref mut r) = eol_doc.root {
            if let Some(InfosetNode::Element(ref mut s)) = r.children.first_mut() {
                s.state = ElementState::Value(DfdlValue::String("hello.world\r\nline2\re3".to_string()));
            }
        }
        assert!(TdmlRunner::verify_infoset(&eol_doc, "<root><s>hello.world\nline2\ne3</s></root>"));
        assert!(!TdmlRunner::verify_infoset(&eol_doc, "<root><s>hello.world\nline2\ne4</s></root>"));
    }

    #[test]
    fn test_explicit_length_complex_terminator_does_not_terminate_children() {
        let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited" separator="" initiator="" terminator="" emptyValueDelimiterPolicy="both"/>
            <xs:element name="root" dfdl:lengthKind="explicit" dfdl:length="9" dfdl:terminator="%ES; END">
                <xs:complexType>
                    <xs:sequence dfdl:separator=",">
                        <xs:element name="value" type="xs:string" maxOccurs="unbounded"/>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let schema = SchemaCompiler::new().compile_str(xml).unwrap();
        let bytes = b"1,2,3,4,5END";
        let mut reader = BitReader::new(
            SliceByteSource::new(bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        reader.set_bit_limit(Some(bytes.len() * 8));
        let doc = ParserEngine::new(&schema, &mut reader).parse_document().unwrap();
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 5);
    }

    #[test]
    fn test_optional_complex_array_skips_blank_line_keeps_commas() {
        let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited" separator="" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty" emptyValueDelimiterPolicy="both"/>
            <xs:element name="file">
                <xs:complexType>
                    <xs:sequence dfdl:separator="%NL;" dfdl:separatorPosition="postfix">
                        <xs:element name="record" minOccurs="0" maxOccurs="unbounded">
                            <xs:complexType>
                                <xs:sequence dfdl:separator=",">
                                    <xs:element name="item" type="xs:string" minOccurs="0" maxOccurs="unbounded"/>
                                </xs:sequence>
                            </xs:complexType>
                        </xs:element>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let schema = SchemaCompiler::new().compile_str(xml).unwrap();
        let bytes = b"a,b\n,,,\nc\n\n";
        let mut reader = BitReader::new(
            SliceByteSource::new(bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        reader.set_bit_limit(Some(bytes.len() * 8));
        let doc = ParserEngine::new(&schema, &mut reader).parse_document().unwrap();
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 3);
    }

    #[test]
    fn test_tdml_cdata_angle_brackets_and_pass1_attr_ws_refs() {
        let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="s">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" lengthKind="delimited"/>
                <xs:element name="root">
                    <xs:complexType><xs:sequence>
                        <xs:element name="header" type="xs:string"/>
                        <xs:element name="calc" type="xs:string" dfdl:inputValueCalc="{ 'a&#x0A;b&#x0A;c' }"/>
                    </xs:sequence></xs:complexType>
                </xs:element>
            </tdml:defineSchema>
            <tdml:parserTestCase name="c" root="root" model="s">
                <tdml:document>email &lt;a@b.com&gt; &amp; "c"</tdml:document>
                <tdml:infoset><tdml:dfdlInfoset>
                    <root>
                        <header><![CDATA[email <a@b.com> & "c"]]></header>
                        <calc>a b c</calc>
                    </root>
                </tdml:dfdlInfoset></tdml:infoset>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;
        let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
        let schema_str = &suite.embedded_schemas.first().unwrap().1;
        assert!(
            schema_str.contains("a\nb\nc"),
            "Pass-1 attribute char ref should become literal newline before Pass-2: {schema_str}"
        );
        let infoset_xml = suite.test_cases.first().unwrap().infoset_text.as_deref().unwrap();
        let parsed = TdmlRunner::parse_infoset_xml(infoset_xml).unwrap();
        let root = parsed.root.unwrap();
        assert_eq!(root.children.len(), 2);
        let dfdl_core::infoset::tree::InfosetNode::Element(ref h) =
            *root.children.first().unwrap();
        assert_eq!(
            h.state,
            ElementState::Value(dfdl_core::infoset::value::DfdlValue::String(
                "email <a@b.com> & \"c\"".into()
            ))
        );
    }

    #[test]
    fn test_string_as_xml_infoset_verification() {
        let mut doc = TdmlRunner::parse_infoset_xml("<e><xmlStr/></e>").unwrap();
        if let Some(ref mut r) = doc.root {
            if let Some(dfdl_core::infoset::tree::InfosetNode::Element(ref mut x)) =
                r.children.first_mut()
            {
                x.state = ElementState::Value(dfdl_core::infoset::value::DfdlValue::String(
                    "<?xml version='1.0'?><root><field>ok</field></root>".to_string(),
                ));
            }
        }
        assert!(TdmlRunner::verify_infoset(
            &doc,
            "<e><xmlStr><stringAsXml><root><field>ok</field></root></stringAsXml></xmlStr></e>"
        ));
        assert!(!TdmlRunner::verify_infoset(
            &doc,
            "<e><xmlStr><stringAsXml><root><field>bad</field></root></stringAsXml></xmlStr></e>"
        ));
    }

    #[test]
    fn test_tdml_runner_three_pass_roundtrip() {
        let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="s">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" representation="text" encoding="US-ASCII" lengthKind="explicit"/>
                <xs:element name="r">
                    <xs:complexType><xs:sequence>
                        <xs:element name="len" type="xs:int" dfdl:length="1"
                            dfdl:outputValueCalc="{ 5 }"/>
                        <xs:element name="val" type="xs:string" dfdl:length="1"/>
                    </xs:sequence></xs:complexType>
                </xs:element>
            </tdml:defineSchema>
            <tdml:parserTestCase name="three_pass" root="r" model="s" roundTrip="threePass">
                <tdml:document>1x</tdml:document>
                <tdml:infoset><tdml:dfdlInfoset>
                    <r><len>5</len><val>x</val></r>
                </tdml:dfdlInfoset></tdml:infoset>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;
        let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
        let default_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#;
        let report = TdmlRunner::run_suite_with_base_dir(&suite, default_schema, None);
        assert_eq!(report.failed, 0, "failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1);
    }

    #[test]
    fn test_calendar_millisecond_comparison_truncation() {
        let mut doc = TdmlRunner::parse_infoset_xml("<t/>").unwrap();
        if let Some(ref mut r) = doc.root {
            r.state = ElementState::Value(dfdl_core::infoset::value::DfdlValue::DateTime(
                "2003-08-24T05:14:15-07:00".to_string(),
            ));
        }
        assert!(TdmlRunner::verify_infoset(
            &doc,
            "<t>2003-08-24T05:14:15.000003-07:00</t>"
        ));
        assert!(!TdmlRunner::verify_infoset(
            &doc,
            "<t>2003-08-24T05:14:15.001-07:00</t>"
        ));
    }

    #[test]
    fn test_verify_infoset_rejects_empty_and_missing_root() {
        let doc = TdmlRunner::parse_infoset_xml("<t>1</t>").unwrap();
        assert!(!TdmlRunner::verify_infoset(&doc, ""));
        assert!(!TdmlRunner::verify_infoset(&doc, "   \n\t  "));

        let empty_doc = InfosetDocument::default();
        assert!(!TdmlRunner::verify_infoset(&empty_doc, ""));
        assert!(!TdmlRunner::verify_infoset(&empty_doc, "<t>1</t>"));
    }

    #[test]
    fn test_parser_case_without_infoset_or_errors_fails() {
        let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="s">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" representation="text" encoding="US-ASCII" lengthKind="explicit"/>
                <xs:element name="r" type="xs:string" dfdl:length="1"/>
            </tdml:defineSchema>
            <tdml:parserTestCase name="missing_expectation" root="r" model="s">
                <tdml:document>a</tdml:document>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;
        let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
        let report = TdmlRunner::run_suite(&suite, r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#);
        assert_eq!(report.total, 1);
        assert_eq!(report.passed, 0);
        assert_eq!(report.xfailed, 0);
        assert_eq!(report.failed, 1);
        assert_eq!(report.passed + report.xfailed + report.failed, report.total);
    }

    #[test]
    fn test_parser_case_with_missing_external_infoset_fails() {
        let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="s">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" representation="text" encoding="US-ASCII" lengthKind="explicit"/>
                <xs:element name="r" type="xs:string" dfdl:length="1"/>
            </tdml:defineSchema>
            <tdml:parserTestCase name="missing_ext_infoset" root="r" model="s">
                <tdml:document>a</tdml:document>
                <tdml:infoset>
                    <tdml:dfdlInfoset type="file">nonexistent/dir/missing_infoset.xml</tdml:dfdlInfoset>
                </tdml:infoset>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;
        let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
        let report = TdmlRunner::run_suite(&suite, r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#);
        assert_eq!(report.total, 1);
        assert_eq!(report.passed, 0);
        assert_eq!(report.xfailed, 0);
        assert_eq!(report.failed, 1);
        assert_eq!(report.passed + report.xfailed + report.failed, report.total);
    }

    #[test]
    fn test_tdml_bits_followed_by_text_packs_contiguously() {
        let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <tdml:parserTestCase name="bits_plus_text" root="r" model="s">
                <tdml:document>
                    <tdml:documentPart type="bits">1</tdml:documentPart>
                    <tdml:documentPart type="text">42</tdml:documentPart>
                </tdml:document>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;
        let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
        let parts = suite
            .test_cases
            .first()
            .map(|tc| tc.document_parts.as_slice())
            .unwrap_or(&[]);
        let (bytes, total_bits) =
            TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(parts, None).unwrap();
        // Bit '1' + '4' (0x34 = 0011_0100) + '2' (0x32 = 0011_0010) ->
        // Byte 0: 1_0011010 = 0x9A, Byte 1: 0_0011001 = 0x19, Byte 2 (1 bit flushed MSB): 0x00.
        assert_eq!(total_bits, 17);
        assert_eq!(bytes, vec![0x9A, 0x19, 0x00]);
    }

    #[test]
    fn test_tdml_ignore_unexpected_warnings_enforced_when_false() {
        let base_case = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="s">
                <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="explicit" length="2"/>
                <xs:element name="root" type="xs:int" dfdl:binaryNumberRep="binary"/>
            </tdml:defineSchema>"#;

        let strict_xml = format!(
            r#"{}
            <tdml:parserTestCase name="strict_warn" root="root" model="s" ignoreUnexpectedWarnings="false">
                <tdml:document>42</tdml:document>
                <tdml:infoset><tdml:dfdlInfoset><root>42</root></tdml:dfdlInfoset></tdml:infoset>
            </tdml:parserTestCase></tdml:testSuite>"#,
            base_case
        );
        let strict_suite = TdmlTestSuite::parse_xml(&strict_xml).unwrap();
        let strict_report = TdmlRunner::run_suite(&strict_suite, "");
        assert_eq!(strict_report.failed, 1);

        let default_xml = format!(
            r#"{}
            <tdml:parserTestCase name="default_warn" root="root" model="s">
                <tdml:document>42</tdml:document>
                <tdml:infoset><tdml:dfdlInfoset><root>42</root></tdml:dfdlInfoset></tdml:infoset>
            </tdml:parserTestCase></tdml:testSuite>"#,
            base_case
        );
        let default_suite = TdmlTestSuite::parse_xml(&default_xml).unwrap();
        let default_report = TdmlRunner::run_suite(&default_suite, "");
        assert_eq!(default_report.passed, 1);
        assert_eq!(default_report.failed, 0);
    }

    #[test]
    fn test_tdml_error_matching_rejects_false_positive_cross_kind_bridges() {
        use dfdl_core::error::{DFDLError, DFDLErrorKind};
        let unparse_err = DFDLError::new(DFDLErrorKind::Unparse, "Missing element");
        assert!(!TdmlRunner::matches_expected_error_with_mode(
            &unparse_err,
            &[String::from("encoding")],
            TdmlMatchMode::All,
        ));

        let leftover_err = DFDLError::new(DFDLErrorKind::Parse, "Left over data found after parsing");
        for unrelated in [
            "Runtime Schema Definition Error",
            "ES entity cannot appear",
            "Expression result must be non-negative",
        ] {
            assert!(
                !TdmlRunner::matches_expected_error_with_mode(
                    &leftover_err,
                    &[String::from(unrelated)],
                    TdmlMatchMode::All,
                ),
                "unexpectedly matched '{}'",
                unrelated
            );
        }
        assert!(!TdmlRunner::matches_expected_error_with_mode(
            &leftover_err,
            &[String::from("alignment"), String::from("multiple")],
            TdmlMatchMode::All,
        ));

        let parse_int_err = DFDLError::new(DFDLErrorKind::Parse, "Unable to parse xs:int from 'abc'");
        for unrelated in ["nilValue", "More than one definition"] {
            assert!(
                !TdmlRunner::matches_expected_error_with_mode(
                    &parse_int_err,
                    &[String::from(unrelated)],
                    TdmlMatchMode::All,
                ),
                "unexpectedly matched '{}'",
                unrelated
            );
        }
    }

    #[test]
    fn test_tdml_bitstreams_equal_and_document_hardening() {
        // Different bit counts with identical padded byte values must not compare equal.
        assert!(!TdmlRunner::bitstreams_equal(&[0xC0], 2, &[0xC0], 3, false));
        // Unused trailing padding bits are ignored under MSBF high-bit masking and LSBF low-bit masking.
        assert!(TdmlRunner::bitstreams_equal(&[0xC0], 2, &[0xFF], 2, false));
        assert!(TdmlRunner::bitstreams_equal(&[0x03], 2, &[0xFF], 2, true));
        assert!(!TdmlRunner::bitstreams_equal(&[0x80], 2, &[0xC0], 2, false));

        // Document validation rejects odd hex nibbles, bad hex chars, and bad bit chars.
        let mk_part = |part_type: &str, content: &str| crate::tdml::TdmlDocumentPart {
            part_type: String::from(part_type),
            content: String::from(content),
            bit_order: None,
            byte_order: None,
            encoding: None,
            replace_dfdl_entities: false,
        };
        assert!(TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(
            &[mk_part("byte", "ABC")],
            None
        )
        .is_err());
        assert!(TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(
            &[mk_part("byte", "ZZ")],
            None
        )
        .is_err());
        assert_eq!(
            TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(
                &[mk_part("bits", "HDR 101x")],
                None
            )
            .unwrap(),
            (vec![0xA0], 3)
        );

        // RTL byte order reverses assembled bytes.
        let mut rtl_part = mk_part("byte", "010203");
        rtl_part.byte_order = Some(String::from("RTL"));
        assert_eq!(
            TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[rtl_part], None).unwrap(),
            (vec![0x03, 0x02, 0x01], 24)
        );

        // Extended DFDL text entities including C0 controls, NEL/LS/ES, and %#rXX;.
        let mut text_part = mk_part("text", "%SOH;A%US;%NEL;%LS;%ES;%#rFF;");
        text_part.encoding = Some(String::from("UTF-8"));
        text_part.replace_dfdl_entities = true;
        let (bytes, bits) =
            TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[text_part], None)
                .unwrap();
        let mut expected = vec![0x01, b'A', 0x1F];
        expected.extend_from_slice("\u{0085}\u{2028}".as_bytes());
        expected.push(0xFF);
        assert_eq!(bytes, expected);
        assert_eq!(bits, expected.len().saturating_mul(8));
    }

    #[test]
    fn test_mandatory_roundtrip_catches_mismatch_for_one_two_three_pass() {
        let default_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#;

        // 1. Parser test with roundTrip="onePass": parses to expected infoset, but OVC emits
        // different bytes -> mandatory onePass bitstream comparison must FAIL.
        let parser_one_pass_fail = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="s">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" representation="text" encoding="US-ASCII" lengthKind="explicit"/>
                <xs:element name="r">
                    <xs:complexType><xs:sequence>
                        <xs:element name="tag" type="xs:int" dfdl:length="1" dfdl:outputValueCalc="{ 9 }"/>
                        <xs:element name="v" type="xs:string" dfdl:length="1"/>
                    </xs:sequence></xs:complexType>
                </xs:element>
            </tdml:defineSchema>
            <tdml:parserTestCase name="p1_fail" root="r" model="s" roundTrip="onePass">
                <tdml:document>1x</tdml:document>
                <tdml:infoset><tdml:dfdlInfoset><r xmlns="http://example.com"><tag>1</tag><v>x</v></r></tdml:dfdlInfoset></tdml:infoset>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;
        let rep = TdmlRunner::run_suite(
            &TdmlTestSuite::parse_xml(parser_one_pass_fail).unwrap(),
            default_schema,
        );
        assert_eq!(rep.failed, 1, "onePass parser mismatch must fail: {rep:?}");
        assert!(
            rep.failure_messages
                .first()
                .is_some_and(|m| m.contains("roundTrip (onePass) bitstream mismatch"))
        );

        // 2. Parser test with roundTrip="twoPass": OVC changes reparsed <tag> to 9 != expected 1 -> FAIL.
        let parser_two_pass_fail = parser_one_pass_fail.replace("roundTrip=\"onePass\"", "roundTrip=\"twoPass\"");
        let rep2 = TdmlRunner::run_suite(
            &TdmlTestSuite::parse_xml(&parser_two_pass_fail).unwrap(),
            default_schema,
        );
        assert_eq!(rep2.failed, 1, "twoPass parser reparse mismatch must fail: {rep2:?}");
        assert!(
            rep2.failure_messages
                .first()
                .is_some_and(|m| m.contains("roundTrip (twoPass) reparse infoset mismatch"))
        );

        // 3. Unparser test with roundTrip="onePass" (and threePass): input infoset produces matching
        // wire bytes ("9x"), or OVC unparse overwrites <tag> to 9 != input infoset <tag>1</tag> -> FAIL.
        let unparser_rt_fail = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="s">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" representation="text" encoding="US-ASCII" lengthKind="explicit"/>
                <xs:element name="r">
                    <xs:complexType><xs:sequence>
                        <xs:element name="tag" type="xs:int" dfdl:length="1" dfdl:outputValueCalc="{ 9 }"/>
                        <xs:element name="v" type="xs:string" dfdl:length="1"/>
                    </xs:sequence></xs:complexType>
                </xs:element>
            </tdml:defineSchema>
            <tdml:unparserTestCase name="u1_fail" root="r" model="s" roundTrip="onePass">
                <tdml:infoset><tdml:dfdlInfoset><r xmlns="http://example.com"><tag>1</tag><v>x</v></r></tdml:dfdlInfoset></tdml:infoset>
                <tdml:document>9x</tdml:document>
            </tdml:unparserTestCase>
        </tdml:testSuite>"#;
        let rep_u1 = TdmlRunner::run_suite(
            &TdmlTestSuite::parse_xml(unparser_rt_fail).unwrap(),
            default_schema,
        );
        assert_eq!(rep_u1.failed, 1, "onePass unparser reparse mismatch must fail: {rep_u1:?}");
        assert!(
            rep_u1
                .failure_messages
                .first()
                .is_some_and(|m| m.contains("unparser roundTrip (onePass) infoset mismatch"))
        );

        // Unparser test with roundTrip="threePass": unparse fails Pass 3 infoset check against input <tag>1</tag>.
        let unparser_three_pass_fail = unparser_rt_fail.replace("roundTrip=\"onePass\"", "roundTrip=\"threePass\"");
        let rep_u3 = TdmlRunner::run_suite(
            &TdmlTestSuite::parse_xml(&unparser_three_pass_fail).unwrap(),
            default_schema,
        );
        assert_eq!(rep_u3.failed, 1, "threePass unparser reparse mismatch must fail: {rep_u3:?}");
        assert!(
            rep_u3
                .failure_messages
                .first()
                .is_some_and(|m| m.contains("unparser roundTrip (threePass)"))
        );

        // Parser test with roundTrip="threePass": Pass 1=1x -> unparse 1="9x" -> Pass 2=<tag>9</tag> != expected <tag>1</tag> -> FAIL.
        let parser_three_pass_fail = parser_one_pass_fail.replace("roundTrip=\"onePass\"", "roundTrip=\"threePass\"");
        let rep3 = TdmlRunner::run_suite(
            &TdmlTestSuite::parse_xml(&parser_three_pass_fail).unwrap(),
            default_schema,
        );
        assert_eq!(rep3.failed, 1, "threePass parser mismatch must fail: {rep3:?}");
        assert!(
            rep3.failure_messages
                .first()
                .is_some_and(|m| m.contains("roundTrip (threePass) Pass 2 infoset mismatch"))
        );
    }

    #[test]
    fn test_verify_infoset_phase4_namespaces_types_absent_and_cr() {
        use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::types::QName;
        use dfdl_schema::SchemaCompiler;

        // 1. Expected-vs-actual namespace enforcement (standalone verify_infoset)
        let mut r_ok = InfosetElement::complex(QName::with_namespace(
            "http://example.com",
            "r",
            Some("ex"),
        ));
        r_ok.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::with_namespace("http://example.com", "c", Some("ex")),
            ElementState::Value(DfdlValue::Int(42)),
        )))
        .unwrap();
        let doc_ns = InfosetDocument::with_root(r_ok);
        assert!(TdmlRunner::verify_infoset(
            &doc_ns,
            r#"<ex:r xmlns:ex="http://example.com"><ex:c>42</ex:c></ex:r>"#
        ));
        assert!(!TdmlRunner::verify_infoset(
            &doc_ns,
            r#"<ex:r xmlns:ex="http://wrong.example.com"><ex:c>42</ex:c></ex:r>"#
        ));
        assert!(!TdmlRunner::verify_infoset(
            &doc_ns,
            r#"<ex:r xmlns:ex="http://example.com"><c>42</c></ex:r>"#
        ));

        // 2. Schema-typed simple value & schema namespace enforcement
        let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            targetNamespace="http://example.com"
            elementFormDefault="qualified">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bytes"
                    representation="text" encoding="US-ASCII" lengthKind="delimited"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="r">
                <xs:complexType><xs:sequence>
                    <xs:element name="c" type="xs:int"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let schema = SchemaCompiler::new().compile_str(schema_xml).unwrap();
        assert!(TdmlRunner::verify_infoset_with_schema(
            &doc_ns,
            "<r><c>42</c></r>",
            &schema,
            None
        ));
        assert!(TdmlRunner::verify_infoset_with_schema(
            &doc_ns,
            r#"<r xmlns="http://example.com"><c>42</c></r>"#,
            &schema,
            Some("http://example.com")
        ));
        assert!(!TdmlRunner::verify_infoset_with_schema(
            &doc_ns,
            r#"<r xmlns="http://example.com"><c>42</c></r>"#,
            &schema,
            Some("http://wrong.example.com")
        ));

        // Wrong DfdlValue discriminant (String("42") for xs:int schema element) MUST fail
        let mut r_wrong_type =
            InfosetElement::complex(QName::with_namespace("http://example.com", "r", Some("ex")));
        r_wrong_type
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::with_namespace("http://example.com", "c", Some("ex")),
                ElementState::Value(DfdlValue::String("42".to_string())),
            )))
            .unwrap();
        let doc_wrong_type = InfosetDocument::with_root(r_wrong_type);
        assert!(!TdmlRunner::verify_infoset_with_schema(
            &doc_wrong_type,
            "<r><c>42</c></r>",
            &schema,
            None
        ));

        // Wrong actual child namespace vs schema MUST fail even under unprefixed expected shorthand
        let mut r_wrong_ns =
            InfosetElement::complex(QName::with_namespace("http://example.com", "r", Some("ex")));
        r_wrong_ns
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("c"),
                ElementState::Value(DfdlValue::Int(42)),
            )))
            .unwrap();
        let doc_wrong_child_ns = InfosetDocument::with_root(r_wrong_ns);
        assert!(!TdmlRunner::verify_infoset_with_schema(
            &doc_wrong_child_ns,
            "<r><c>42</c></r>",
            &schema,
            None
        ));

        // 3. Exhaustive ElementState::Absent rejection
        let abs_elem = InfosetElement::simple(QName::local("a"), ElementState::Absent);
        let val_elem =
            InfosetElement::simple(QName::local("a"), ElementState::Value(DfdlValue::Int(1)));
        assert!(TdmlRunner::compare_infoset_elements(&abs_elem, &abs_elem));
        assert!(!TdmlRunner::compare_infoset_elements(&abs_elem, &val_elem));
        assert!(!TdmlRunner::compare_infoset_elements(&val_elem, &abs_elem));

        // 4. Explicit CR expectation (&#xD;) must not match LF-only string
        let lf_doc = InfosetDocument::with_root(
            InfosetElement::simple(QName::local("s"), ElementState::Value(DfdlValue::String("a\nb".to_string()))),
        );
        let cr_doc = InfosetDocument::with_root(
            InfosetElement::simple(QName::local("s"), ElementState::Value(DfdlValue::String("a\rb".to_string()))),
        );
        assert!(!TdmlRunner::verify_infoset(&lf_doc, "<s>a&#xD;b</s>"));
        assert!(TdmlRunner::verify_infoset(&cr_doc, "<s>a&#xD;b</s>"));
        let _ = InfosetNode::Element(abs_elem);
    }

    #[test]
    fn test_tdml_parser_isolation_escaping_targetns_and_attrs() {
        let default_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"><xs:element name="dummy" type="xs:string"/></xs:schema>"#;
        // 1. Custom targetNamespace on <tdml:defineSchema>, TDML tag names inside infoset
        // (<error>, <warning>, <document>, <schema>, <bind>), attribute escaping (&, <, >, "),
        // and &#xD; preservation.
        let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="customNs" targetNamespace="http://custom.example/ns" elementFormDefault="qualified">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" representation="text" encoding="US-ASCII" lengthKind="delimited"/>
                <xs:element name="schema">
                    <xs:complexType><xs:sequence dfdl:separator=",">
                        <xs:element name="error" type="xs:string"/>
                        <xs:element name="warning" type="xs:string"/>
                        <xs:element name="document" type="xs:string"/>
                        <xs:element name="bind" type="xs:string"/>
                    </xs:sequence></xs:complexType>
                </xs:element>
            </tdml:defineSchema>
            <tdml:parserTestCase name="iso_test" root="schema" rootNS="http://custom.example/ns" model="customNs" roundTrip="onePass">
                <tdml:document><tdml:documentPart type="text" replaceDFDLEntities="true">e1,w1,d1,a%CR;b</tdml:documentPart></tdml:document>
                <tdml:infoset>
                    <tdml:dfdlInfoset>
                        <schema xmlns="http://custom.example/ns" note="A &amp; &quot;B&quot; &lt;C&gt;">
                            <error>e1</error>
                            <warning>w1</warning>
                            <document>d1</document>
                            <bind>a&#xD;b</bind>
                        </schema>
                    </tdml:dfdlInfoset>
                </tdml:infoset>
            </tdml:parserTestCase>
            <tdml:parserTestCase name="root_ns_wrong" root="schema" rootNS="http://other.example/ns" model="customNs">
                <tdml:document>e1,w1,d1,ab</tdml:document>
                <tdml:infoset>
                    <tdml:dfdlInfoset>
                        <schema xmlns="http://custom.example/ns">
                            <error>e1</error><warning>w1</warning><document>d1</document><bind>ab</bind>
                        </schema>
                    </tdml:dfdlInfoset>
                </tdml:infoset>
            </tdml:parserTestCase>
            <tdml:parserTestCase name="ignore_case_err" root="schema" model="customNs" ignoreCase="true">
                <tdml:document><tdml:documentPart type="file">MISSING_FIXTURE.dat</tdml:documentPart></tdml:document>
                <tdml:errors><tdml:error>missing_fixture.dat</tdml:error></tdml:errors>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;

        let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
        let iso_tc = suite.test_cases.first().unwrap();
        assert!(iso_tc.expected_errors.is_empty(), "infoset <error> leaked into expected_errors");
        assert!(iso_tc.expected_warnings.is_empty(), "infoset <warning> leaked into expected_warnings");
        assert_eq!(iso_tc.root_ns.as_deref(), Some("http://custom.example/ns"));
        assert!(suite.test_cases.get(2).is_some_and(|t| t.ignore_case));
        assert!(
            iso_tc
                .infoset_text
                .as_deref()
                .is_some_and(|s| s.contains("note=\"A &amp; &quot;B&quot; &lt;C&gt;\""))
        );

        let mut single_ok = suite.clone();
        single_ok.test_cases.truncate(1);
        let rep_ok = TdmlRunner::run_suite(&single_ok, default_schema);
        assert_eq!(rep_ok.passed, 1, "iso_test should pass: {rep_ok:?}");

        let mut single_bad_ns = suite.clone();
        single_bad_ns.test_cases = alloc::vec![suite.test_cases.get(1).unwrap().clone()];
        let rep_bad_ns = TdmlRunner::run_suite(&single_bad_ns, default_schema);
        assert_eq!(rep_bad_ns.failed, 1, "wrong rootNS must fail: {rep_bad_ns:?}");

        let mut single_ic = suite.clone();
        single_ic.test_cases = alloc::vec![suite.test_cases.get(2).unwrap().clone()];
        let rep_ic = TdmlRunner::run_suite(&single_ic, default_schema);
        assert_eq!(rep_ic.passed, 1, "ignoreCase=true should match error case-insensitively: {rep_ic:?}");
    }

    #[test]
    fn test_tdml_child_xmlns_rebinding_and_infoset_type_file_flag() {
        let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:tns="urn:outer">
            <tdml:parserTestCase name="rebinding" root="root">
                <tdml:document>x</tdml:document>
                <tdml:infoset>
                    <tdml:dfdlInfoset>
                        <tns:root>
                            <tns:child xmlns:tns="urn:inner">
                                <leaf xmlns="urn:default">ok</leaf>
                            </tns:child>
                        </tns:root>
                    </tdml:dfdlInfoset>
                </tdml:infoset>
            </tdml:parserTestCase>
            <tdml:parserTestCase name="ext_infoset" root="root">
                <tdml:document>x</tdml:document>
                <tdml:infoset>
                    <tdml:dfdlInfoset type="file">missing_inline_or_external_ref</tdml:dfdlInfoset>
                </tdml:infoset>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;
        let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
        let rebind_xml = suite.test_cases.first().unwrap().infoset_text.as_deref().unwrap();
        let (doc, _) = TdmlRunner::parse_infoset_xml_with_types(rebind_xml).unwrap();
        let root = doc.root.unwrap();
        assert_eq!(root.name.namespace.as_ref().map(|n| n.as_str()), Some("urn:outer"));
        let InfosetNode::Element(ref child) = *root.children.first().unwrap();
        assert_eq!(child.name.namespace.as_ref().map(|n| n.as_str()), Some("urn:inner"));
        let InfosetNode::Element(ref leaf) = *child.children.first().unwrap();
        assert_eq!(leaf.name.namespace.as_ref().map(|n| n.as_str()), Some("urn:default"));
        assert!(suite.test_cases.get(1).unwrap().infoset_is_file);
    }

    #[test]
    fn test_tdml_strict_namespace_precision_and_xsi_type() {
        let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            targetNamespace="urn:nsA" elementFormDefault="qualified">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="delimited"/>
            <xs:element name="root">
                <xs:complexType><xs:sequence dfdl:separator=",">
                    <xs:element name="val" type="xs:int"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let schema = SchemaCompiler::new().compile_str(schema_xml).unwrap();

        let mut ns_root = InfosetElement::complex(QName::with_namespace("urn:nsA", "root", None));
        ns_root
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::with_namespace("urn:nsA", "val", None),
                ElementState::Value(DfdlValue::Int(42)),
            )))
            .unwrap();
        let doc = InfosetDocument::with_root(ns_root);

        assert!(TdmlRunner::verify_infoset_with_schema(
            &doc,
            r#"<root xmlns="urn:nsA" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><val xsi:type="xs:int">42</val></root>"#,
            &schema,
            None,
        ));
        assert!(!TdmlRunner::verify_infoset_with_schema(
            &doc,
            r#"<root xmlns="urn:wrong"><val>42</val></root>"#,
            &schema,
            None,
        ));
        assert!(!TdmlRunner::verify_infoset_with_schema(
            &doc,
            r#"<root xmlns=""><val>42</val></root>"#,
            &schema,
            None,
        ));
        assert!(!TdmlRunner::verify_infoset_with_schema(
            &doc,
            r#"<root xmlns="urn:nsA"><val xmlns="urn:other">42</val></root>"#,
            &schema,
            None,
        ));
        assert!(!TdmlRunner::verify_infoset_with_schema(
            &doc,
            r#"<root xmlns="urn:nsA" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><val xsi:type="xs:long">42</val></root>"#,
            &schema,
            None,
        ));

        // Float/double pure relative tolerance and signed-zero equality
        let f_zero = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("f"),
            ElementState::Value(DfdlValue::Float(0.0)),
        ));
        assert!(!TdmlRunner::verify_infoset(&f_zero, "<f>1e-7</f>"));
        assert!(!TdmlRunner::verify_infoset(&f_zero, "<f>-0.0</f>"));
        let d_neg_zero = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("d"),
            ElementState::Value(DfdlValue::Double(-0.0)),
        ));
        assert!(!TdmlRunner::verify_infoset(&d_neg_zero, "<d>0.0</d>"));
        assert!(TdmlRunner::verify_infoset(&d_neg_zero, "<d>-0.0</d>"));

        // Strict CR non-stripping when expected has no newline
        let cr_doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("s"),
            ElementState::Value(DfdlValue::String("a\rb".to_string())),
        ));
        assert!(!TdmlRunner::verify_infoset(&cr_doc, "<s>ab</s>"));

        // xs:time preserves sub-millisecond digits (no unconditional millis truncation)
        let t_doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("t"),
            ElementState::Value(DfdlValue::Time("12:00:00.0001".to_string())),
        ));
        assert!(!TdmlRunner::verify_infoset(&t_doc, "<t>12:00:00</t>"));
        assert!(TdmlRunner::verify_infoset(&t_doc, "<t>12:00:00.00010</t>"));

        // Plain .bin string without xsi:type="xs:anyURI" stays a String
        let bin_doc = TdmlRunner::parse_infoset_xml("<s>missing_blob.bin</s>").unwrap();
        assert_eq!(
            bin_doc.root.unwrap().state,
            ElementState::Value(DfdlValue::String("missing_blob.bin".to_string()))
        );
    }

    #[test]
    fn test_tdml_strict_diagnostics_bitstream_missing_model_and_twopass_unparser() {
        // Sub-byte bitstreams_equal must reject 4-bit vs 8-bit mismatch even in MSBF/LSBF
        assert!(!TdmlRunner::bitstreams_equal(&[0x03], 4, &[0x03], 8, false));
        assert!(!TdmlRunner::bitstreams_equal(&[0x03], 4, &[0x03], 8, true));

        // Sub-byte unmappable character returns explicit error
        let bad_subbyte = TdmlDocumentPart {
            part_type: String::from("text"),
            content: String::from("Z"),
            bit_order: Some(String::from("MSBFirst")),
            byte_order: None,
            encoding: Some(String::from("X-DFDL-BITS-LSBF")),
            replace_dfdl_entities: false,
        };
        assert!(TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[bad_subbyte], None).is_err());

        let default_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"><xs:element name="dummy" type="xs:string"/></xs:schema>"#;

        // 1. ignoreCase="false" must NOT match wrong-case expected error
        // 2. Missing model must fail (not silently use default_schema)
        // 3. Unparser twoPass allows canonical Pass-1 output differing from lowercase input if Pass 2 converges
        let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            defaultIgnoreCase="false">
            <tdml:defineSchema name="caseDelim">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" representation="text" encoding="US-ASCII" lengthKind="delimited"/>
                <xs:element name="msg" type="xs:string" dfdl:initiator="HDR:" dfdl:ignoreCase="yes"/>
            </tdml:defineSchema>
            <tdml:parserTestCase name="ic_false_err" root="msg" model="caseDelim">
                <tdml:document>BAD:abc</tdml:document>
                <tdml:errors><tdml:error>delimiter not found</tdml:error></tdml:errors>
            </tdml:parserTestCase>
            <tdml:parserTestCase name="missing_model_case" root="dummy" model="nonexistent_model_xyz.dfdl.xsd">
                <tdml:document>hello</tdml:document>
                <tdml:infoset><tdml:dfdlInfoset><dummy>hello</dummy></tdml:dfdlInfoset></tdml:infoset>
            </tdml:parserTestCase>
            <tdml:unparserTestCase name="unp_twopass_converge" root="msg" model="caseDelim" roundTrip="twoPass">
                <tdml:document>HDR:abc</tdml:document>
                <tdml:infoset><tdml:dfdlInfoset><msg xmlns="http://example.com">abc</msg></tdml:dfdlInfoset></tdml:infoset>
            </tdml:unparserTestCase>
        </tdml:testSuite>"#;

        let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
        let mut s0 = suite.clone();
        s0.test_cases = alloc::vec![suite.test_cases.first().unwrap().clone()];
        let rep0 = TdmlRunner::run_suite(&s0, default_schema);
        assert_eq!(rep0.failed, 1, "ignoreCase=false must reject case-mismatched error: {rep0:?}");

        let mut s1 = suite.clone();
        s1.test_cases = alloc::vec![suite.test_cases.get(1).unwrap().clone()];
        let rep1 = TdmlRunner::run_suite(&s1, default_schema);
        assert_eq!(rep1.failed, 1, "missing model must fail without default_schema fallback: {rep1:?}");

        let mut s2 = suite.clone();
        s2.test_cases = alloc::vec![suite.test_cases.get(2).unwrap().clone()];
        let rep2 = TdmlRunner::run_suite(&s2, default_schema);
        assert_eq!(rep2.passed, 1, "twoPass unparser should pass: {rep2:?}");
    }
