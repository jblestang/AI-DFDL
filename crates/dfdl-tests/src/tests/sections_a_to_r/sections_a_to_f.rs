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
    fn test_section_a_workspace_foundation() {
        assert_eq!(DFDL_1_0_BASELINE.doc_id, "OGF GFD-R-P.240");
        let profile = FeatureProfile::extended();
        assert_eq!(profile.level, ConformanceLevel::Extended);
    }

    #[test]
    fn test_section_b_typed_errors_on_arithmetic_overflow() {
        let res_add = checked_add_usize(usize::MAX, 1);
        assert!(res_add.is_err());
        let err_add = res_add.unwrap_err();
        assert_eq!(err_add.kind, DFDLErrorKind::Parse);

        let res_mul = checked_mul_usize(usize::MAX, 2);
        assert!(res_mul.is_err());

        let res_div_zero = checked_div_usize(100, 0);
        assert!(res_div_zero.is_err());
        assert_eq!(res_div_zero.unwrap_err().kind, DFDLErrorKind::Parse);
    }

    #[test]
    fn test_section_b_typed_errors_on_out_of_bounds_indexing() {
        let buffer = [1, 2, 3];
        let res_elem = get_checked(&buffer, 10);
        assert!(res_elem.is_err());
        assert_eq!(res_elem.unwrap_err().kind, DFDLErrorKind::Parse);

        let res_slice = get_slice_checked(&buffer, 1, 5);
        assert!(res_slice.is_err());
        assert_eq!(res_slice.unwrap_err().kind, DFDLErrorKind::Parse);
    }

    #[test]
    fn test_section_b_vocabulary_types() {
        let qname = QName::with_namespace("http://example.com/dfdl", "header", Some("ex"));
        assert_eq!(qname.local_name, "header");
        assert_eq!(
            qname.namespace.as_ref().map(|n| n.as_str()),
            Some("http://example.com/dfdl")
        );

        let loc = SourceLocation::at_offset(128).with_line_col(10, 5);
        assert_eq!(loc.line, Some(10));
        assert_eq!(loc.column, Some(5));

        let mut path = InfosetPath::root();
        path.try_push("root").unwrap();
        path.try_push("body").unwrap();
        assert_eq!(path.pop().as_ref().map(|s| s.raw_target()), Some("body"));

        let byte_off = ByteOffset(64);
        let bit_off = byte_off.to_bit_offset().unwrap();
        assert_eq!(bit_off, BitOffset(512));
    }

    #[test]
    fn test_section_c_xml_parser_valid_corpus() {
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
                   <xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:dfdl=\"http://www.ogf.org/dfdl/dfdl-1.0/\">\
                       <!-- Header comment -->\
                       <xs:element name=\"header\" type=\"xs:string\">\
                           <![CDATA[Raw CDATA section]]>\
                       </xs:element>\
                   </xs:schema>";

        let mut reader = XmlReader::new(xml);

        let ev_doc = reader.next_event().unwrap().unwrap();
        assert!(matches!(ev_doc, XmlEvent::StartDocument { .. }));

        let ev_schema = reader.next_event().unwrap().unwrap();
        if let XmlEvent::StartElement {
            name, attributes, ..
        } = ev_schema
        {
            assert_eq!(name.local_name, "schema");
            assert_eq!(
                name.namespace.as_ref().map(|n| n.as_str()),
                Some("http://www.w3.org/2001/XMLSchema")
            );
            assert!(attributes.is_empty());
        } else {
            panic!("Expected StartElement schema");
        }

        let ev_comment = reader.next_event().unwrap().unwrap();
        assert!(matches!(ev_comment, XmlEvent::Comment { .. }));

        let ev_elem = reader.next_event().unwrap().unwrap();
        if let XmlEvent::StartElement {
            name, attributes, ..
        } = ev_elem
        {
            assert_eq!(name.local_name, "element");
            assert_eq!(attributes.len(), 2);
        } else {
            panic!("Expected StartElement element");
        }

        let ev_cdata = reader.next_event().unwrap().unwrap();
        if let XmlEvent::CData { content, .. } = ev_cdata {
            assert_eq!(content, "Raw CDATA section");
        } else {
            panic!("Expected CDATA");
        }
    }

    #[test]
    fn test_section_c_xml_duplicate_attribute_error() {
        let xml = "<root attr=\"1\" attr=\"2\"/>";
        let mut reader = XmlReader::new(xml);
        let res = reader.next_event();
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind, DFDLErrorKind::Parse);
    }

    #[test]
    fn test_section_c_xml_undeclared_prefix_error() {
        let xml = "<foo:root/>";
        let mut reader = XmlReader::new(xml);
        let res = reader.next_event();
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind, DFDLErrorKind::Parse);
    }

    #[test]
    fn test_section_c_xml_prohibit_dtd_attack() {
        let xml = "<!DOCTYPE billion [<!ENTITY lol \"lol\">]><root>&lol;</root>";
        let mut reader = XmlReader::new(xml);
        let res = reader.next_event();
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
    }
    #[test]
    fn test_section_c_xml_depth_limit_exhaustion() {
        let xml = "<a><b><c><d><e/></d></c></b></a>";
        let limits = XmlReaderLimits {
            max_depth: 3,
            max_attributes: 10,
            max_token_length: 100,
            max_entity_expansion_bytes: 100,
            strict_namespaces: true,
        };
        let mut reader = XmlReader::with_limits(xml, limits);
        assert!(reader.next_event().is_ok());
        assert!(reader.next_event().is_ok());
        assert!(reader.next_event().is_ok());
        let res_d = reader.next_event();
        assert!(res_d.is_err());
        assert_eq!(res_d.unwrap_err().kind, DFDLErrorKind::ImplementationLimit);
    }

    #[test]
    fn test_section_d_bitstream_msbf_roundtrip() {
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        writer.write_bits(0b101, 3).unwrap();
        writer.write_bits(0b11001, 5).unwrap();
        writer.write_bits(0xABCD, 16).unwrap();

        let bytes = writer.checkpoint();
        assert_eq!(bytes.bit_position, BitOffset(24));

        let _ = writer.rollback(Checkpoint::default());
        let output_bytes = [0b1011_1001, 0xAB, 0xCD];
        let src = SliceByteSource::new(&output_bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        assert_eq!(reader.read_bits(3).unwrap(), 0b101);
        assert_eq!(reader.read_bits(5).unwrap(), 0b11001);
        assert_eq!(reader.read_bits(16).unwrap(), 0xABCD);
    }

    #[test]
    fn test_section_d_bitstream_lsbf_roundtrip() {
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );

        writer.write_bits(0b101, 3).unwrap();
        writer.write_bits(0b11001, 5).unwrap();

        let encoded_bytes = [0b11001101];
        let src = SliceByteSource::new(&encoded_bytes);
        let mut reader = BitReader::new(
            src,
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );

        assert_eq!(reader.read_bits(3).unwrap(), 0b101);
        assert_eq!(reader.read_bits(5).unwrap(), 0b11001);
    }

    #[test]
    fn test_section_d_bounded_source_overrun() {
        let data = [10, 20, 30, 40, 50];
        let src = SliceByteSource::new(&data);
        let mut bounded = BoundedSource::new(src, 2).unwrap();

        let mut buf = [0u8; 2];
        bounded.read_bytes(&mut buf).unwrap();
        assert_eq!(buf, [10, 20]);
        assert!(bounded.read_byte().is_err());
    }

    #[test]
    fn test_section_d_fixed_slice_sink() {
        let mut buf = [0u8; 4];
        let mut sink = FixedSliceByteSink::new(&mut buf);
        sink.write_bytes(&[0x11, 0x22]).unwrap();
        assert_eq!(sink.position(), BitOffset(16));
    }

    #[test]
    fn test_section_d_transactional_rollback_preserves_state() {
        let data = [0x11, 0x22, 0x33, 0x44];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let cp1 = reader.checkpoint();
        assert_eq!(reader.read_bits(16).unwrap(), 0x1122);

        let cp2 = reader.checkpoint();
        assert_eq!(reader.read_bits(16).unwrap(), 0x3344);

        reader.rollback(cp2).unwrap();
        assert_eq!(reader.read_bits(16).unwrap(), 0x3344);

        reader.rollback(cp1).unwrap();
        assert_eq!(reader.read_bits(16).unwrap(), 0x1122);
    }

    #[test]
    fn test_section_e_infoset_state_distinctions() {
        let val = DfdlValue::Int(100);
        assert_eq!(val.simple_type(), DfdlSimpleType::Int);

        let st_val = ElementState::Value(val);
        let st_empty = ElementState::Empty;
        let st_nil = ElementState::Nil;
        let st_absent = ElementState::Absent;
        let st_noval = ElementState::NoValue;

        assert!(st_val.is_value());
        assert!(st_empty.is_empty_value());
        assert!(st_nil.is_nil());
        assert!(st_absent.is_absent());
        assert!(!st_noval.is_value());
    }

    #[test]
    fn test_section_e_infoset_tree_builder_and_event_stream_roundtrip() {
        let qn_doc = QName::local("Document");
        let qn_header = QName::local("Header");
        let qn_status = QName::local("Status");

        let mut builder = InfosetBuilder::with_limits(ResourceLimits::default());
        builder.push_event(InfosetEvent::StartDocument).unwrap();

        builder
            .push_event(InfosetEvent::StartElement {
                name: qn_doc.clone(),
                is_nil: false,
            })
            .unwrap();

        builder
            .push_event(InfosetEvent::SimpleValue {
                name: qn_header.clone(),
                value: DfdlValue::String(String::from("MainHeader")),
            })
            .unwrap();

        builder
            .push_event(InfosetEvent::NilValue {
                name: qn_status.clone(),
            })
            .unwrap();

        builder
            .push_event(InfosetEvent::EndElement {
                name: qn_doc.clone(),
            })
            .unwrap();

        builder.push_event(InfosetEvent::EndDocument).unwrap();

        let doc = builder.build().unwrap();
        assert_eq!(doc.total_nodes, 3);

        let mut stream = InfosetTreeSource::from_document(&doc).unwrap();
        assert_eq!(
            stream.next_event().unwrap(),
            Some(InfosetEvent::StartDocument)
        );
        assert!(matches!(
            stream.next_event().unwrap(),
            Some(InfosetEvent::StartElement { .. })
        ));
        assert!(matches!(
            stream.next_event().unwrap(),
            Some(InfosetEvent::SimpleValue { .. })
        ));
        assert!(matches!(
            stream.next_event().unwrap(),
            Some(InfosetEvent::NilValue { .. })
        ));
        assert!(matches!(
            stream.next_event().unwrap(),
            Some(InfosetEvent::EndElement { .. })
        ));
        assert_eq!(
            stream.next_event().unwrap(),
            Some(InfosetEvent::EndDocument)
        );
    }

    #[test]
    fn test_section_f_schema_ir_manual_builder_without_xml() {
        let mut builder = SchemaBuilder::new();

        let child_elem = CompiledElement {
            name: QName::local("count"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let child_id = builder
            .add_term(QName::local("count"), TermKind::Element(child_elem))
            .unwrap();

        let seq = CompiledSequence {
            members: Vec::from([child_id]),
        };
        let seq_id = builder
            .add_term(QName::local("seq"), TermKind::Sequence(seq))
            .unwrap();

        let root_elem = CompiledElement {
            name: QName::local("header"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term(QName::local("header"), TermKind::Element(root_elem))
            .unwrap();
        builder.set_root(root_id);

        let schema = builder.build().unwrap();
        let root_term = schema.root_term().unwrap();
        assert_eq!(root_term.id, root_id);
        assert_eq!(root_term.name.local_name, "header");
    }

    #[test]
    fn test_section_f_schema_ir_cycle_detection() {
        let mut builder = SchemaBuilder::new();

        let id1 = NodeId(0);
        let id2 = NodeId(1);

        let seq1 = CompiledSequence {
            members: Vec::from([id2]),
        };
        let seq2 = CompiledSequence {
            members: Vec::from([id1]), // Cycle id1 -> id2 -> id1
        };

        builder
            .add_term(QName::local("seq1"), TermKind::Sequence(seq1))
            .unwrap();
        builder
            .add_term(QName::local("seq2"), TermKind::Sequence(seq2))
            .unwrap();
        builder.set_root(id1);

        let res = builder.build();
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
    }
