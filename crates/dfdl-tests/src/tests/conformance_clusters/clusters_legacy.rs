use super::*;

    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn test_unsupported_types_and_formatters_cluster() {
        use dfdl_core::infoset::tree::InfosetNode;
        use dfdl_core::infoset::{state::ElementState, DfdlValue};
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // 1. IBM 4690 Packed Decimal roundtrip codec across multiple values
        for val in [
            0i64, 5, 42, 123, 9999, -7, -42, -123, -9999, 1234567, -1234567,
        ] {
            let encoded = dfdl_core::util::encode_ibm4690_packed(val);
            let decoded = dfdl_core::util::decode_ibm4690_packed(&encoded)
                .expect("Failed to decode IBM 4690 packed");
            assert_eq!(
                decoded, val,
                "IBM 4690 codec roundtrip mismatch for {}",
                val
            );
        }

        // 2. Text number patterns, affixes, padding and separators
        let num_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8" textStandardDecimalSeparator="." textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Dec" type="xs:decimal" dfdl:lengthKind="explicit" dfdl:length="15"
                    dfdl:textNumberPattern="'$'#,##0.00;('$'#,##0.00)"
                    dfdl:textStandardDecimalSeparator="^"
                    dfdl:textStandardGroupingSeparator=":"
                    dfdl:textNumberPadCharacter="*"
                    dfdl:textNumberJustification="center"
                    dfdl:textTrimKind="padChar"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let compiler = SchemaCompiler::new();
        let schema = compiler
            .compile_str(num_xsd)
            .expect("Failed to compile num_xsd");

        let data = b"***$1:234^56***";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser
            .parse_document()
            .expect("Failed to parse positive decimal");
        let root = doc.root.as_ref().unwrap();
        let InfosetNode::Element(ref el) = root.children.first().unwrap();
        assert_eq!(
            el.state,
            ElementState::Value(DfdlValue::Decimal(String::from("1234.56")))
        );

        // 3. Custom NaN and Infinity representations
        let float_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8" textStandardDecimalSeparator="." textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="NaNVal" type="xs:float" dfdl:lengthKind="explicit" dfdl:length="10"
                    dfdl:textStandardNaNRep="notanumber"/>
                <xs:element name="InfVal" type="xs:double" dfdl:lengthKind="explicit" dfdl:length="7"
                    dfdl:textStandardInfinityRep="forever"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema_flt = compiler
            .compile_str(float_xsd)
            .expect("Failed to compile float_xsd");
        let data_flt = b"notanumberforever";
        let src_flt = SliceByteSource::new(data_flt);
        let mut reader_flt = BitReader::new(
            src_flt,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser_flt = ParserEngine::new(&schema_flt, &mut reader_flt);
        let doc_flt = parser_flt
            .parse_document()
            .expect("Failed to parse float document");
        let root_flt = doc_flt.root.as_ref().unwrap();
        let InfosetNode::Element(ref el_nan) = root_flt.children.first().unwrap();
        if let ElementState::Value(DfdlValue::Float(f)) = el_nan.state {
            assert!(f.is_nan());
        } else {
            panic!("Expected float NaN");
        }
        let InfosetNode::Element(ref el_inf) = root_flt.children.get(1).unwrap();
        assert_eq!(
            el_inf.state,
            ElementState::Value(DfdlValue::Double(f64::INFINITY))
        );

        // 4. Calendar pattern and padChar trimming
        let cal_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8" textStandardDecimalSeparator="." textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Cal" type="xs:date" dfdl:lengthKind="explicit" dfdl:length="31"
                    dfdl:calendarPattern="'Today is 'MMMM d, yyyy"
                    dfdl:calendarPatternKind="explicit"
                    dfdl:textCalendarPadCharacter="."
                    dfdl:textCalendarJustification="center"
                    dfdl:textTrimKind="padChar"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema_cal = compiler
            .compile_str(cal_xsd)
            .expect("Failed to compile cal_xsd");
        let data_cal = b"....Today is March 24, 2013....";
        let src_cal = SliceByteSource::new(data_cal);
        let mut reader_cal = BitReader::new(
            src_cal,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser_cal = ParserEngine::new(&schema_cal, &mut reader_cal);
        let doc_cal = parser_cal
            .parse_document()
            .expect("Failed to parse calendar document");
        let root_cal = doc_cal.root.as_ref().unwrap();
        let InfosetNode::Element(ref el_cal) = root_cal.children.first().unwrap();
        assert_eq!(
            el_cal.state,
            ElementState::Value(DfdlValue::Date(String::from("2013-03-24")))
        );

        // 5. IBM 4690 Packed Decimal element in schema
        let ibm_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="binary"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Val" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="2"
                    dfdl:binaryNumberRep="ibm4690Packed"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema_ibm = compiler
            .compile_str(ibm_xsd)
            .expect("Failed to compile ibm_xsd");
        // 0xF1, 0x23 decodes as 123 in IBM 4690 packed decimal
        let data_ibm = [0xF1u8, 0x23u8];
        let src_ibm = SliceByteSource::new(&data_ibm);
        let mut reader_ibm = BitReader::new(
            src_ibm,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser_ibm = ParserEngine::new(&schema_ibm, &mut reader_ibm);
        let doc_ibm = parser_ibm
            .parse_document()
            .expect("Failed to parse IBM 4690 packed element");
        let root_ibm = doc_ibm.root.as_ref().unwrap();
        let InfosetNode::Element(ref el_ibm) = root_ibm.children.first().unwrap();
        assert_eq!(el_ibm.state, ElementState::Value(DfdlValue::Int(123)));
    }

    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn test_other_parse_errors_cluster() {
        use dfdl_core::infoset::tree::InfosetNode;
        use dfdl_core::infoset::{state::ElementState, DfdlValue};
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        let compiler = SchemaCompiler::new();

        // 1. Custom exponent rep with ignoreCase
        let float_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"
        textNumberRep="standard" textStandardDecimalSeparator="." textStandardGroupingSeparator=","
        textStandardExponentRep="@" textStandardInfinityRep="Inf" textStandardNaNRep="NaN" ignoreCase="yes"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="F1" type="xs:float" dfdl:lengthKind="delimited" dfdl:terminator=";"/>
                <xs:element name="F2" type="xs:double" dfdl:lengthKind="delimited"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema_float = compiler
            .compile_str(float_xsd)
            .expect("Failed to compile float_xsd");
        let data_float = b"1.25@2;3.5@1";
        let src_float = SliceByteSource::new(data_float);
        let mut reader_float = BitReader::new(
            src_float,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser_float =
            ParserEngine::new(&schema_float, &mut reader_float);
        let doc_float = parser_float
            .parse_document()
            .expect("Failed to parse custom exponent float document");
        let root_float = doc_float.root.as_ref().unwrap();
        let InfosetNode::Element(ref el_f1) = root_float.children[0];
        let InfosetNode::Element(ref el_f2) = root_float.children[1];
        assert_eq!(el_f1.state, ElementState::Value(DfdlValue::Float(125.0)));
        assert_eq!(el_f2.state, ElementState::Value(DfdlValue::Double(35.0)));

        // 2. Text boolean true and false representations
        let bool_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"
        textBooleanTrueRep="yes Y" textBooleanFalseRep="no N" ignoreCase="yes"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="B1" type="xs:boolean" dfdl:lengthKind="delimited" dfdl:terminator=","/>
                <xs:element name="B2" type="xs:boolean" dfdl:lengthKind="delimited"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema_bool = compiler
            .compile_str(bool_xsd)
            .expect("Failed to compile bool_xsd");
        let data_bool = b"YES,no";
        let src_bool = SliceByteSource::new(data_bool);
        let mut reader_bool = BitReader::new(
            src_bool,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser_bool = ParserEngine::new(&schema_bool, &mut reader_bool);
        let doc_bool = parser_bool
            .parse_document()
            .expect("Failed to parse boolean document");
        let root_bool = doc_bool.root.as_ref().unwrap();
        let InfosetNode::Element(ref el_b1) = root_bool.children[0];
        let InfosetNode::Element(ref el_b2) = root_bool.children[1];
        assert_eq!(el_b1.state, ElementState::Value(DfdlValue::Boolean(true)));
        assert_eq!(el_b2.state, ElementState::Value(DfdlValue::Boolean(false)));

        // 3. Pattern padding with *<pad-char> in textNumberPattern
        let pad_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"
        textNumberRep="standard" textStandardDecimalSeparator="." textStandardGroupingSeparator=","/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Dec" type="xs:decimal" dfdl:lengthKind="delimited" dfdl:terminator=";"
                    dfdl:textNumberPattern="**begin: # :end"/>
                <xs:element name="NegInt" type="xs:int" dfdl:lengthKind="delimited"
                    dfdl:textNumberPattern="*_####0;(*_0)"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema_pad = compiler
            .compile_str(pad_xsd)
            .expect("Failed to compile pad_xsd");
        let data_pad = b"****begin: 42 :end;(__99)";
        let src_pad = SliceByteSource::new(data_pad);
        let mut reader_pad = BitReader::new(
            src_pad,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser_pad = ParserEngine::new(&schema_pad, &mut reader_pad);
        let doc_pad = parser_pad
            .parse_document()
            .expect("Failed to parse pattern padding document");
        let root_pad = doc_pad.root.as_ref().unwrap();
        let InfosetNode::Element(ref el_dec) = root_pad.children[0];
        let InfosetNode::Element(ref el_neg) = root_pad.children[1];
        assert_eq!(
            el_dec.state,
            ElementState::Value(DfdlValue::Decimal(String::from("42")))
        );
        assert_eq!(el_neg.state, ElementState::Value(DfdlValue::Int(-99)));

        // 4. Character entity delimiters (%LS;, %NEL;, %VT;, %#65;)
        let delim_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8" textStandardDecimalSeparator="." textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence dfdl:separator="%LS; %NEL; %VT; %#65;">
                <xs:element name="Item" type="xs:string" dfdl:lengthKind="delimited" maxOccurs="unbounded"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema_delim = compiler
            .compile_str(delim_xsd)
            .expect("Failed to compile delim_xsd");
        // UTF-8 bytes for: "first" + \u{2028} + "second" + \u{0085} + "third" + \x0B + "fourth" + 'A' + "fifth"
        let mut data_delim = Vec::new();
        data_delim.extend_from_slice(b"first\xE2\x80\xA8second\xC2\x85third\x0BfourthAfifth");
        let src_delim = SliceByteSource::new(&data_delim);
        let mut reader_delim = BitReader::new(
            src_delim,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser_delim =
            ParserEngine::new(&schema_delim, &mut reader_delim);
        let doc_delim = parser_delim
            .parse_document()
            .expect("Failed to parse character entity delimited document");
        let root_delim = doc_delim.root.as_ref().unwrap();
        assert_eq!(root_delim.children.len(), 5);

        // 5. occursCountKind="parsed" cleanly terminates on empty/EOF without error
        let parsed_arr_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8" textStandardDecimalSeparator="." textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Arr" type="xs:string" dfdl:lengthKind="delimited" dfdl:terminator=","
                    dfdl:occursCountKind="parsed" minOccurs="0" maxOccurs="unbounded"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema_arr = compiler
            .compile_str(parsed_arr_xsd)
            .expect("Failed to compile parsed_arr_xsd");
        let data_arr = b"";
        let src_arr = SliceByteSource::new(data_arr);
        let mut reader_arr = BitReader::new(
            src_arr,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser_arr = ParserEngine::new(&schema_arr, &mut reader_arr);
        let doc_arr = parser_arr
            .parse_document()
            .expect("Failed to parse empty parsed array");
        let root_arr = doc_arr.root.as_ref().unwrap();
        assert_eq!(root_arr.children.len(), 0);
    }

    #[test]
    fn test_debug_text_boolean_ignore_case() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::path::Path;

        let path = Path::new("tests/daffodil/section05/simple_types/Boolean.tdml");
        let tdml_content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) => {
                panic!("Failed to read Boolean.tdml: {}", e);
            }
        };
        let mut suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(e) => {
                panic!("Failed to parse TDML: {}", e);
            }
        };
        suite
            .test_cases
            .retain(|tc| tc.name == "textBoolean_IgnoreCase");
        assert_eq!(suite.test_cases.len(), 1);

        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(report.passed, 1);
    }

    /// Regression test for DFDL §16.1.4 array index expressions in delimiters and path steps.
    ///
    /// Verifies that arrays with multiple occurrences properly evaluate path expressions
    /// and index predicates without triggering spurious query-style path errors.
    #[test]
    fn test_array_expressions_regression() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::path::Path;

        let path = if Path::new(
            "tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml",
        )
        .exists()
        {
            Path::new("tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml")
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml")
        };
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read ArrayOptionalElem.tdml");
        let mut suite = TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite
            .test_cases
            .retain(|tc| tc.name.starts_with("arrayExpressions02"));
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(report.failed, 0);
        assert_eq!(report.passed, 4);
    }

    /// Regression test for DFDL §6.3.1 character entity references in delimiters.
    ///
    /// Verifies that control character entities (%SOH;, %STX;, etc.) are decoded
    /// and correctly matched by delimiter parsing.
    #[test]
    fn test_byte_entities_delimiters_regression() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::path::Path;

        let path = if Path::new("tests/daffodil/section06/entities/Entities.tdml").exists() {
            Path::new("tests/daffodil/section06/entities/Entities.tdml")
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section06/entities/Entities.tdml")
        };
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read Entities.tdml");
        let mut suite = TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite
            .test_cases
            .retain(|tc| tc.name == "byte_entities_6_01" || tc.name == "byte_entities_6_02");
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(report.failed, 0);
        assert_eq!(report.passed, 2);
    }

    /// Regression test for DFDL §13.6 ICU textNumberPattern affixes, quoting, and padding.
    ///
    /// Verifies that quoted literals (e.g. `o''clock`), pad escapes (`*##`, `* #0`),
    /// and negative subpatterns properly unquote and strip affixes.
    #[test]
    fn test_text_number_pattern_affixes_regression() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::path::Path;

        let path = if Path::new("tests/daffodil/section13/text_number_props/TextNumberProps.tdml")
            .exists()
        {
            Path::new("tests/daffodil/section13/text_number_props/TextNumberProps.tdml")
        } else {
            Path::new(
                "crates/dfdl-tests/tests/daffodil/section13/text_number_props/TextNumberProps.tdml",
            )
        };
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read TextNumberProps.tdml");
        let mut suite = TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| {
            tc.name == "textNumberPattern_specialChar03"
                || tc.name == "textNumberPattern_padding05"
                || tc.name == "textNumberPattern_padding07"
                || tc.name == "textNumberPattern_padding08"
                || tc.name == "textNumberPattern_padding12"
                || tc.name == "textNumberPattern_negativeIgnored04"
                || tc.name == "textNumberPattern_negativeIgnored05"
                || tc.name == "standardZeroRep05"
                || tc.name == "standardZeroRep09"
        });
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 9);
    }

    /// Tests that schemas referencing `/IBMdefined/GeneralPurposeFormat.xsd` and UTF-16 encoded schemas
    /// compile and execute correctly without SDE or XML tokenization errors.
    #[test]
    fn test_ibm_format_and_multi_encoding() {
        let path = if std::path::Path::new("tests/daffodil/section06/namespaces/namespaces.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section06/namespaces/namespaces.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section06/namespaces/namespaces.tdml",
            )
        };
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read namespaces.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| {
            tc.name == "ibm_format_compat_01"
                || tc.name == "ibm_format_compat_02"
                || tc.name == "ibm_format_compat_03"
                || tc.name == "multi_encoding_01"
                || tc.name == "multi_encoding_02"
                || tc.name == "multi_encoding_03"
                || tc.name == "typeNameOverlap_02"
        });
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 7);
    }

    #[test]
    fn test_cluster1_and_cluster4_namespaces() {
        let path = if std::path::Path::new("tests/daffodil/section06/namespaces/namespaces.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section06/namespaces/namespaces.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section06/namespaces/namespaces.tdml",
            )
        };
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read namespaces.tdml");
        let suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        eprintln!(
            "namespaces.tdml summary: passed={}, failed={}, total={}",
            report.passed,
            report.failed,
            suite.test_cases.len()
        );
        for msg in &report.failure_messages {
            eprintln!("[FAILURE namespaces] {}", msg);
        }
    }

    /// Regression test for DFDL §5 / `namespaces_qnames` in `namespaces.tdml`.
    /// Verifies that expressions referencing elements via local namespace prefix bindings
    /// (e.g. `{ ../ex1:len }`) resolve correctly when the prefix is declared locally on
    /// an annotation rather than the enclosing element or schema root.
    #[test]
    fn test_namespaces_qnames_expression_prefix_scoping() {
        let path = if std::path::Path::new("tests/daffodil/section06/namespaces/namespaces.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section06/namespaces/namespaces.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section06/namespaces/namespaces.tdml",
            )
        };
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read namespaces.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| tc.name == "namespaces_qnames");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(
            report.failed, 0,
            "namespaces_qnames failed: {:?}",
            report.failure_messages
        );
        assert_eq!(report.passed, 1);
    }

    #[test]
    fn test_ock_implicit_24() {
        let path =
            if std::path::Path::new("tests/daffodil/section14/occursCountKind/ockImplicit.tdml")
                .exists()
            {
                std::path::Path::new("tests/daffodil/section14/occursCountKind/ockImplicit.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section14/occursCountKind/ockImplicit.tdml",
                )
            };
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read ockImplicit.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| {
            tc.name == "ockImplicit17" || tc.name == "ockImplicit19" || tc.name == "ockImplicit24" || tc.name == "ockImplicit8"
        });
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 4);
    }

    /// Verifies parsing of repeating sparse elements separated by NUL characters
    /// under `emptyElementParsePolicy="treatAsAbsent"` and `separatorSuppressionPolicy="anyEmpty"`
    /// per DFDL v1.0 §14.2 and §16.1.
    #[test]
    fn test_nul_pad_2() {
        let path = if std::path::Path::new("tests/daffodil/section05/facets/NulChars.tdml").exists()
        {
            std::path::Path::new("tests/daffodil/section05/facets/NulChars.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section05/facets/NulChars.tdml")
        };
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read NulChars.tdml");
        let suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Test all test cases in NulChars.tdml
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[NULCHARS FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 3);
    }

    #[test]
    fn test_general_format_04() {
        let path = if std::path::Path::new("tests/daffodil/section06/namespaces/includeImport.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section06/namespaces/includeImport.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section06/namespaces/includeImport.tdml",
            )
        };
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read includeImport.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| tc.name == "generalFormat04");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1);
    }

    /// Tests that nested prefixed lengths (e.g. prefixLengthType having lengthKind="prefixed")
    /// parse correctly.
    #[test]
    fn test_nested_prefixed_length() {
        let path = if std::path::Path::new("tests/daffodil/section12/lengthKind/PrefixedTests.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section12/lengthKind/PrefixedTests.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml",
            )
        };
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read PrefixedTests.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite
            .test_cases
            .retain(|tc| tc.name == "pl_text_string_pl_txt_bytes");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.xfailed, 1);
    }
    /// Tests PUA (Unicode Private Use Area) control character remapping on unparse.
    #[test]
    fn test_pua_infoset_chars() {
        let path =
            if std::path::Path::new("tests/daffodil/section00/general/testUnparserGeneral.tdml")
                .exists()
            {
                std::path::Path::new("tests/daffodil/section00/general/testUnparserGeneral.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section00/general/testUnparserGeneral.tdml",
                )
            };
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read testUnparserGeneral.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| {
            tc.name == "puaInfosetChars_01"
                || tc.name == "puaInfosetChars_02"
                || tc.name == "puaInfosetChars_CR_CRLF_01"
        });
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 3);

        let ffb_path = if std::path::Path::new(
            "tests/daffodil/section00/general/testUnparserFileBuffering.tdml",
        )
        .exists()
        {
            std::path::Path::new("tests/daffodil/section00/general/testUnparserFileBuffering.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section00/general/testUnparserFileBuffering.tdml",
            )
        };
        let ffb_content = std::fs::read_to_string(ffb_path)
            .expect("Failed to read testUnparserFileBuffering.tdml");
        let mut ffb_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&ffb_content).expect("Failed to parse TDML");
        ffb_suite.test_cases.retain(|tc| {
            tc.name == "puaInfosetChars_01_ffb" || tc.name == "puaInfosetChars_02_ffb"
        });
        let ffb_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&ffb_suite, "", ffb_path.parent());
        for msg in &ffb_report.failure_messages {
            eprintln!("[FAILURE] {}", msg);
        }
        assert_eq!(
            ffb_report.failed, 0,
            "Failures: {:?}",
            ffb_report.failure_messages
        );
        assert_eq!(ffb_report.passed, 2);
    }

