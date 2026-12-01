//! Feature-focused TDML conformance regression tests (framing, delimiters, external vars).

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
    fn test_tdml_bits_part_type_msb_and_lsb_rtl() {
        use crate::tdml::{TdmlDocumentPart, TdmlRunner};

        let part_msb = TdmlDocumentPart {
            part_type: "bits".to_string(),
            content: "10100110 111".to_string(),
            bit_order: Some("MSBFirst".to_string()),
            byte_order: None,
            encoding: None,
            replace_dfdl_entities: false,
        };
        let bytes_msb = TdmlRunner::assemble_document_bytes(&[part_msb]);
        assert_eq!(bytes_msb, vec![0xA6, 0xE0]);

        let part_lsb_rtl = TdmlDocumentPart {
            part_type: "bits".to_string(),
            content: "001 10111101".to_string(),
            bit_order: Some("LSBFirst".to_string()),
            byte_order: Some("RTL".to_string()),
            encoding: None,
            replace_dfdl_entities: false,
        };
        let bytes_lsb = TdmlRunner::assemble_document_bytes(&[part_lsb_rtl]);
        assert_eq!(bytes_lsb.len(), 2);
    }

    #[test]
    fn test_complex_element_initiator_and_terminator() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Item" dfdl:initiator="[" dfdl:terminator="]">
                    <xs:complexType>
                        <xs:sequence>
                            <xs:element name="Val" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="3"/>
                        </xs:sequence>
                    </xs:complexType>
                </xs:element>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(schema_xml).unwrap();

        let data = b"[123]";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();
        assert!(doc.root.is_some());
    }

    #[test]
    fn test_utf8_multibyte_character_length() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="CharElem" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="characters"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(schema_xml).unwrap();

        // "年" is 3 bytes in UTF-8: E5 B9 B4
        let data = "年".as_bytes();
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();
        assert!(doc.root.is_some());
        assert!(reader.is_eof());
    }

    #[test]
    fn test_validation_mode_off_ignores_facet_errors() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, ValidationMode};        use dfdl_schema::SchemaCompiler;

        let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"/>
    <xs:element name="Color" dfdl:lengthKind="explicit" dfdl:length="6">
        <xs:simpleType>
            <xs:restriction base="xs:string">
                <xs:enumeration value="YELLOW"/>
                <xs:enumeration value="PURPLE"/>
            </xs:restriction>
        </xs:simpleType>
    </xs:element>
</xs:schema>"#;

        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(schema_xml).unwrap();

        // Input value "ORANGE" is not in enumeration ["YELLOW", "PURPLE"]
        let data = b"ORANGE";

        // When validation mode is Off, it parses successfully
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        parser.set_validation_mode(ValidationMode::Off);
        let doc_off = parser.parse_document();
        assert!(doc_off.is_ok());

        // When validation mode is Limited, it fails with Validation error
        let src2 = SliceByteSource::new(data);
        let mut reader2 = BitReader::new(
            src2,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser2 = ParserEngine::new(&schema, &mut reader2);
        parser2.set_validation_mode(ValidationMode::Limited);
        let doc_limited = parser2.parse_document();
        assert!(doc_limited.is_err());
        assert_eq!(
            doc_limited.unwrap_err().kind,
            dfdl_core::error::DFDLErrorKind::Validation
        );
    }

    #[test]
    fn test_bit_level_scalar_and_complex_explicit_length() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        let default_schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"/>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence dfdl:separator=",">
                <xs:element name="Tag" type="xs:int" dfdl:length="2"/>
                <xs:element name="Val" type="xs:int" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // 1. Test hexBinary bit-level parsing in SimpleTypes.tdml
        let p_st = Path::new("tests/daffodil/section05/simple_types/SimpleTypes.tdml");
        if let Ok(tdml) = fs::read_to_string(p_st) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                let targets = [
                    "hexBinary_bits_be_msbf",
                    "hexBinary_bits_le_msbf",
                    "hexBinary_bits_le_lsbf_2",
                    "hexBinary_bits_be_msbf_2",
                    "hexBinary_bits_le_msbf_2",
                ];
                suite
                    .test_cases
                    .retain(|tc| targets.contains(&tc.name.as_str()));
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, default_schema, p_st.parent());
                for msg in &report.failure_messages {
                    eprintln!("[SimpleTypes FAILURE] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "hexBinary bit tests failed: {:?}",
                    report.failure_messages
                );
            }
        }

        // 2. Test obscure bit encodings in Encodings.tdml
        let p_enc = Path::new("tests/daffodil/section05/simple_types/Encodings.tdml");
        if let Ok(tdml) = fs::read_to_string(p_enc) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                let targets = ["f293u003_01", "f293u003_02", "f422u001_01"];
                suite
                    .test_cases
                    .retain(|tc| targets.contains(&tc.name.as_str()));
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, default_schema, p_enc.parent());
                for msg in &report.failure_messages {
                    eprintln!("[Encodings FAILURE] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "Encodings bit tests failed: {:?}",
                    report.failure_messages
                );
            }
        }

        // 3. Test complex element explicit length skip in ISRM_green_to_orange_60000.tdml
        let p_isrm = Path::new("tests/daffodil/codegen/c/ISRM_green_to_orange_60000.tdml");
        if let Ok(tdml) = fs::read_to_string(p_isrm) {
            if let Ok(suite) = TdmlTestSuite::parse_xml(&tdml) {
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, default_schema, p_isrm.parent());
                for msg in &report.failure_messages {
                    eprintln!("[ISRM FAILURE] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "ISRM complex length tests failed: {:?}",
                    report.failure_messages
                );
            }
        }
    }

    #[test]
    fn test_prefix_virtual_decimal_binary_calendar_and_alignment() {
        use crate::tdml::{TdmlDocumentPart, TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        let default_schema_path = Path::new("tests/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd");
        let default_schema = fs::read_to_string(default_schema_path).unwrap_or_default();

        // 1. Verify PrefixedTests.tdml targeting pl_bin_bool_bin_bits, pl_bin_date_*, pl_bin_dec_*, plSlash1_data
        let p_pref = Path::new("tests/daffodil/section12/lengthKind/PrefixedTests.tdml");
        if let Ok(tdml) = fs::read_to_string(p_pref) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                suite.test_cases.retain(|tc| {
                    tc.name == "pl_bin_bool_bin_bits"
                        || tc.name == "pl_bin_date_bin_bytes_packed"
                        || tc.name == "pl_bin_date_bin_bytes_bcd"
                        || tc.name == "pl_bin_dec_bin_bytes"
                        || tc.name == "pl_bin_dec_bin_bytes_packed"
                        || tc.name == "plSlash1_data"
                        || tc.name == "pl_bin_int_bin_bytes_includes"
                        || tc.name == "pl_bin_int_bin_bits_includes"
                        || tc.name == "pl_text_int_txt_bytes_includes"
                        || tc.name == "pl_text_int_txt_bits_includes"
                });
                assert!(
                    !suite.test_cases.is_empty(),
                    "Targeted PrefixedTests test cases missing"
                );
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_pref.parent());
                for msg in &report.failure_messages {
                    eprintln!("[PREFIXED REGRESSION FAILURE] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "Targeted PrefixedTests failed: {:?}",
                    report.failure_messages
                );
            }
        }

        // 2. Verify ContentFramingProps.tdml for encoding_property_expression & xml_illegal_chars_01
        let p_cfp = Path::new(
            "tests/daffodil/section11/content_framing_properties/ContentFramingProps.tdml",
        );
        if let Ok(tdml) = fs::read_to_string(p_cfp) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                suite.test_cases.retain(|tc| {
                    tc.name == "encoding_property_expression" || tc.name == "xml_illegal_chars_01"
                });
                assert!(
                    !suite.test_cases.is_empty(),
                    "Targeted ContentFramingProps test cases missing"
                );
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_cfp.parent());
                for msg in &report.failure_messages {
                    eprintln!("[CFP REGRESSION FAILURE] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "Targeted ContentFramingProps failed: {:?}",
                    report.failure_messages
                );
            }
        }

        // 3. Verify replaceDFDLEntities unit logic directly
        let part_entities = TdmlDocumentPart {
            part_type: "text".to_string(),
            content: "Line1%CR;%LF;Line2%LF;At%#x0040;Symbol%SP;End".to_string(),
            bit_order: None,
            byte_order: None,
            encoding: None,
            replace_dfdl_entities: true,
        };
        let assembled = TdmlRunner::assemble_document_bytes(&[part_entities]);
        let expected = b"Line1\r\nLine2\nAt@Symbol End";
        assert_eq!(assembled, expected);
    }

    #[test]
    fn test_separator_suppression_and_leftover_data() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        let default_schema_path = Path::new("tests/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd");
        let default_schema = fs::read_to_string(default_schema_path).unwrap_or_default();

        // 1. SepTests.tdml: test_sep_trailing_1, test_sep_anyEmpty_1, test_sep_anyEmpty_2
        let p_sep = Path::new("tests/daffodil/usertests/SepTests.tdml");
        if let Ok(tdml) = fs::read_to_string(p_sep) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                suite.test_cases.retain(|tc| {
                    tc.name == "test_sep_trailing_1"
                        || tc.name == "test_sep_anyEmpty_1"
                        || tc.name == "test_sep_anyEmpty_2"
                });
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_sep.parent());
                for msg in &report.failure_messages {
                    eprintln!("[SepTests DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "SepTests failed: {:?}",
                    report.failure_messages
                );
                assert_eq!(report.passed, 3, "Expected 3 SepTests to pass");
            }
        }

        // 2. SequenceGroupDelimiters.tdml: separatorSuppressionPolicy_never_optionalStringArray_2, separatorSuppressionPolicy_never_optionalIntArray_2
        let p_sqd =
            Path::new("tests/daffodil/section14/sequence_groups/SequenceGroupDelimiters.tdml");
        if let Ok(tdml) = fs::read_to_string(p_sqd) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                suite.test_cases.retain(|tc| {
                    tc.name == "separatorSuppressionPolicy_never_optionalStringArray_2"
                        || tc.name == "separatorSuppressionPolicy_never_optionalIntArray_2"
                });
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_sqd.parent());
                for msg in &report.failure_messages {
                    eprintln!("[SequenceGroupDelimiters DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "SequenceGroupDelimiters failed: {:?}",
                    report.failure_messages
                );
                assert_eq!(
                    report.passed, 2,
                    "Expected 2 SequenceGroupDelimiters tests to pass"
                );
            }
        }

        // 3. ArrayOptionalElem.tdml: dfdl2263
        let p_aoe =
            Path::new("tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml");
        if let Ok(tdml) = fs::read_to_string(p_aoe) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                suite.test_cases.retain(|tc| tc.name == "dfdl2263");
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_aoe.parent());
                for msg in &report.failure_messages {
                    eprintln!("[ArrayOptionalElem DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "ArrayOptionalElem failed: {:?}",
                    report.failure_messages
                );
                assert_eq!(
                    report.passed, 1,
                    "Expected 1 ArrayOptionalElem test to pass"
                );
            }
        }

        // 4. SimpleTypes.tdml: hexBinary_Delimited_01, hexBinary_Delimited_01a
        let p_st = Path::new("tests/daffodil/section05/simple_types/SimpleTypes.tdml");
        if let Ok(tdml) = fs::read_to_string(p_st) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                suite.test_cases.retain(|tc| {
                    tc.name == "hexBinary_Delimited_01" || tc.name == "hexBinary_Delimited_01a"
                });
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_st.parent());
                for msg in &report.failure_messages {
                    eprintln!("[SimpleTypes DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "SimpleTypes failed: {:?}",
                    report.failure_messages
                );
                assert_eq!(report.passed, 2, "Expected 2 SimpleTypes tests to pass");
            }
        }
    }

    #[test]
    fn test_framing_skip_text_base_and_arithmetic() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        let default_schema_path = Path::new("tests/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd");
        let default_schema = fs::read_to_string(default_schema_path).unwrap_or_default();

        // 1. BinaryInput_01.tdml: LeadingSkipBytes, LeadingSkipBits
        let p_bin = Path::new("tests/daffodil/section12/aligned_data/BinaryInput_01.tdml");
        if let Ok(tdml) = fs::read_to_string(p_bin) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                suite
                    .test_cases
                    .retain(|tc| tc.name == "LeadingSkipBytes" || tc.name == "LeadingSkipBits");
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_bin.parent());
                for msg in &report.failure_messages {
                    eprintln!("[BinaryInput_01 DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "BinaryInput_01 failed: {:?}",
                    report.failure_messages
                );
                assert_eq!(report.passed, 2, "Expected 2 BinaryInput_01 tests to pass");
            }
        }

        // 2. Aligned_Data.tdml: leadingSkip1, alignment01
        let p_align = Path::new("tests/daffodil/section12/aligned_data/Aligned_Data.tdml");
        if let Ok(tdml) = fs::read_to_string(p_align) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                suite
                    .test_cases
                    .retain(|tc| tc.name == "leadingSkip1" || tc.name == "alignment01");
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_align.parent());
                for msg in &report.failure_messages {
                    eprintln!("[Aligned_Data DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "Aligned_Data failed: {:?}",
                    report.failure_messages
                );
                assert_eq!(report.passed, 2, "Expected 2 Aligned_Data tests to pass");
            }
        }

        // 3. expressions.tdml: div01, div04, div05, idiv05, div22
        let p_expr = Path::new("tests/daffodil/section23/dfdl_expressions/expressions.tdml");
        if let Ok(tdml) = fs::read_to_string(p_expr) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                suite.test_cases.retain(|tc| {
                    tc.name == "div01"
                        || tc.name == "div04"
                        || tc.name == "div05"
                        || tc.name == "idiv05"
                        || tc.name == "div22"
                });
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_expr.parent());
                for msg in &report.failure_messages {
                    eprintln!("[expressions DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "expressions failed: {:?}",
                    report.failure_messages
                );
                assert_eq!(report.passed, 5, "Expected 5 expressions tests to pass");
            }
        }

        // 4. TextStandardBase.tdml: base16_byte_max, base2_int_max
        let p_base = Path::new("tests/daffodil/section13/text_number_props/TextStandardBase.tdml");
        if let Ok(tdml) = fs::read_to_string(p_base) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                suite
                    .test_cases
                    .retain(|tc| tc.name == "base16_byte_max" || tc.name == "base2_int_max");
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_base.parent());
                for msg in &report.failure_messages {
                    eprintln!("[TextStandardBase DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "TextStandardBase failed: {:?}",
                    report.failure_messages
                );
                assert_eq!(
                    report.passed, 2,
                    "Expected 2 TextStandardBase tests to pass"
                );
            }
        }
    }

    #[test]
    fn test_other_parse_errors_conformance_fixes() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        let default_schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"/>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Val" type="xs:string" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // 1. Literal character nils and delimiter policies
        let p_nil = Path::new("tests/daffodil/section13/nillable/literal-character-nils.tdml");
        if let Ok(tdml) = fs::read_to_string(p_nil) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                suite.test_cases.retain(|tc| {
                    tc.name == "text_01" || tc.name == "text_02" || tc.name == "binary_01"
                });
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, default_schema, p_nil.parent());
                for msg in &report.failure_messages {
                    eprintln!("[literal-character-nils DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "literal-character-nils failed: {:?}",
                    report.failure_messages
                );
                assert_eq!(
                    report.passed, 3,
                    "Expected 3 literal-character-nils tests to pass"
                );
            }
        }

        // 2. Nillable %ES; and complex nillable
        let p_nillable = Path::new("tests/daffodil/section13/nillable/nillable.tdml");
        if let Ok(tdml) = fs::read_to_string(p_nillable) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                suite.test_cases.retain(|tc| {
                    tc.name == "litNil4"
                        || tc.name == "complexNillable_01"
                        || tc.name == "complexNillable_02"
                });
                let report = TdmlRunner::run_suite_with_base_dir(
                    &suite,
                    default_schema,
                    p_nillable.parent(),
                );
                for msg in &report.failure_messages {
                    eprintln!("[nillable DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "nillable failed: {:?}",
                    report.failure_messages
                );
                assert_eq!(report.passed, 3, "Expected 3 nillable tests to pass");
            }
        }

        // 3. Implicit alignment on scalar and string elements
        let p_align = Path::new("tests/daffodil/section12/aligned_data/Aligned_Data.tdml");
        if let Ok(tdml) = fs::read_to_string(p_align) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                suite.test_cases.retain(|tc| {
                    tc.name == "implicitAlignmentString1"
                        || tc.name == "implicitAlignmentUnsignedInt"
                        || tc.name == "implicitAlignmentInt"
                });
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, default_schema, p_align.parent());
                for msg in &report.failure_messages {
                    eprintln!("[Aligned_Data DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "Aligned_Data failed: {:?}",
                    report.failure_messages
                );
                assert_eq!(report.passed, 3, "Expected 3 Aligned_Data tests to pass");
            }
        }

        // 4. Boolean parsing from boolean.tdml
        let p_bool = Path::new("crates/dfdl-tests/tests/daffodil/section13/boolean/boolean.tdml");
        if let Ok(tdml) = fs::read_to_string(p_bool) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                suite.test_cases.retain(|tc| tc.name == "booleanDefault");
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, default_schema, p_bool.parent());
                for msg in &report.failure_messages {
                    eprintln!("[boolean DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "boolean failed: {:?}",
                    report.failure_messages
                );
            }
        }

        // 5. Exponent representations with character entities from TextNumberProps.tdml
        let p_tnp = Path::new(
            "crates/dfdl-tests/tests/daffodil/section13/text_number_props/TextNumberProps.tdml",
        );
        if let Ok(tdml) = fs::read_to_string(p_tnp) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                suite
                    .test_cases
                    .retain(|tc| tc.name == "expCharEntities" || tc.name == "expCharEntities2");
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, default_schema, p_tnp.parent());
                for msg in &report.failure_messages {
                    eprintln!("[TextNumberProps DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "TextNumberProps failed: {:?}",
                    report.failure_messages
                );
            }
        }
    }

    #[test]
    fn test_expected_error_facets_nan_incomparability() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        let path = Path::new("tests/daffodil/section05/facets/Facets.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section05/facets/Facets.tdml")
        };
        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };
        let suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(_) => return,
        };
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());

        // Verify that float/double NaN range facet tests succeed in raising validation errors
        let nan_failures: Vec<_> = report
            .failure_messages
            .iter()
            .filter(|m| m.contains("NaNFail"))
            .collect();
        assert!(
            nan_failures.is_empty(),
            "NaN facet tests failed: {:?}",
            nan_failures
        );

        // Verify that duplicate enumeration test succeeds in raising Schema Definition Error
        let enum_failures: Vec<_> = report
            .failure_messages
            .iter()
            .filter(|m| m.contains("facetEnum08"))
            .collect();
        assert!(
            enum_failures.is_empty(),
            "facetEnum08 duplicate enum test failed: {:?}",
            enum_failures
        );
    }

    #[test]
    fn test_delimiter_speculative_array_separator_rollback() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        let path = Path::new("tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml")
        };
        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };
        let mut suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(_) => return,
        };
        suite.test_cases.retain(|tc| {
            matches!(
                tc.name.as_str(),
                "Lesson6_variable_array_01" | "Lesson6_variable_array_02"
            )
        });
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(
            report.failed, 0,
            "Lesson6_variable_array tests failed: {:?}",
            report.failure_messages
        );
    }

    #[test]
    fn test_choice_in_scope_terminator_scoping() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        let path = Path::new("tests/daffodil/section15/choice_groups/choice.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section15/choice_groups/choice.tdml")
        };
        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };
        let mut suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(_) => return,
        };
        suite.test_cases.retain(|tc| {
            matches!(
                tc.name.as_str(),
                "choiceWithInitsAndTermsStr"
                    | "choiceWithInitsAndTermsSeqStr"
                    | "nestedChoiceWithInitsAndTermsNestedInt"
            )
        });
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(
            report.failed, 0,
            "choiceWithInitsAndTerms tests failed: {:?}",
            report.failure_messages
        );
    }

    #[test]
    fn test_framing_non_scoping_skip_properties() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        let path = Path::new("tests/daffodil/section12/aligned_data/Aligned_Data.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section12/aligned_data/Aligned_Data.tdml")
        };
        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };
        let mut suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(_) => return,
        };
        suite.test_cases.retain(|tc| {
            matches!(
                tc.name.as_str(),
                "leftAndRightFramingNested01"
                    | "leftAndRightFramingNested02"
                    | "leftAndRightFramingNested05"
            )
        });
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(
            report.failed, 0,
            "leftAndRightFramingNested tests failed: {:?}",
            report.failure_messages
        );
    }

    #[test]
    fn test_brace_unescaping_in_delimiters() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        let path =
            Path::new("tests/daffodil/section14/sequence_groups/SequenceGroupDelimiters.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section14/sequence_groups/SequenceGroupDelimiters.tdml")
        };
        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };
        let mut suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(_) => return,
        };
        suite
            .test_cases
            .retain(|tc| matches!(tc.name.as_str(), "ParseSequence4" | "ParseSequence5"));
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(
            report.failed, 0,
            "ParseSequence delimiter brace escape tests failed: {:?}",
            report.failure_messages
        );
    }

    #[test]
    fn test_pattern_discriminators_and_choice_point_of_uncertainty() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        let path = Path::new("tests/daffodil/section07/discriminators/discriminator.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new(
                "crates/dfdl-tests/tests/daffodil/section07/discriminators/discriminator.tdml",
            )
        };
        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };
        let mut suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(_) => return,
        };
        suite.test_cases.retain(|tc| {
            matches!(
                tc.name.as_str(),
                "discrimOnSimpleType"
                    | "discrimOnGroupRef"
                    | "discrimOnGroupRef2"
                    | "discrimOnElementRef"
                    | "discrimPatternPass"
                    | "choiceBranchDiscrimFail"
                    | "choiceBranchDiscrim"
            )
        });
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(
            report.failed, 0,
            "Discriminator TDML tests failed: {:?}",
            report.failure_messages
        );
    }

    /// Conformance verification test for Apache Daffodil `external_variables.tdml` (§7.7).
    ///
    /// Validates proper handling of external variable bindings, file-based configuration
    /// overrides via `daffodil_config.xml`, runtime mutation via `dfdl:setVariable` without
    /// false "cannot set variable twice" errors, and scoped inheritance under
    /// `dfdl:newVariableInstance`.
    #[test]
    fn test_daffodil_external_variables_suite() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Resolve path to official external_variables.tdml suite
        let path = Path::new("tests/daffodil/section07/external_variables/external_variables.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section07/external_variables/external_variables.tdml")
        };

        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };

        let suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(e) => panic!("Failed to parse TDML suite: {:?}", e),
        };

        // Execute all test cases in external_variables.tdml suite with directory context
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(
            report.failed, 0,
            "External variables TDML suite had failures: {:?}",
            report.failure_messages
        );
    }

    /// Conformance verification test for Apache Daffodil `envelopePayload.tdml` (§11.2, §12).
    ///
    /// Validates mixed MSBF/BE envelope with repeating LSBF/LE payload elements where
    /// alignment/leadingSkip frames the component to a byte boundary prior to bitOrder transition.
    #[test]
    fn test_daffodil_envelope_payload_suite() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Resolve path to official envelopePayload.tdml suite
        let path = Path::new("tests/daffodil/unparser/envelopePayload.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/unparser/envelopePayload.tdml")
        };

        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };

        let suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(e) => panic!("Failed to parse TDML suite: {:?}", e),
        };

        // Execute all test cases in envelopePayload.tdml suite with directory context
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(
            report.failed, 0,
            "Envelope payload TDML suite had failures: {:?}",
            report.failure_messages
        );
    }

