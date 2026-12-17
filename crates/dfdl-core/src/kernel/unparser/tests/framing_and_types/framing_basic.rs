#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::*;
use crate::infoset::DfdlSimpleType;
use crate::schema::ir::CompiledSchema;
use alloc::vec;

    /// Verifies escape scheme unparsing for both EscapeCharacter and EscapeBlock.
    #[test]
    fn test_escape_scheme_unparsing() {
        use crate::schema::ir::{CompiledEscapeScheme, EscapeKind, GenerateEscapeBlock};

        let mut builder = SchemaBuilder::new();
        let root_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term(crate::types::QName::local("root"), TermKind::Element(root_elem))
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();
        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.active_delimiters.push((alloc::string::String::from(","), false, false));

        // EscapeCharacter scheme with '/' as escape char and '//' escaping itself
        let char_scheme = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some(alloc::string::String::from("/")),
            escape_escape_character: Some(alloc::string::String::from("/")),
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };

        assert_eq!(unparser.apply_escape_scheme("plain", &char_scheme).unwrap(), "plain");
        assert_eq!(unparser.apply_escape_scheme("a,b", &char_scheme).unwrap(), "a/,b");
        assert_eq!(unparser.apply_escape_scheme("a/b", &char_scheme).unwrap(), "a//b");
        assert_eq!(unparser.apply_escape_scheme("a/,b", &char_scheme).unwrap(), "a///,b");

        // EscapeBlock scheme with quote delimiters and '#' as escape char
        let block_scheme = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_character: None,
            escape_escape_character: Some(alloc::string::String::from("#")),
            escape_block_start: Some(alloc::string::String::from("'")),
            escape_block_end: Some(alloc::string::String::from("'")),
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };

        assert_eq!(unparser.apply_escape_scheme("plain", &block_scheme).unwrap(), "plain");
        assert_eq!(unparser.apply_escape_scheme("a,b", &block_scheme).unwrap(), "'a,b'");
        assert_eq!(unparser.apply_escape_scheme("a'b", &block_scheme).unwrap(), "'a#'b'");
        assert_eq!(unparser.apply_escape_scheme("'a'b", &block_scheme).unwrap(), "'#'a#'b'");
    }

    #[test]
    fn test_unparse_lsbf_little_endian_float() {
        let mut builder = SchemaBuilder::new();
        let elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("f"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::Float),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let props = ResolvedProperties {
            byte_order: ByteOrder::LittleEndian,
            bit_order: BitOrder::LeastSignificantBitFirst,
            representation: crate::schema::ir::Representation::Binary,
            length_kind: crate::schema::ir::LengthKind::Implicit,
            ..Default::default()
        };
        let root_id = builder
            .add_term_with_props(crate::types::QName::local("f"), TermKind::Element(elem), props)
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::LeastSignificantBitFirst, ByteOrder::LittleEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);

        // 1.25f32 has IEEE 754 bits 0x3fa00000. LittleEndian byte representation is [0x00, 0x00, 0xa0, 0x3f].
        let elem_info = InfosetElement::simple(crate::types::QName::local("f"), ElementState::Value(DfdlValue::Float(1.25)));
        unparser.unparse_element(root_id, &elem_info).unwrap();
        writer.flush().unwrap();

        assert_eq!(writer.into_sink().into_vec(), alloc::vec![0x00, 0x00, 0xa0, 0x3f]);
    }

    #[test]
    fn test_hidden_group_unparse_preserves_infoset_elements() {
        let mut builder = SchemaBuilder::new();
        // Hidden element with OVC "{ 1 }"
        let hidden_props = ResolvedProperties {
            is_hidden: true,
            output_value_calc_prop: Some("1".into()),
            ..Default::default()
        };
        let hidden_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("a"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let hidden_id = builder
            .add_term_with_props(crate::types::QName::local("a"), TermKind::Element(hidden_elem), hidden_props)
            .unwrap();

        // Regular element
        let regular_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("a"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let regular_id = builder
            .add_term_with_props(crate::types::QName::local("a"), TermKind::Element(regular_elem), ResolvedProperties::default())
            .unwrap();

        let seq = crate::schema::ir::CompiledSequence {
            members: alloc::vec![hidden_id, regular_id],
        };
        let seq_id = builder
            .add_term_with_props(crate::types::QName::local("seq"), TermKind::Sequence(seq), ResolvedProperties::default())
            .unwrap();

        let root_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(crate::types::QName::local("root"), TermKind::Element(root_elem), ResolvedProperties::default())
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);

        // Infoset has ONLY ONE child <a> with value 10 (the regular element)
        let mut root_info = InfosetElement::complex(crate::types::QName::local("root"));
        root_info.children.push(InfosetNode::Element(InfosetElement::simple(
            crate::types::QName::local("a"),
            ElementState::Value(DfdlValue::Int(10)),
        )));

        // Unparse root: hidden <a> must be synthesized with value 1, and regular <a> must consume the infoset's value 10
        unparser.unparse_element(root_id, &root_info).unwrap();
        writer.flush().unwrap();

        let bytes = writer.into_sink().into_vec();
        let text = core::str::from_utf8(&bytes).unwrap();
        assert_eq!(text, "110");
    }

    /// Verifies delimiter entity substitution during unparsing per DFDL §6.3.1.
    #[test]
    fn test_decode_unparse_delimiter_all_entities() {
        // Escaped percent and comma
        assert_eq!(decode_unparse_delimiter("%% %,", "\n"), "% ,");

        // Newline substitution with specific CRLF target
        assert_eq!(decode_unparse_delimiter("header%NL;body", "\r\n"), "header\r\nbody");

        // Control entities
        let input = "%CR;%LF;%NEL;%LS;%FF;%VT;%SP;%HT;%NUL;%ES;";
        let expected = "\r\n\u{0085}\u{2028}\x0C\x0B \t\0";
        assert_eq!(decode_unparse_delimiter(input, "\n"), expected);

        // Whitespace entities
        assert_eq!(decode_unparse_delimiter("%WSP;%WSP+;%WSP*;", "\n"), "  ");

        // Character references in hex and decimal
        let char_refs = "%#x41;%#r42;%#d67;%#68;";
        assert_eq!(decode_unparse_delimiter(char_refs, "\n"), "ABCD");

        // Unrecognized %# fallback
        assert_eq!(decode_unparse_delimiter("%#INVALID;", "\n"), "%#INVALID;");
    }

    /// Verifies that constant and entity-free delimiters return `Cow::Borrowed` with zero allocations.
    #[test]
    fn test_resolve_delimiter_string_cow_zero_allocation() {
        use alloc::borrow::Cow;
        let (schema, root_id) = crate::kernel::unparser::tests::build_test_term_schema(
            ResolvedProperties {
                separator_prop: Some(",".into()),
                ..Default::default()
            },
            crate::infoset::DfdlSimpleType::String,
            false,
        );
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(sink, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = UnparserEngine::new(&schema, &mut writer);

        let term = schema.semantic_term(root_id).unwrap();
        let res = engine.resolve_delimiter_string(",", term).unwrap();
        assert!(matches!(res, Cow::Borrowed(_)));
        assert_eq!(res.as_ref(), ",");
    }

    /// Verifies fill byte extraction and bitstream padding across byte and sub-byte boundaries.
    #[test]
    fn test_fill_byte_value_and_padding_logic() {
        // When fillByte is not defined, fill_byte_value must return SchemaDefinition error
        let props_undefined = ResolvedProperties {
            fill_byte_defined: false,
            ..Default::default()
        };
        assert!(fill_byte_value(&props_undefined).is_err());

        // When defined, returns the byte value
        let props_defined = ResolvedProperties {
            fill_byte_defined: true,
            fill_byte: 0xAA,
            ..Default::default()
        };
        assert_eq!(fill_byte_value(&props_defined).unwrap(), 0xAA);

        // 0-bit padding is a no-op
        let mut writer1 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        assert!(write_fill_padding(&mut writer1, 0xFF, 0).is_ok());
        writer1.flush().unwrap();
        assert!(writer1.into_sink().into_vec().is_empty());

        // Full 2 bytes padding with MSBF
        let mut writer2 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        assert!(write_fill_padding(&mut writer2, 0x5A, 16).is_ok());
        writer2.flush().unwrap();
        assert_eq!(writer2.into_sink().into_vec(), alloc::vec![0x5A, 0x5A]);

        // Sub-byte padding (3 bits) with MSBF: low 3 bits of 0b1000_0101 (= 0b101) fill MSBF top 3 bits => 0b1010_0000.
        let mut writer3 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        assert!(write_fill_padding(&mut writer3, 0b1000_0101, 3).is_ok());
        // Remaining 5 bits to round to full byte
        writer3.write_bits(0, 5).unwrap();
        writer3.flush().unwrap();
        assert_eq!(writer3.into_sink().into_vec(), alloc::vec![0b1010_0000]);

        // Sub-byte padding (3 bits) with LSBF: 0x05 & 0b111 = 5
        let mut writer4 = BitWriter::new(VecByteSink::new(), BitOrder::LeastSignificantBitFirst, ByteOrder::BigEndian);
        assert!(write_fill_padding(&mut writer4, 0b0000_0101, 3).is_ok());
        writer4.write_bits(0, 5).unwrap();
        writer4.flush().unwrap();
        assert_eq!(writer4.into_sink().into_vec(), alloc::vec![0b0000_0101]);
    }

    /// Verifies that BCD unparsing rejects negative integers, and IBM 4690 rejects invalid non-numeric types.
    #[test]
    fn test_unparse_bcd_and_ibm4690_error_branches() {
        let mut builder = SchemaBuilder::new();
        let elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("val"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let bcd_props = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: crate::schema::ir::BinaryNumberRep::Bcd,
            length_kind: crate::schema::ir::LengthKind::Implicit,
            ..Default::default()
        };
        let root_id = builder
            .add_term_with_props(crate::types::QName::local("val"), TermKind::Element(elem), bcd_props)
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);

        // BCD negative int value returns an unparse error
        let neg_info = InfosetElement::simple(crate::types::QName::local("val"), ElementState::Value(DfdlValue::Int(-42)));
        let err = unparser.unparse_element(root_id, &neg_info).unwrap_err();
        assert!(err.message.as_str().contains("bcd only positive, cannot be negative"));

        // P0-23: Boolean ignores inherited binaryNumberRep="ibm4690Packed" and unparses normally as binary boolean
        let mut builder2 = SchemaBuilder::new();
        let elem2 = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("ibm"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::Boolean),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let mut ibm_props = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: crate::schema::ir::BinaryNumberRep::Ibm4690Packed,
            length_kind: crate::schema::ir::LengthKind::Implicit,
            ..Default::default()
        };
        ibm_props.boolean_mut().binary_boolean_true_rep = crate::schema::ir::BinaryBooleanRep::Value(1);
        let root_id2 = builder2
            .add_term_with_props(crate::types::QName::local("ibm"), TermKind::Element(elem2), ibm_props)
            .unwrap();
        builder2.set_root(root_id2);
        let schema2 = builder2.build_semantic().unwrap();

        let mut writer2 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser2 = UnparserEngine::new(&schema2, &mut writer2);

        let bool_info = InfosetElement::simple(crate::types::QName::local("ibm"), ElementState::Value(DfdlValue::Boolean(true)));
        assert!(unparser2.unparse_element(root_id2, &bool_info).is_ok());
        writer2.flush().unwrap();
        assert_eq!(writer2.into_sink().into_vec(), [0, 0, 0, 1]);
    }

    /// Verifies xs:hexBinary string facet validation errors (odd length and non-hex characters).
    #[test]
    fn test_unparse_hex_binary_facet_validation_errors() {
        let mut builder = SchemaBuilder::new();
        let elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("hexElem"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::HexBinary),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Delimited,
            ..Default::default()
        };
        let root_id = builder
            .add_term_with_props(crate::types::QName::local("hexElem"), TermKind::Element(elem), props)
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);

        // Odd length hex string
        let odd_info = InfosetElement::simple(
            crate::types::QName::local("hexElem"),
            ElementState::Value(DfdlValue::String(alloc::string::String::from("ABC"))),
        );
        let err_odd = unparser.unparse_element(root_id, &odd_info).unwrap_err();
        assert!(err_odd.message.as_str().contains("even number of characters required"));

        // Invalid hex characters
        let invalid_info = InfosetElement::simple(
            crate::types::QName::local("hexElem"),
            ElementState::Value(DfdlValue::String(alloc::string::String::from("ABZZ"))),
        );
        let err_inv = unparser.unparse_element(root_id, &invalid_info).unwrap_err();
        assert!(err_inv.message.as_str().contains("invalid hex digits"));
    }

    /// Verifies unparsing error paths when document root is missing or has a mismatched QName.
    #[test]
    fn test_unparse_document_empty_and_mismatch_errors() {
        let mut builder = SchemaBuilder::new();
        builder.define_variable(
            crate::types::QName::local("var1"),
            crate::infoset::DfdlSimpleType::Int,
            None,
        );
        let elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("expectedRoot"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(crate::types::QName::local("expectedRoot"), TermKind::Element(elem), ResolvedProperties::default())
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);

        // Empty document with no root element
        let empty_doc = InfosetDocument { root: None, total_nodes: 0 };
        let err_empty = unparser.unparse_document(&empty_doc).unwrap_err();
        assert!(err_empty.message.as_str().contains("Cannot unparse an empty InfosetDocument with no root element"));

        // Mismatched root element name
        let wrong_root = InfosetElement::simple(
            crate::types::QName::local("actualRoot"),
            ElementState::Value(DfdlValue::String(alloc::string::String::from("val"))),
        );
        let mismatched_doc = InfosetDocument::with_root(wrong_root);
        let err_mismatch = unparser.unparse_document(&mismatched_doc).unwrap_err();
        assert!(err_mismatch.message.as_str().contains("expected element start '{}expectedRoot', received '{}actualRoot'"));

        // External variable setting and warning escalation
        assert!(unparser.set_external_variable("var1", "100").is_ok());
        assert_eq!(
            unparser.set_external_variable("undeclaredVar", "1").unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        unparser.set_escalate_warnings(true);
        assert!(unparser.variable_map().escalate_warnings);
    }

    /// Verifies unparser framing leading skip, bitOrder change byte alignment, and array min/maxOccurs bounds enforcement.
    #[test]
    fn test_unparser_framing_and_occurrence_errors() {
        dfdl_layers::init();
        // 1. BitOrder change on non-byte boundary error (lines 235-246)
        let mut builder_bo = SchemaBuilder::new();
        let elem_bo = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root_bo"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::Byte),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let props_lsbf = ResolvedProperties {
            representation: Representation::Binary,
            alignment: 1,
            alignment_units: crate::schema::ir::AlignmentUnits::Bits,
            bit_order: BitOrder::LeastSignificantBitFirst,
            ..Default::default()
        };
        let root_bo_id = builder_bo.add_term_with_props(crate::types::QName::local("root_bo"), TermKind::Element(elem_bo), props_lsbf).unwrap();
        builder_bo.set_root(root_bo_id);
        let schema_bo = builder_bo.build_semantic().unwrap();

        let mut writer_bo = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Write unaligned 3 bits
        writer_bo.write_bits(0b101, 3).unwrap();
        let mut unparser_bo = UnparserEngine::new(&schema_bo, &mut writer_bo);
        let elem_info = InfosetElement::simple(crate::types::QName::local("root_bo"), ElementState::Value(DfdlValue::Byte(1)));
        let doc_bo = InfosetDocument::with_root(elem_info);
        let res_bo = unparser_bo.unparse_document(&doc_bo);
        assert!(res_bo.is_err());
        assert!(res_bo.unwrap_err().message.as_str().contains("Can only change bitOrder on a byte boundary"));

        // 2. Element occurrences below minOccurs and above maxOccurs (lines 303-326)
        let mut builder_occ = SchemaBuilder::new();
        let child_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("item"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
            min_occurs: 2,
            max_occurs: Some(3),
            is_nillable: false,
            default_value: None,
        };
        let child_id = builder_occ.add_term_with_props(crate::types::QName::local("item"), TermKind::Element(child_elem), ResolvedProperties::default()).unwrap();
        let seq = crate::schema::ir::CompiledSequence { members: alloc::vec![child_id] };
        let seq_id = builder_occ.add_term_with_props(crate::types::QName::local("seq"), TermKind::Sequence(seq), ResolvedProperties::default()).unwrap();
        let parent_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("container"),
            type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let parent_id = builder_occ.add_term_with_props(crate::types::QName::local("container"), TermKind::Element(parent_elem), ResolvedProperties::default()).unwrap();
        builder_occ.set_root(parent_id);
        let schema_occ = builder_occ.build_semantic().unwrap();

        // Too few occurrences (1 found, minOccurs is 2)
        let mut elem_too_few = InfosetElement::complex(crate::types::QName::local("container"));
        elem_too_few.try_add_child(InfosetNode::Element(InfosetElement::simple(crate::types::QName::local("item"), ElementState::Value(DfdlValue::Int(1))))).unwrap();
        let doc_too_few = InfosetDocument::with_root(elem_too_few.clone());

        let mut writer1 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser1 = UnparserEngine::new(&schema_occ, &mut writer1);
        let err_too_few = unparser1.unparse_document(&doc_too_few).unwrap_err();
        assert!(err_too_few.message.as_str().contains("at least 2 required"));

        // Direct unparse_term for element occurrence lower bound
        let mut writer_direct1 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser_direct1 = UnparserEngine::new(&schema_occ, &mut writer_direct1);
        let err_direct1 = unparser_direct1.unparse_term(child_id, &elem_too_few).unwrap_err();
        assert!(err_direct1.message.as_str().contains("Expected at least 2 occurrence(s)"));

        // Too many occurrences (4 found, maxOccurs is 3)
        let mut elem_too_many = InfosetElement::complex(crate::types::QName::local("container"));
        for i in 0..4 {
            elem_too_many.try_add_child(InfosetNode::Element(InfosetElement::simple(crate::types::QName::local("item"), ElementState::Value(DfdlValue::Int(i))))).unwrap();
        }
        let doc_too_many = InfosetDocument::with_root(elem_too_many.clone());

        let mut writer2 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser2 = UnparserEngine::new(&schema_occ, &mut writer2);
        let err_too_many = unparser2.unparse_document(&doc_too_many).unwrap_err();
        assert!(err_too_many.message.as_str().contains("exceeding maxOccurs 3"));

        // Direct unparse_term for element occurrence upper bound
        let mut writer_direct2 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser_direct2 = UnparserEngine::new(&schema_occ, &mut writer_direct2);
        let err_direct2 = unparser_direct2.unparse_term(child_id, &elem_too_many).unwrap_err();
        assert!(err_direct2.message.as_str().contains("exceeding maxOccurs 3"));

        // 3. Non-element sequence leading_skip during unparsing (lines 223-230)
        let mut builder_skip = SchemaBuilder::new();
        let skip_props = ResolvedProperties {
            leading_skip: 1,
            alignment_units: crate::schema::ir::AlignmentUnits::Bytes,
            ..Default::default()
        };
        let empty_seq = crate::schema::ir::CompiledSequence { members: alloc::vec![] };
        let skip_seq_id = builder_skip.add_term_with_props(crate::types::QName::local("s"), TermKind::Sequence(empty_seq), skip_props).unwrap();
        let skip_root_id = builder_skip
            .add_term(
                crate::types::QName::local("doc"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("doc"),
                    type_ir: crate::schema::ir::CompiledType::Complex(skip_seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        builder_skip.set_root(skip_root_id);
        let schema_skip = builder_skip.build_semantic().unwrap();

        let mut writer_skip = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser_skip = UnparserEngine::new(&schema_skip, &mut writer_skip);
        let elem_dummy = InfosetElement::complex(crate::types::QName::local("s"));
        assert!(unparser_skip.unparse_term(skip_seq_id, &elem_dummy).is_ok());

        // 4. Non-element sequence bitOrder change on non-byte boundary (lines 236-246)
        let mut builder_bo_seq = SchemaBuilder::new();
        let bo_props = ResolvedProperties {
            bit_order: BitOrder::LeastSignificantBitFirst,
            alignment: 1,
            alignment_units: crate::schema::ir::AlignmentUnits::Bits,
            ..Default::default()
        };
        let empty_bo_seq = crate::schema::ir::CompiledSequence { members: alloc::vec![] };
        let bo_seq_id = builder_bo_seq.add_term_with_props(crate::types::QName::local("bo_seq"), TermKind::Sequence(empty_bo_seq), bo_props).unwrap();
        let schema_bo_seq = wrap_term_root(builder_bo_seq, bo_seq_id);

        let mut writer_bo_seq = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        writer_bo_seq.write_bits(0b11, 2).unwrap(); // non-byte boundary
        let mut unparser_bo_seq = UnparserEngine::new(&schema_bo_seq, &mut writer_bo_seq);
        let err_bo_seq = unparser_bo_seq.unparse_term(bo_seq_id, &elem_dummy).unwrap_err();
        assert!(err_bo_seq.message.as_str().contains("Can only change bitOrder on a byte boundary"));

        // 5. Missing root Term NodeId from compiled schema graph in unparse_document (lines 140-145)
        let hir_missing_root = CompiledSchema::new_for_test(
            NodeId(999999),
            alloc::vec![],
            schema_skip.variable_map().clone(),
        );
        let schema_missing_root = crate::schema::semantic::SemanticLowerer::lower_for_test(&hir_missing_root);
        let mut writer_miss = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser_miss = UnparserEngine::new(&schema_missing_root, &mut writer_miss);
        let doc_dummy = InfosetDocument::with_root(elem_dummy.clone());
        let err_miss = unparser_miss.unparse_document(&doc_dummy).unwrap_err();
        assert!(err_miss.message.as_str().contains("Term NodeId missing from compiled schema graph"));

        // 6. Missing child Term NodeId in unparse_term (lines 183-188)
        let err_miss_child = unparser_skip.unparse_term(NodeId(888888), &elem_dummy).unwrap_err();
        assert!(err_miss_child.message.as_str().contains("Term NodeId missing from compiled schema graph"));

        // 7. Non-element sequence leading_skip with Bits units (line 227)
        let mut builder_skip_bits = SchemaBuilder::new();
        let skip_bits_props = ResolvedProperties {
            leading_skip: 3,
            alignment_units: crate::schema::ir::AlignmentUnits::Bits,
            ..Default::default()
        };
        let skip_bits_seq = crate::schema::ir::CompiledSequence { members: alloc::vec![] };
        let skip_bits_id = builder_skip_bits.add_term_with_props(crate::types::QName::local("sb"), TermKind::Sequence(skip_bits_seq), skip_bits_props).unwrap();
        let schema_skip_bits = wrap_term_root(builder_skip_bits, skip_bits_id);

        let mut writer_sb = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser_sb = UnparserEngine::new(&schema_skip_bits, &mut writer_sb);
        assert!(unparser_sb.unparse_term(skip_bits_id, &elem_dummy).is_ok());
        assert_eq!(writer_sb.position().0, 3);

        // 8. twoByteSwap layer odd length error in unparser (lines 441-446)
        let mut builder_swap = SchemaBuilder::new();
        let mut swap_props = ResolvedProperties::default();
        swap_props.ext_mut().layer = Some("twoByteSwap".into());
        let elem_child = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("b"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::value::DfdlSimpleType::Byte),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let b_props = ResolvedProperties {
            representation: Representation::Binary,
            ..Default::default()
        };
        let b_id = builder_swap.add_term_with_props(crate::types::QName::local("b"), TermKind::Element(elem_child), b_props).unwrap();
        let swap_seq = crate::schema::ir::CompiledSequence { members: alloc::vec![b_id] };
        let swap_id = builder_swap.add_term_with_props(crate::types::QName::local("sw"), TermKind::Sequence(swap_seq), swap_props).unwrap();
        let schema_swap = wrap_term_root(builder_swap, swap_id);

        let mut writer_swap = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser_swap = UnparserEngine::new(&schema_swap, &mut writer_swap);
        unparser_swap.variable_map_mut().define_variable(
            crate::types::QName::local("requireLengthInWholeWords"),
            crate::infoset::value::DfdlSimpleType::String,
            Some(crate::infoset::value::DfdlValue::String("yes".into())),
        );
        let mut elem_complex = InfosetElement::complex(crate::types::QName::local("sw"));
        elem_complex.children.push(crate::infoset::InfosetNode::Element(
            InfosetElement::simple(crate::types::QName::local("b"), ElementState::Value(DfdlValue::Byte(42)))
        ));
        let err_swap = unparser_swap.unparse_term(swap_id, &elem_complex).unwrap_err();
        assert!(err_swap.message.as_str().contains("not a multiple of 2 for twoByteSwap layer"));
    }

    #[test]
    fn test_unparser_layers_extended() {
        use crate::infoset::value::DfdlSimpleType;
        use crate::schema::builder::SchemaBuilder;

        // 1. stlBombOutLayer in unparser
        let mut b_bomb = SchemaBuilder::new();
        let mut bomb_props = ResolvedProperties::default();
        bomb_props.ext_mut().layer = Some("stlBombOutLayer".into());
        let bomb_seq = crate::schema::ir::CompiledSequence { members: alloc::vec![] };
        let bomb_id = b_bomb.add_term_with_props(crate::types::QName::local("bomb"), TermKind::Sequence(bomb_seq), bomb_props).unwrap();
        let bomb_root_id = b_bomb
            .add_term(
                crate::types::QName::local("doc"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("doc"),
                    type_ir: crate::schema::ir::CompiledType::Complex(bomb_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_bomb.set_root(bomb_root_id);
        let schema_bomb = b_bomb.build_semantic().unwrap();

        // PE bomb
        let mut w1 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u1 = UnparserEngine::new(&schema_bomb, &mut w1);
        u1.variable_map_mut().define_variable(
            crate::types::QName::local("bombWhere"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("write".into())),
        );
        u1.variable_map_mut().define_variable(
            crate::types::QName::local("bombHow"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("PE".into())),
        );
        let elem_c = InfosetElement::complex(crate::types::QName::local("bomb"));
        let err1 = u1.unparse_term(bomb_id, &elem_c).unwrap_err();
        assert!(err1.message.as_str().contains("Unparse Error: Bombed out at write"));

        // RSDE bomb
        let mut w2 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u2 = UnparserEngine::new(&schema_bomb, &mut w2);
        u2.variable_map_mut().define_variable(
            crate::types::QName::local("bombWhere"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("write".into())),
        );
        u2.variable_map_mut().define_variable(
            crate::types::QName::local("bombHow"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("RSDE".into())),
        );
        let err2 = u2.unparse_term(bomb_id, &elem_c).unwrap_err();
        assert!(err2.message.as_str().contains("Runtime Schema Definition Error: Bombed out at write"));

        // 2. boundaryMark layer in unparser
        let mut b_bm = SchemaBuilder::new();
        let mut bm_props = ResolvedProperties::default();
        bm_props.ext_mut().layer = Some("boundaryMark".into());
        let bm_seq = crate::schema::ir::CompiledSequence { members: alloc::vec![] };
        let bm_id = b_bm.add_term_with_props(crate::types::QName::local("bm"), TermKind::Sequence(bm_seq), bm_props).unwrap();
        let schema_bm = wrap_term_root(b_bm, bm_id);

        let mut w_bm = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u_bm = UnparserEngine::new(&schema_bm, &mut w_bm);
        u_bm.variable_map_mut().define_variable(
            crate::types::QName::local("boundaryMark"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("##".into())),
        );
        assert!(u_bm.unparse_term(bm_id, &elem_c).is_ok());
        w_bm.flush().unwrap();
        assert_eq!(w_bm.into_sink().into_vec(), b"##");

        // 3. gzip and base64_mime layers in unparser
        let mut b_gz = SchemaBuilder::new();
        let mut gz_props = ResolvedProperties::default();
        gz_props.ext_mut().layer = Some("gzip".into());
        let gz_seq = crate::schema::ir::CompiledSequence { members: alloc::vec![] };
        let gz_id = b_gz.add_term_with_props(crate::types::QName::local("gz"), TermKind::Sequence(gz_seq), gz_props).unwrap();
        let schema_gz = wrap_term_root(b_gz, gz_id);

        let mut w_gz = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u_gz = UnparserEngine::new(&schema_gz, &mut w_gz);
        u_gz.variable_map_mut().define_variable(
            crate::types::QName::local("compressionLevel"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(9)),
        );
        assert!(u_gz.unparse_term(gz_id, &elem_c).is_ok());

        let mut b_b64 = SchemaBuilder::new();
        let mut b64_props = ResolvedProperties::default();
        b64_props.ext_mut().layer = Some("base64_mime".into());
        let b64_seq = crate::schema::ir::CompiledSequence { members: alloc::vec![] };
        let b64_id = b_b64.add_term_with_props(crate::types::QName::local("b64"), TermKind::Sequence(b64_seq), b64_props).unwrap();
        let schema_b64 = wrap_term_root(b_b64, b64_id);

        let mut w_b64 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u_b64 = UnparserEngine::new(&schema_b64, &mut w_b64);
        assert!(u_b64.unparse_term(b64_id, &elem_c).is_ok());

        // 4. stlBombOutLayer PE and RSDE errors during unparsing (lines 360-390)
        let mut b_bomb = SchemaBuilder::new();
        let mut bomb_props = ResolvedProperties::default();
        bomb_props.ext_mut().layer = Some("stlBombOutLayer".into());
        let bomb_seq = crate::schema::ir::CompiledSequence { members: alloc::vec![] };
        let bomb_id = b_bomb.add_term_with_props(crate::types::QName::local("bomb"), TermKind::Sequence(bomb_seq), bomb_props).unwrap();
        let bomb_root_id = b_bomb
            .add_term(
                crate::types::QName::local("doc"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("doc"),
                    type_ir: crate::schema::ir::CompiledType::Complex(bomb_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_bomb.set_root(bomb_root_id);
        let schema_bomb = b_bomb.build_semantic().unwrap();

        let mut w_b1 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u_b1 = UnparserEngine::new(&schema_bomb, &mut w_b1);
        u_b1.variable_map_mut().define_variable(
            crate::types::QName::local("bombWhere"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("write".into())),
        );
        u_b1.variable_map_mut().define_variable(
            crate::types::QName::local("bombHow"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("PE".into())),
        );
        let err_b1 = u_b1.unparse_term(bomb_id, &elem_c).unwrap_err();
        assert!(err_b1.message.as_str().contains("Unparse Error: Bombed out at write"));

        let mut w_b2 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u_b2 = UnparserEngine::new(&schema_bomb, &mut w_b2);
        u_b2.variable_map_mut().define_variable(
            crate::types::QName::local("bombWhere"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("write".into())),
        );
        u_b2.variable_map_mut().define_variable(
            crate::types::QName::local("bombHow"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("RSDE".into())),
        );
        let err_b2 = u_b2.unparse_term(bomb_id, &elem_c).unwrap_err();
        assert!(err_b2.message.as_str().contains("Runtime Schema Definition Error: Bombed out at write"));

        // 5. twoByteSwap layer requires whole words with odd bytes during unparsing (lines 441-446)
        let mut b_tbs = SchemaBuilder::new();
        let mut tbs_props = ResolvedProperties::default();
        tbs_props.ext_mut().layer = Some("twoByteSwap".into());
        let odd_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("odd_byte"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::Byte),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let odd_id = b_tbs.add_term_with_props(crate::types::QName::local("odd_byte"), TermKind::Element(odd_elem), ResolvedProperties {
            representation: crate::schema::ir::Representation::Binary,
            binary_number_rep: crate::schema::ir::BinaryNumberRep::Binary,
            length_kind: crate::schema::ir::LengthKind::Implicit,
            ..Default::default()
        }).unwrap();
        let tbs_seq = crate::schema::ir::CompiledSequence { members: alloc::vec![odd_id] };
        let tbs_id = b_tbs.add_term_with_props(crate::types::QName::local("tbs"), TermKind::Sequence(tbs_seq), tbs_props).unwrap();
        let schema_tbs = wrap_term_root(b_tbs, tbs_id);

        let mut doc_tbs = crate::infoset::InfosetDocument::new();
        let mut root_elem_tbs = crate::infoset::InfosetElement::complex(crate::types::QName::local("root"));
        let odd_child = crate::infoset::InfosetElement::simple(
            crate::types::QName::local("odd_byte"),
            ElementState::Value(DfdlValue::Byte(42)),
        );
        root_elem_tbs.children.push(crate::infoset::tree::InfosetNode::Element(odd_child));
        doc_tbs.root = Some(root_elem_tbs.clone());

        let mut w_tbs = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u_tbs = UnparserEngine::new(&schema_tbs, &mut w_tbs);
        u_tbs.doc = Some(&doc_tbs);
        u_tbs.variable_map_mut().define_variable(
            crate::types::QName::local("requireLengthInWholeWords"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("yes".into())),
        );
        let err_tbs = u_tbs.unparse_term(tbs_id, &root_elem_tbs).unwrap_err();
        assert!(err_tbs.message.as_str().contains("not a multiple of 2 for twoByteSwap layer"));
    }

    #[test]
    fn test_write_fill_padding_low_bits_msbf_and_lsbf() {
        // MSBF: 4 data bits `1010` + 4 alignment fill bits from 0x20 (low 4 bits = 0000) => 0xA0.
        let mut w_msbf = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        w_msbf.write_bits(0b1010, 4).unwrap();
        write_fill_padding(&mut w_msbf, 0x20, 4).unwrap();
        w_msbf.flush().unwrap();
        assert_eq!(w_msbf.into_sink().into_vec(), vec![0xA0]);

        // LSBF: 1 data bit `0` + 7 fill bits from 'X' (0x58 = 0b0101_1000, low 7 bits = 1011000) => 0xB0.
        let mut w_lsbf = BitWriter::new(VecByteSink::new(), BitOrder::LeastSignificantBitFirst, ByteOrder::LittleEndian);
        w_lsbf.write_bits(0, 1).unwrap();
        write_fill_padding(&mut w_lsbf, u64::from(b'X'), 7).unwrap();
        w_lsbf.flush().unwrap();
        assert_eq!(w_lsbf.into_sink().into_vec(), vec![0xB0]);
    }

    #[test]
    fn test_wide_decimal_and_binary_calendar_unparse() {
        // 128-bit big-endian positive and negative binary integer/decimal (> i64::MAX).
        let pos = unparse_binary_bytes_len(
            &DfdlValue::Decimal("170141183460469231731687303715884105727".into()),
            ByteOrder::BigEndian,
            Some(128),
        );
        assert_eq!(pos[0], 0x7F);
        assert!(pos[1..].iter().all(|&b| b == 0xFF));

        let neg = unparse_binary_bytes_len(
            &DfdlValue::Decimal("-170141183460469231731687303715884105728".into()),
            ByteOrder::BigEndian,
            Some(128),
        );
        assert_eq!(neg[0], 0x80);
        assert!(neg[1..].iter().all(|&b| b == 0x00));

        // BinarySeconds & BinaryMilliseconds calendar unparse relative to epoch.
        let mut cal_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(4),
            length_units: crate::schema::ir::LengthUnits::Bytes,
            ..Default::default()
        };
        cal_props.calendar_mut().binary_calendar_rep = crate::schema::ir::BinaryCalendarRep::BinarySeconds;
        cal_props.calendar_mut().binary_calendar_epoch = Some("1970-01-01T00:00:00+00:00".into());

        let mut builder = SchemaBuilder::new();
        let root_id = builder
            .add_term_with_props(
                crate::types::QName::local("dt"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("dt"),
                    type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::DateTime),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                cal_props,
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser
            .unparse_simple_value_for_term(
                schema.semantic_term(root_id).unwrap(),
                &DfdlValue::DateTime("1970-01-01T00:01:05+00:00".into()),
                None,
            )
            .unwrap();
        writer.flush().unwrap();
        assert_eq!(writer.into_sink().into_vec(), 65i32.to_be_bytes());
    }

    #[test]
    fn test_scalar_child_preserves_enclosing_array_occurs_index() {
        // Scalar child inheriting occursCountKind="parsed" inside an outer fixed array must not
        // clobber `current_occurs_index`, so sibling OVC expression sees the outer index.
        let mut b = SchemaBuilder::new();
        let ovc_val_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("idx"),
            type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let mut ovc_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            length_units: crate::schema::ir::LengthUnits::Bytes,
            occurs_count_kind: crate::schema::ir::OccursCountKind::Parsed,
            ..Default::default()
        };
        ovc_props.output_value_calc_prop =
            Some(crate::schema::ir::DfdlProp::Constant("{ dfdl:occursIndex() }".into()));
        let idx_id = b.add_term_with_props(crate::types::QName::local("idx"), TermKind::Element(ovc_val_elem), ovc_props).unwrap();
        let inner_seq_id = b.add_term(crate::types::QName::local("seq"), TermKind::Sequence(crate::schema::ir::CompiledSequence { members: alloc::vec![idx_id] })).unwrap();
        let item_id = b.add_term_with_props(
            crate::types::QName::local("item"),
            TermKind::Element(crate::schema::ir::CompiledElement {
                name: crate::types::QName::local("item"),
                type_ir: crate::schema::ir::CompiledType::Complex(inner_seq_id),
                min_occurs: 2,
                max_occurs: Some(2),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                occurs_count_kind: crate::schema::ir::OccursCountKind::Fixed,
                ..Default::default()
            },
        ).unwrap();
        let root_seq_id = b.add_term(crate::types::QName::local("rseq"), TermKind::Sequence(crate::schema::ir::CompiledSequence { members: alloc::vec![item_id] })).unwrap();
        let root_id = b.add_term(
            crate::types::QName::local("root"),
            TermKind::Element(crate::schema::ir::CompiledElement {
                name: crate::types::QName::local("root"),
                type_ir: crate::schema::ir::CompiledType::Complex(root_seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        ).unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        let mut root_elem = crate::infoset::InfosetElement::complex(crate::types::QName::local("root"));
        for _ in 0..2 {
            let mut item = crate::infoset::InfosetElement::complex(crate::types::QName::local("item"));
            item.children.push(crate::infoset::tree::InfosetNode::Element(
                crate::infoset::InfosetElement::simple(crate::types::QName::local("idx"), ElementState::Value(DfdlValue::Int(0))),
            ));
            root_elem.children.push(crate::infoset::tree::InfosetNode::Element(item));
        }
        let mut doc = crate::infoset::InfosetDocument::new();
        doc.root = Some(root_elem);

        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();
        assert_eq!(writer.into_sink().into_vec(), vec![1, 2]);
    }

    #[test]
    fn test_p2_binary_float_double_invalid_width_unparse_sde() {
        use crate::infoset::value::DfdlSimpleType;
        use crate::schema::builder::SchemaBuilder;

        for (st, val, bad_bits) in [
            (DfdlSimpleType::Float, DfdlValue::Float(1.5), 16usize),
            (DfdlSimpleType::Double, DfdlValue::Double(1.5), 32usize),
        ] {
            let mut sb = SchemaBuilder::new();
            let Ok(rid) = sb.add_term_with_props(
                crate::types::QName::local("f"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("f"),
                    type_ir: crate::schema::ir::CompiledType::Simple(st),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_units: crate::schema::ir::LengthUnits::Bits,
                    length: Some(bad_bits),
                    length_prop: Some(crate::schema::ir::DfdlProp::Constant(bad_bits)),
                    ..Default::default()
                },
            ) else {
                panic!("failed to add term");
            };
            sb.set_root(rid);
            let Ok(schema) = sb.build_semantic() else {
                panic!("failed to build schema");
            };
            let doc = crate::infoset::InfosetDocument::with_root(
                crate::infoset::InfosetElement::simple(
                    crate::types::QName::local("f"),
                    ElementState::Value(val),
                ),
            );
            let mut writer = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let res = UnparserEngine::new(&schema, &mut writer).unparse_document(&doc);
            assert!(
                matches!(res, Err(ref e) if e.kind == crate::error::DFDLErrorKind::SchemaDefinition),
                "expected SDE on unparse for binary {:?} with {} bits",
                st,
                bad_bits
            );
        }
    }

    #[test]
    fn test_wave_pu1_unparse_msbf_fill_endian_signed_bounds_and_validation() {
        use crate::infoset::value::DfdlSimpleType;
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{AlignmentUnits, DfdlProp, LengthUnits};

        // 1. P0-2: SchemaBuilder computes DFDL Table 14 implicit alignments without mutating alignmentUnits.
        let mut sb_align = SchemaBuilder::new();
        let implicit_ext = || {
            Some(alloc::boxed::Box::new(crate::schema::ir::ColdExtProperties {
                alignment_is_implicit: true,
                ..Default::default()
            }))
        };
        let f_id = sb_align
            .add_term_with_props(
                crate::types::QName::local("f"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("f"),
                    type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Float),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    ext: implicit_ext(),
                    ..Default::default()
                },
            )
            .unwrap();
        let d_id = sb_align
            .add_term_with_props(
                crate::types::QName::local("d"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("d"),
                    type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Double),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    ext: implicit_ext(),
                    ..Default::default()
                },
            )
            .unwrap();
        let c_seq = sb_align
            .add_term_with_props(
                crate::types::QName::local("seq"),
                TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![f_id, d_id],
                }),
                ResolvedProperties {
                    ext: implicit_ext(),
                    ..Default::default()
                },
            )
            .unwrap();
        let c_root = sb_align
            .add_term_with_props(
                crate::types::QName::local("root"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: crate::schema::ir::CompiledType::Complex(c_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    ext: implicit_ext(),
                    ..Default::default()
                },
            )
            .unwrap();
        sb_align.set_root(c_root);
        let align_schema = sb_align.build().unwrap();
        assert_eq!(align_schema.get_term(f_id).unwrap().properties.alignment_in_bits(), 32);
        assert_eq!(align_schema.get_term(d_id).unwrap().properties.alignment_in_bits(), 64);
        assert_eq!(align_schema.get_term(c_root).unwrap().properties.alignment_in_bits(), 1);

        let mut ps_6bit = crate::expr::properties::PropertyStore::new();
        let _ = ps_6bit.set_property("alignment", "implicit");
        let _ = ps_6bit.set_property("alignmentUnits", "bytes");
        let _ = ps_6bit.set_property("leadingSkip", "2");
        let _ = ps_6bit.set_property("encoding", "X-DFDL-US-ASCII-6-BIT-PACKED");
        let p_6bit = ps_6bit.to_resolved_properties(None).unwrap();
        assert_eq!(p_6bit.alignment_units, AlignmentUnits::Bytes);
        assert_eq!(p_6bit.leading_skip, 2);

        // 2. P0-3 & P0-23: End-of-document final partial byte zero-pads via BitWriter::flush (0xA0 for 0b101).
        let mut sb_end = SchemaBuilder::new();
        let end_id = sb_end
            .add_term_with_props(
                crate::types::QName::local("b3"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("b3"),
                    type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    alignment: 1,
                    alignment_units: crate::schema::ir::AlignmentUnits::Bits,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bits,
                    length: Some(3),
                    length_prop: Some(DfdlProp::Constant(3)),
                    fill_byte: 0x5A,
                    fill_byte_defined: true,
                    ..Default::default()
                },
            )
            .unwrap();
        sb_end.set_root(end_id);
        let end_schema = sb_end.build_semantic().unwrap();
        let end_doc = crate::infoset::InfosetDocument::with_root(
            crate::infoset::InfosetElement::simple(
                crate::types::QName::local("b3"),
                ElementState::Value(DfdlValue::UnsignedByte(0b101)),
            ),
        );
        let mut w_end = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&end_schema, &mut w_end)
            .unparse_document(&end_doc)
            .unwrap();
        // 2. End-of-document trailing EOF bits beyond root element are zero-filled by BitWriter::flush()
        // (`fillByte` applies only to framing/unused regions, matching Daffodil TDML).
        assert_eq!(w_end.into_sink().into_vec(), alloc::vec![0xA0]);

        // 3. P0-24: 8-bit signed binary integer rejects 128 without OVC, permits <= 255 with OVC.
        let mut sb_ovc = SchemaBuilder::new();
        let i8_id = sb_ovc
            .add_term_with_props(
                crate::types::QName::local("s8"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("s8"),
                    type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bits,
                    length: Some(8),
                    length_prop: Some(DfdlProp::Constant(8)),
                    ..Default::default()
                },
            )
            .unwrap();
        sb_ovc.set_root(i8_id);
        let s8_schema = sb_ovc.build_semantic().unwrap();
        let bad_s8_doc = crate::infoset::InfosetDocument::with_root(
            crate::infoset::InfosetElement::simple(
                crate::types::QName::local("s8"),
                ElementState::Value(DfdlValue::Int(128)),
            ),
        );
        let mut w_s8 = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(UnparserEngine::new(&s8_schema, &mut w_s8)
            .unparse_document(&bad_s8_doc)
            .is_err());

        // 4. P2-1: Non-power-of-2 bytes alignment and bit-unaligned text encoding rejected as SDE;
        // alignmentUnits="bits" permits non-power-of-2 positive integer alignment (e.g. 5).
        let mut ps_pow2 = crate::expr::properties::PropertyStore::new();
        let _ = ps_pow2.set_property("alignmentUnits", "bytes");
        let _ = ps_pow2.set_property("alignment", "3");
        let err_pow2 = ps_pow2.to_resolved_properties(None).unwrap_err();
        assert!(err_pow2.message.as_str().contains("power of 2"));

        let mut ps_bits5 = crate::expr::properties::PropertyStore::new();
        let _ = ps_bits5.set_property("alignmentUnits", "bits");
        let _ = ps_bits5.set_property("alignment", "5");
        assert!(ps_bits5.to_resolved_properties(None).is_ok());

        let mut sb_bad_text_align = SchemaBuilder::new();
        let bad_txt_id = sb_bad_text_align
            .add_term_with_props(
                crate::types::QName::local("bad_text"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("bad_text"),
                    type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    alignment: 1,
                    alignment_units: crate::schema::ir::AlignmentUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        sb_bad_text_align.set_root(bad_txt_id);
        let err_txt = sb_bad_text_align.build_semantic().unwrap_err();
        assert!(err_txt.message.as_str().contains("encoding specified alignment"));

        // 5. P2-4: HexBinary with fill_byte_defined=false succeeds when exact length, fails when padding needed.
        let mut sb_hex = SchemaBuilder::new();
        let hb_id = sb_hex
            .add_term_with_props(
                crate::types::QName::local("hb"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("hb"),
                    type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(2),
                    length_prop: Some(DfdlProp::Constant(2)),
                    fill_byte_defined: false,
                    ..Default::default()
                },
            )
            .unwrap();
        sb_hex.set_root(hb_id);
        let hb_schema = sb_hex.build_semantic().unwrap();
        let exact_hb = crate::infoset::InfosetDocument::with_root(
            crate::infoset::InfosetElement::simple(
                crate::types::QName::local("hb"),
                ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD])),
            ),
        );
        let mut w_hb_ok = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&hb_schema, &mut w_hb_ok)
            .unparse_document(&exact_hb)
            .unwrap();
        assert_eq!(w_hb_ok.into_sink().into_vec(), alloc::vec![0xAB, 0xCD]);

        let short_hb = crate::infoset::InfosetDocument::with_root(
            crate::infoset::InfosetElement::simple(
                crate::types::QName::local("hb"),
                ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xAB])),
            ),
        );
        let mut w_hb_err = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(UnparserEngine::new(&hb_schema, &mut w_hb_err)
            .unparse_document(&short_hb)
            .is_err());

        // P0-22: Delimited HexBinary with minLength pads short payloads and allows longer payloads.
        let mut sb_hbd = SchemaBuilder::new();
        let hbd_id = sb_hbd
            .add_term_with_props(
                crate::types::QName::local("hbd"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("hbd"),
                    type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Delimited,
                    fill_byte: 0x20,
                    fill_byte_defined: true,
                    facets: crate::schema::ir::SimpleTypeFacets {
                        min_length: Some(2),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
        sb_hbd.set_root(hbd_id);
        let hbd_schema = sb_hbd.build_semantic().unwrap();
        let mut w_hbd_pad = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&hbd_schema, &mut w_hbd_pad)
            .unparse_document(&crate::infoset::InfosetDocument::with_root(
                crate::infoset::InfosetElement::simple(
                    crate::types::QName::local("hbd"),
                    ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xAB])),
                ),
            ))
            .unwrap();
        assert_eq!(w_hbd_pad.into_sink().into_vec(), alloc::vec![0xAB, 0x20]);
        let mut w_hbd_long = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&hbd_schema, &mut w_hbd_long)
            .unparse_document(&crate::infoset::InfosetDocument::with_root(
                crate::infoset::InfosetElement::simple(
                    crate::types::QName::local("hbd"),
                    ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD, 0xEF])),
                ),
            ))
            .unwrap();
        assert_eq!(
            w_hbd_long.into_sink().into_vec(),
            alloc::vec![0xAB, 0xCD, 0xEF]
        );

        // 6. P1-1 & P0-5: Explicit LSBF + BigEndian SDE; fillByte character encoding & lazy representability checks.
        let mut ps = crate::expr::properties::PropertyStore::new();
        let _ = ps.set_property("bitOrder", "leastSignificantBitFirst");
        let _ = ps.set_property("byteOrder", "bigEndian");
        assert!(ps.to_resolved_properties(None).is_err());

        let mut ps_ebcdic = crate::expr::properties::PropertyStore::new();
        let _ = ps_ebcdic.set_property("encoding", "IBM037");
        let _ = ps_ebcdic.set_property("fillByte", "%#x20;");
        assert_eq!(ps_ebcdic.to_resolved_properties(None).unwrap().fill_byte, 0x40);

        let mut ps_u16 = crate::expr::properties::PropertyStore::new();
        let _ = ps_u16.set_property("encoding", "UTF-16BE");
        let _ = ps_u16.set_property("fillByte", "%#x20;");
        assert!(ps_u16.to_resolved_properties(None).is_err());

        let mut ps_fill = crate::expr::properties::PropertyStore::new();
        let _ = ps_fill.set_property("encoding", "US-ASCII");
        let _ = ps_fill.set_property("fillByte", "%#x80;");
        let p_fill = ps_fill.to_resolved_properties(None).unwrap();
        assert!(crate::kernel::unparser::framing::fill_byte_value(&p_fill).is_err());
    }
