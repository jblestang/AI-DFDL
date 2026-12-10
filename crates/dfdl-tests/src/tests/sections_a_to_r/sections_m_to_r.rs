use dfdl_core::error::DFDLErrorKind;
use dfdl_core::infoset::events::{InfosetEvent, InfosetEventSink, InfosetSource};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetBuilder, InfosetTreeSource};
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::{FixedSliceByteSink, VecByteSink};
use dfdl_core::io::source::{BoundedSource, SliceByteSource};
use dfdl_core::io::traits::{BitOrder, ByteOrder, ByteSink, ByteSource, Checkpoint};
use dfdl_core::limits::ResourceLimits;
use dfdl_core::schema::builder::SchemaBuilder;
use dfdl_core::schema::ir::{
    CompiledElement, CompiledSequence, CompiledType, NodeId, TermKind,
};
use dfdl_core::spec::{ConformanceLevel, FeatureProfile, DFDL_1_0_BASELINE};
use dfdl_core::types::{BitOffset, ByteOffset, InfosetPath, QName, SourceLocation};
use dfdl_core::util::{
    checked_add_usize, checked_div_usize, checked_mul_usize, get_checked, get_slice_checked,
};
use dfdl_xml::limits::XmlReaderLimits;
use dfdl_xml::{XmlEvent, XmlReader};

    #[test]
    fn test_section_m_nillable_element_literal_value() {
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, UnparserEngine};
        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="text"/>
    <xs:element name="Code" type="xs:int" nillable="true" dfdl:nilKind="literalValue" dfdl:nilValue="NULL" dfdl:lengthKind="explicit" dfdl:length="4"/>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Stream containing "NULL" -> parsed as Nil state!
        let data = b"NULL";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "Code");
        assert_eq!(root.state, dfdl_core::infoset::state::ElementState::Nil);

        // 2. Unparse back to stream -> writes "NULL"
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        assert_eq!(writer.sink().as_slice(), data);
    }

    #[test]
    fn test_section_m_nillable_element_non_nil() {
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, UnparserEngine};        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" textPadKind="padChar"/>
    <xs:element name="Code" type="xs:int" nillable="true" dfdl:nilKind="literalValue" dfdl:nilValue="NULL" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:textNumberJustification="left"/>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Stream containing "0042" -> parsed as Value(Int(42))
        let data = b"0042";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "Code");
        assert_eq!(
            root.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(42))
        );

        // 2. Unparse back to stream -> writes "42  " (padded to explicit length 4)
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        assert_eq!(writer.sink().as_slice(), b"42  ");
    }

    #[test]
    fn test_section_n_alignment_and_text_trimming() {
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, UnparserEngine};        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" textPadKind="padChar"/>
    <xs:element name="PaddedCode" type="xs:int" dfdl:alignment="2" dfdl:alignmentUnits="bytes" dfdl:lengthKind="explicit" dfdl:length="6" dfdl:textTrimKind="padChar" dfdl:textPadChar="%SP;" dfdl:textNumberJustification="left"/>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Parse text stream "  99  "
        let data = b"  99  ";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "PaddedCode");
        assert_eq!(
            root.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(99))
        );

        // 2. Unparse back to stream -> padded to length 6 "99    "
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        assert_eq!(writer.sink().as_slice(), b"99    ");
    }

    #[test]
    fn test_section_o_input_value_calc_integration() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="text"/>
    <xs:element name="Container">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="CalculatedCode" type="xs:int" dfdl:inputValueCalc="{ 200 + 55 }"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Parse stream with 0 input bytes -> computed via inputValueCalc "{ 200 + 55 }" -> 255
        let data = b"";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "Container");
        let dfdl_core::infoset::tree::InfosetNode::Element(child) = root.children.first().unwrap();
        assert_eq!(child.name.local_name, "CalculatedCode");
        assert_eq!(
            child.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(255))
        );
    }

    #[test]
    fn test_section_p_assert_choice_branch_fallback() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="Payload">
        <xs:complexType>
            <xs:choice dfdl:representation="text">
                <xs:element name="OptA" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:assert="{ 10 lt 5 }"/>
                <xs:element name="OptB" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit"/>
            </xs:choice>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Stream containing "42" -> OptA parses "42" but dfdl:assert { 10 < 5 } fails! Choice rolls back -> OptB parses "42"!
        let data = b"42";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        let dfdl_core::infoset::tree::InfosetNode::Element(ref child) =
            root.children.first().unwrap();
        assert_eq!(child.name.local_name, "OptB");
        assert_eq!(
            child.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(42))
        );
    }

    #[test]
    fn test_section_q_hidden_group_ref_parsing_and_unparsing() {
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, UnparserEngine};        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:group name="Secret">
        <xs:sequence>
            <xs:element name="Magic" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:outputValueCalc="{ 77 }"/>
        </xs:sequence>
    </xs:group>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence dfdl:representation="text">
                <xs:sequence dfdl:hiddenGroupRef="Secret" dfdl:representation="text"/>
                <xs:element name="Data" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Parse bitstream "7742"
        let data = b"7742";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let full_doc = parser.parse_document().unwrap();

        // 2. Public stripped doc contains ONLY "Data", NOT "Magic"
        let public_doc = full_doc.strip_hidden();
        let root = public_doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 1);
        let dfdl_core::infoset::tree::InfosetNode::Element(ref child) =
            root.children.first().unwrap();
        assert_eq!(child.name.local_name, "Data");
        assert_eq!(
            child.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(42))
        );

        // 3. Unparse public_doc -> outputValueCalc for Magic generates "77" + "42" = b"7742"
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&public_doc).unwrap();

        let output_bytes = writer.into_sink().into_vec();
        assert_eq!(&output_bytes, b"7742");
    }

    #[test]
    fn test_section_r_hardening_and_conformance() {
        use dfdl_core::kernel::{ParserEngine, UnparserEngine};
        use dfdl_schema::SchemaCompiler;

        // 1. Stress test raw XML parser against invalid/truncated inputs
        for raw in [
            b"".as_slice(),
            b"<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='A'",
            b"<\x00\xff\xfe random binary garbage >",
        ] {
            if let Ok(xml_str) = core::str::from_utf8(raw) {
                let mut reader = XmlReader::new(xml_str);
                while let Ok(Some(_)) = reader.next_event() {}
            }
        }

        // 2. Stress test schema compiler against invalid schema strings
        let compiler = SchemaCompiler::new();
        for bad_schema in [
            "not xml at all",
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element/></xs:schema>",
        ] {
            assert!(compiler.compile_str(bad_schema).is_err());
        }

        // 3. Stress test bitstream parser against corrupted payloads across complex schema
        let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" encoding="ASCII"/>
    <xs:element name="Packet">
        <xs:complexType>
            <xs:sequence dfdl:representation="text" dfdl:separator=",">
                <xs:element name="Tag" type="xs:int" dfdl:representation="text" dfdl:lengthKind="explicit" dfdl:length="2" dfdl:assert="{ 10 gt 5 }"/>
                <xs:element name="Val" type="xs:int" dfdl:representation="text" dfdl:lengthKind="explicit" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        let schema = compiler.compile_str(schema_xml).unwrap();

        // Truncated, invalid delimiters, binary noise must return Err without panicking
        for malformed in [
            b"10".as_slice(),
            b"10;42".as_slice(),
            b"\x00\xff\xfe\x12\x34".as_slice(),
        ] {
            let mut reader = BitReader::new(
                SliceByteSource::new(malformed),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut parser = ParserEngine::new(&schema, &mut reader);
            assert!(parser.parse_document().is_err());
        }

        // Valid roundtrip check
        let mut reader = BitReader::new(
            SliceByteSource::new(b"10,42"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&schema, &mut reader)
            .parse_document()
            .unwrap()
            .strip_hidden();
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&schema, &mut writer)
            .unparse_document(&doc)
            .unwrap();
        assert_eq!(writer.into_sink().into_vec(), b"10,42");

        // 4. Conformance baseline feature profile check
        assert_eq!(
            dfdl_core::spec::FeatureProfile::extended().level,
            dfdl_core::spec::ConformanceLevel::Extended
        );
    }

