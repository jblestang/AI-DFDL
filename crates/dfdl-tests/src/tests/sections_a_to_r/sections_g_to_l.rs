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
    fn test_section_g_pest_expression_parsing_and_eval() {
        use dfdl_core::expr::{eval_expr, parse_expr, ExprContext};

        let ast = parse_expr("{ fn:concat('Length: ', $len + 10) }").unwrap();
        let path = InfosetPath::root();
        let vars = [("len", DfdlValue::Long(32))];

        let mut ctx = ExprContext::new(None, &path, &vars);
        let val = eval_expr(&ast, &mut ctx).unwrap();
        assert_eq!(val, DfdlValue::String(String::from("Length: 42")));
    }

    #[test]
    fn test_section_g_property_resolution_inheritance() {
        use dfdl_core::expr::PropertyStore;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::schema::ir::{LengthKind, Representation};

        let mut format_defaults = PropertyStore::new();
        format_defaults
            .set_property("byteOrder", "bigEndian")
            .unwrap();
        format_defaults
            .set_property("bitOrder", "mostSignificantBitFirst")
            .unwrap();
        format_defaults.set_property("alignment", "1").unwrap();

        let mut element_props = PropertyStore::new();
        element_props
            .set_property("representation", "binary")
            .unwrap();
        element_props
            .set_property("lengthKind", "explicit")
            .unwrap();
        element_props.set_property("length", "16").unwrap();

        let resolved = element_props
            .to_resolved_properties(Some(&format_defaults))
            .unwrap();
        assert_eq!(resolved.representation, Representation::Binary);
        assert_eq!(resolved.byte_order, ByteOrder::BigEndian);
        assert_eq!(resolved.bit_order, BitOrder::MostSignificantBitFirst);
        assert_eq!(resolved.length_kind, LengthKind::Explicit);
        assert_eq!(resolved.length, Some(16));
        assert_eq!(resolved.alignment, 1);
    }

    #[test]
    fn test_section_h_schema_compiler_end_to_end() {
        use dfdl_schema::SchemaCompiler;
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"/>
    <xs:element name="PacketLength" type="xs:unsignedShort" dfdl:byteOrder="littleEndian" dfdl:lengthKind="explicit" dfdl:length="2"/>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();
        let root = schema.root_term().unwrap();
        assert_eq!(root.name.local_name, "PacketLength");
        assert_eq!(root.properties.byte_order, ByteOrder::LittleEndian);
        assert_eq!(root.properties.length, Some(2));
    }

    #[test]
    fn test_section_h_schema_compiler_invalid_xml_rejection() {
        use dfdl_schema::SchemaCompiler;
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?><xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"></xs:schema>"#;

        let res = compiler.compile_str(xml);
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
    }

    #[test]
    fn test_section_i_bidirectional_kernel_parse_and_unparse() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, UnparserEngine};        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"/>
    <xs:element name="Header" type="xs:int" dfdl:length="4" dfdl:lengthKind="explicit"/>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Parse raw binary bytes [0x00, 0x00, 0x00, 0x2A] -> Int(42)
        let data = [0x00, 0x00, 0x00, 0x2A];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "Header");
        assert_eq!(
            root.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(42))
        );

        // 2. Unparse Infoset document back to binary stream
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        let unparsed_bytes = writer.sink().as_slice();
        assert_eq!(unparsed_bytes, &data);
    }

    #[test]
    fn test_section_j_sequence_infix_separator() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, UnparserEngine};        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix" dfdl:representation="text">
                <xs:element name="Field1" type="xs:int" dfdl:length="3" dfdl:lengthKind="explicit"/>
                <xs:element name="Field2" type="xs:int" dfdl:length="4" dfdl:lengthKind="explicit"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Parse stream "123,4567"
        let data = b"123,4567";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "Record");
        assert_eq!(root.children.len(), 2);

        let dfdl_core::infoset::tree::InfosetNode::Element(ref f1) = root.children.first().unwrap();
        assert_eq!(f1.name.local_name, "Field1");
        assert_eq!(
            f1.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(123))
        );

        let dfdl_core::infoset::tree::InfosetNode::Element(ref f2) = root.children.get(1).unwrap();
        assert_eq!(f2.name.local_name, "Field2");
        assert_eq!(
            f2.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(4567))
        );

        // Unparse back to stream "123,4567"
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
    fn test_section_j_sequence_prefix_separator() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, UnparserEngine};        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence dfdl:separator=";" dfdl:separatorPosition="prefix" dfdl:representation="text">
                <xs:element name="Val1" type="xs:int" dfdl:length="3" dfdl:lengthKind="explicit"/>
                <xs:element name="Val2" type="xs:int" dfdl:length="3" dfdl:lengthKind="explicit"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Parse stream ";100;200"
        let data = b";100;200";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 2);

        let dfdl_core::infoset::tree::InfosetNode::Element(ref v1) = root.children.first().unwrap();
        assert_eq!(
            v1.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(100))
        );

        let dfdl_core::infoset::tree::InfosetNode::Element(ref v2) = root.children.get(1).unwrap();
        assert_eq!(
            v2.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(200))
        );

        // Unparse back to ";100;200"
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
    fn test_section_j_sequence_postfix_separator() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, UnparserEngine};        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence dfdl:separator="|" dfdl:separatorPosition="postfix" dfdl:representation="text">
                <xs:element name="Alpha" type="xs:string" dfdl:length="3" dfdl:lengthKind="explicit"/>
                <xs:element name="Beta" type="xs:string" dfdl:length="3" dfdl:lengthKind="explicit"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Parse stream "abc|def|"
        let data = b"abc|def|";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 2);

        let dfdl_core::infoset::tree::InfosetNode::Element(ref a) = root.children.first().unwrap();
        assert_eq!(
            a.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(String::from("abc")))
        );

        let dfdl_core::infoset::tree::InfosetNode::Element(ref b) = root.children.get(1).unwrap();
        assert_eq!(
            b.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(String::from("def")))
        );

        // Unparse back to "abc|def|"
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
    fn test_section_j_sequence_initiator_and_terminator() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, UnparserEngine};        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="Group">
        <xs:complexType>
            <xs:sequence dfdl:initiator="[" dfdl:terminator="]" dfdl:separator="," dfdl:separatorPosition="infix" dfdl:representation="text">
                <xs:element name="Item1" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit"/>
                <xs:element name="Item2" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Parse stream "[10,20]"
        let data = b"[10,20]";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 2);

        let dfdl_core::infoset::tree::InfosetNode::Element(ref i1) = root.children.first().unwrap();
        assert_eq!(
            i1.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(10))
        );

        let dfdl_core::infoset::tree::InfosetNode::Element(ref i2) = root.children.get(1).unwrap();
        assert_eq!(
            i2.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(20))
        );

        // Unparse back to "[10,20]"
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
    fn test_section_j_sequence_missing_separator_error() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix" dfdl:representation="text">
                <xs:element name="Field1" type="xs:int" dfdl:length="3" dfdl:lengthKind="explicit"/>
                <xs:element name="Field2" type="xs:int" dfdl:length="4" dfdl:lengthKind="explicit"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Invalid stream missing comma separator: "123 4567"
        let data = b"123 4567";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let res = parser.parse_document();
        let err = res.expect_err("Expected parse error due to missing separator");
        assert_eq!(err.kind, DFDLErrorKind::Parse);
        assert!(
            err.message.as_str().contains("sep for 'Field2' failed")
                || err.message.as_str().contains("separator"),
            "Unexpected error message: {}",
            err.message
        );
    }
    #[test]
    fn test_section_k_fixed_array_occurrences() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, UnparserEngine};        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="ListRecord">
        <xs:complexType>
            <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix" dfdl:representation="text">
                <xs:element name="Item" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" minOccurs="3" maxOccurs="3"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Parse text stream "10,20,30"
        let data = b"10,20,30";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 3);

        let dfdl_core::infoset::tree::InfosetNode::Element(ref i1) = root.children.first().unwrap();
        assert_eq!(
            i1.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(10))
        );

        let dfdl_core::infoset::tree::InfosetNode::Element(ref i2) = root.children.get(1).unwrap();
        assert_eq!(
            i2.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(20))
        );

        let dfdl_core::infoset::tree::InfosetNode::Element(ref i3) = root.children.get(2).unwrap();
        assert_eq!(
            i3.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(30))
        );

        // 2. Unparse back to stream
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
    fn test_section_k_expression_array_occurrences() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, UnparserEngine};        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="ExprRecord">
        <xs:complexType>
            <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix" dfdl:representation="text">
                <xs:element name="Item" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:occursCountKind="expression" dfdl:occursCount="{ 3 }" minOccurs="0" maxOccurs="unbounded"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Parse stream "11,22,33"
        let data = b"11,22,33";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 3);

        let dfdl_core::infoset::tree::InfosetNode::Element(ref i1) = root.children.first().unwrap();
        assert_eq!(
            i1.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(11))
        );

        // 2. Unparse back to stream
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
    fn test_section_k_array_min_occurs_violation_error() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="ListRecord">
        <xs:complexType>
            <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix" dfdl:representation="text">
                <xs:element name="Item" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" minOccurs="3" maxOccurs="3"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Stream only contains 2 elements: "10,20" (minOccurs=3 required)
        let data = b"10,20";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let res = parser.parse_document();
        let err = res.expect_err("Expected parse error due to minOccurs violation");
        assert_eq!(err.kind, DFDLErrorKind::Parse);
        assert!(
            err.message.as_str().contains("minimum occurrences violation")
                || err.message.as_str().contains("minOccurs")
                || err.message.as_str().contains("elem prefix/infix sep for 'Item' failed"),
            "Unexpected error message: {}",
            err.message
        );
    }
    #[test]
    fn test_section_l_choice_branch_selection_and_unparsing() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, UnparserEngine};        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="ChoicePayload">
        <xs:complexType>
            <xs:choice dfdl:representation="text">
                <xs:element name="OptionA" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:initiator="A:"/>
                <xs:element name="OptionB" type="xs:int" dfdl:length="3" dfdl:lengthKind="explicit" dfdl:initiator="B:"/>
            </xs:choice>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Parse text stream "B:123" -> OptionA fails on initiator "A:", rolls back -> OptionB succeeds!
        let data = b"B:123";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        let dfdl_core::infoset::tree::InfosetNode::Element(ref opt) =
            root.children.first().unwrap();
        assert_eq!(opt.name.local_name, "OptionB");
        assert_eq!(
            opt.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(123))
        );

        // 2. Unparse back to stream "B:123"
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
    fn test_section_l_choice_discriminator_expression() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, UnparserEngine};        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="DiscPayload">
        <xs:complexType>
            <xs:choice dfdl:representation="text">
                <xs:element name="BranchA" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:discriminator="{ 1 eq 2 }"/>
                <xs:element name="BranchB" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:discriminator="{ 1 eq 1 }"/>
            </xs:choice>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Parse stream "55" -> BranchA parses "55" but discriminator { 1 == 2 } fails! BranchB parses "55" and discriminator { 1 == 1 } succeeds!
        let data = b"55";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        let dfdl_core::infoset::tree::InfosetNode::Element(ref opt) =
            root.children.first().unwrap();
        assert_eq!(opt.name.local_name, "BranchB");
        assert_eq!(
            opt.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(55))
        );

        // Unparse back to "55"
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
    fn test_section_l_choice_all_branches_failed_error() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="ChoicePayload">
        <xs:complexType>
            <xs:choice dfdl:representation="text">
                <xs:element name="OptionA" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:initiator="A:"/>
                <xs:element name="OptionB" type="xs:int" dfdl:length="3" dfdl:lengthKind="explicit" dfdl:initiator="B:"/>
            </xs:choice>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Stream starts with "C:99" matching neither OptionA nor OptionB
        let data = b"C:99";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let res = parser.parse_document();
        let err = res.expect_err("Expected parse error when all choice branches fail");
        assert_eq!(err.kind, DFDLErrorKind::Parse);
        assert!(
            err.message.as_str().contains("All choice branches failed to parse or satisfy discriminators"),
            "Unexpected error message: {}",
            err.message
        );
    }
