//! Core TDML conformance and full Apache Daffodil official TDML suite tests.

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
    fn test_valuelength_delimited_hexbinary_tdml() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};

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

        let tdml_content =
            include_str!("../../tests/daffodil/section23/dfdl_expressions/valueLength.tdml");
        let mut suite = match TdmlTestSuite::parse_xml(tdml_content) {
            Ok(s) => s,
            Err(e) => panic!("Failed to parse valueLength.tdml: {:?}", e),
        };
        suite.test_cases.retain(|tc| {
            tc.name == "valueLengthDelimitedHexBinary2"
                || tc.name == "valueLengthDelimitedHexBinary3"
        });
        let report = TdmlRunner::run_suite(&suite, default_schema);
        assert_eq!(report.total, 2, "Expected 2 retained test cases");
        assert_eq!(
            report.failed, 0,
            "valueLengthDelimitedHexBinary tests failed: {:?}",
            report.failure_messages
        );
        assert_eq!(report.passed, 2);
    }

    #[test]
    fn test_aq000_tdml() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};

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

        let tdml_content =
            include_str!("../../tests/daffodil/section17/calc_value_properties/AQ.tdml");
        let mut suite = match TdmlTestSuite::parse_xml(tdml_content) {
            Ok(s) => s,
            Err(e) => panic!("Failed to parse AQ.tdml: {:?}", e),
        };
        suite.test_cases.retain(|tc| tc.name == "AQ000");
        let report = TdmlRunner::run_suite(&suite, default_schema);
        assert_eq!(
            report.failed, 0,
            "AQ000 failed in report: {:?}",
            report.failure_messages
        );
        assert_eq!(report.passed, 1);
    }

    #[test]
    fn test_computed_length_prefixed_tdml() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};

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

        let tdml_content = include_str!(
            "../../tests/daffodil/section17/calc_value_properties/computedLengthFields.tdml"
        );
        let suite = match TdmlTestSuite::parse_xml(tdml_content) {
            Ok(s) => s,
            Err(e) => panic!("Failed to parse computedLengthFields.tdml: {:?}", e),
        };
        let report = TdmlRunner::run_suite(&suite, default_schema);
        assert_eq!(
            report.failed, 0,
            "computedLengthFields.tdml failed in report: {:?}",
            report.failure_messages
        );
        assert_eq!(report.passed, suite.test_cases.len());
    }

    #[test]
    fn test_official_tdml_conformance_suite() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};

        let tdml_content = include_str!("../../tests/official_conformance.tdml");
        let suite = match TdmlTestSuite::parse_xml(tdml_content) {
            Ok(s) => s,
            Err(e) => panic!("Failed to parse official TDML test suite XML: {:?}", e),
        };

        let default_schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8" lengthKind="delimited"/>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence dfdl:representation="text" dfdl:separator=",">
                <xs:element name="Tag" type="xs:int" dfdl:length="2"/>
                <xs:element name="Val" type="xs:int" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let report = TdmlRunner::run_suite(&suite, default_schema);

        for failure in &report.failure_messages {
            eprintln!("[TDML Failure] {}", failure);
        }

        assert_eq!(
            report.failed, 0,
            "TDML Conformance Suite failed {} / {} test cases",
            report.failed, report.total
        );
        assert!(
            report.passed > 0,
            "TDML Conformance Suite ran zero test cases"
        );
    }

    #[test]
    fn test_delimiters_conformance_tdml_suite() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};

        let tdml_content = include_str!("../../tests/delimiters/delimiters_conformance.tdml");
        let suite = match TdmlTestSuite::parse_xml(tdml_content) {
            Ok(s) => s,
            Err(e) => panic!("Failed to parse Delimiters TDML test suite XML: {:?}", e),
        };

        let default_schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8" lengthKind="delimited"/>
</xs:schema>"#;

        let path = std::path::Path::new("tests/delimiters/delimiters_conformance.tdml");
        let report = TdmlRunner::run_suite_with_base_dir(&suite, default_schema, path.parent());

        for failure in &report.failure_messages {
            eprintln!("[Delimiters TDML Failure] {}", failure);
        }

        assert_eq!(
            report.failed, 0,
            "Delimiters TDML Conformance Suite failed {} / {} test cases: {:?}",
            report.failed, report.total, report.failure_messages
        );
        assert!(
            report.passed > 0,
            "Delimiters TDML Conformance Suite ran zero test cases"
        );
    }

    fn run_apache_daffodil_official_tdml_suite_impl(override_file_filter: Option<&str>) {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        let default_schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8" lengthKind="delimited"/>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence dfdl:separator=",">
                <xs:element name="Tag" type="xs:int" dfdl:length="2"/>
                <xs:element name="Val" type="xs:int" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        fn collect_tdml_files(dir: &Path, files: &mut Vec<std::path::PathBuf>) {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        collect_tdml_files(&path, files);
                    } else if path.extension().and_then(|s| s.to_str()) == Some("tdml")
                        && path.file_name().and_then(|s| s.to_str())
                            != Some("conformance_reporter_test.tdml")
                    {
                        files.push(path);
                    }
                }
            }
        }

        let base_dir = if Path::new("tests/daffodil").exists() {
            Path::new("tests/daffodil")
        } else if Path::new("crates/dfdl-tests/tests/daffodil").exists() {
            Path::new("crates/dfdl-tests/tests/daffodil")
        } else {
            Path::new("tests/daffodil")
        };

        let mut tdml_files = Vec::new();
        if let Some(ff) = override_file_filter {
            let specific = base_dir.join(ff);
            if specific.exists() {
                tdml_files.push(specific);
            } else {
                collect_tdml_files(base_dir, &mut tdml_files);
            }
        } else {
            collect_tdml_files(base_dir, &mut tdml_files);
        }

        const KNOWN_MALFORMED_UPSTREAM_TDML_FILES: &[&str] = &[
            "section00/general/hasDocType.tdml",
            "section07/escapeScheme/escapeScheme.tdml",
        ];

        let mut total_passed = 0usize;
        let mut total_xfailed = 0usize;
        let mut total_failed = 0usize;
        let mut total_cases = 0usize;
        let mut suites_executed = 0usize;
        let mut known_malformed_skipped = 0usize;
        let mut io_read_errors: Vec<String> = Vec::new();
        let mut xml_parse_errors: Vec<String> = Vec::new();

        let mut cat_schema_compilation = 0usize;
        let mut cat_parse_unexpected_error = 0usize;
        let mut parse_sub_unsupported_fn = 0usize;
        let mut parse_sub_unsupported_type = 0usize;
        let mut parse_sub_delimiter_mismatch = 0usize;
        let mut parse_sub_eof = 0usize;
        let mut parse_sub_choice_failed = 0usize;
        let mut parse_sub_array_bounds = 0usize;
        let mut parse_sub_other = 0usize;

        let mut cat_expected_error_succeeded = 0usize;
        let mut cat_infoset_mismatch = 0usize;
        let mut cat_unparse_failure = 0usize;
        let mut cat_error_msg_mismatch = 0usize;
        let mut cat_other = 0usize;

        let mut sample_messages: Vec<String> = Vec::new();
        let mut eof_clusters: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut other_parse_clusters: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut expr_unsupported_clusters: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut schema_compilation_clusters: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut expected_error_clusters: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut delim_clusters: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut delim_sample_tests: Vec<String> = Vec::new();
        let mut unsupported_type_clusters: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut unsupported_type_sample_tests: Vec<String> = Vec::new();
        let mut leftover_sample_tests: Vec<String> = Vec::new();
        let mut other_parse_sample_tests: Vec<String> = Vec::new();
        let mut schema_sample_tests: Vec<String> = Vec::new();
        let mut expected_sample_tests: Vec<String> = Vec::new();
        let mut unparse_failure_clusters: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut unparse_sample_tests: Vec<String> = Vec::new();
        let mut infoset_clusters: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut infoset_sample_tests: Vec<String> = Vec::new();
        let mut error_msg_sample_tests: Vec<String> = Vec::new();
        let mut other_sample_tests: Vec<String> = Vec::new();

        let test_filter = std::env::var("TDML_FILTER").ok();
        let file_filter = override_file_filter
            .map(String::from)
            .or_else(|| std::env::var("TDML_FILE_FILTER").ok());
        for path in &tdml_files {
            if let Some(ref ff) = file_filter {
                if !path.to_string_lossy().contains(ff) {
                    continue;
                }
            }
            let parent_dir = path.parent().unwrap_or(base_dir);
            if std::env::var("TDML_DEBUG").is_ok() {
                eprintln!("Running TDML suite: {}", path.display());
            }
            let rel_path = path
                .strip_prefix(base_dir)
                .unwrap_or(path.as_path())
                .to_string_lossy()
                .replace('\\', "/");
            let tdml_content = match fs::read_to_string(path) {
                Ok(c) => c,
                Err(e) => {
                    io_read_errors.push(format!("{}: {}", rel_path, e));
                    continue;
                }
            };
            let mut suite = match TdmlTestSuite::parse_xml(&tdml_content) {
                Ok(mut s) => {
                    s.suite_path = Some(format!("org/apache/daffodil/{}", rel_path));
                    s
                }
                Err(e) => {
                    if KNOWN_MALFORMED_UPSTREAM_TDML_FILES.contains(&rel_path.as_str()) {
                        known_malformed_skipped = known_malformed_skipped.saturating_add(1);
                    } else {
                        xml_parse_errors.push(format!("{}: {:?}", rel_path, e));
                    }
                    continue;
                }
            };
            if let Some(ref filter) = test_filter {
                suite.test_cases.retain(|tc| tc.name.contains(filter));
            }
            if !suite.test_cases.is_empty() {
                let report = TdmlRunner::run_suite_with_base_dir(
                    &suite,
                    default_schema,
                    Some(parent_dir),
                );
                total_passed = total_passed.saturating_add(report.passed);
                total_xfailed = total_xfailed.saturating_add(report.xfailed);
                total_failed = total_failed.saturating_add(report.failed);
                total_cases = total_cases.saturating_add(report.total);
                suites_executed = suites_executed.saturating_add(1);

                        for msg in &report.failure_messages {
                            let p_str = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                            if std::env::var("TDML_DEBUG").is_ok() {
                                eprintln!("[TDML_DEBUG FAIL] {}", msg);
                            }
                            if msg.contains("failed schema compilation") {
                                cat_schema_compilation = cat_schema_compilation.saturating_add(1);
                                if schema_sample_tests.len() < 200 {
                                    schema_sample_tests.push(format!(
                                        "{} in {}",
                                        msg,
                                        path.file_name().and_then(|n| n.to_str()).unwrap_or("")
                                    ));
                                }
                                let err_str = msg
                                    .split("failed schema compilation: ")
                                    .nth(1)
                                    .unwrap_or(msg.as_str());
                                let sanitized_err = if let Some(idx) = err_str.find("DFDLError {") {
                                    &err_str[idx..]
                                } else {
                                    err_str
                                };
                                *schema_compilation_clusters
                                    .entry(sanitized_err.to_string())
                                    .or_insert(0usize) += 1;
                            } else if msg.contains("unexpectedly failed parse") {
                                cat_parse_unexpected_error =
                                    cat_parse_unexpected_error.saturating_add(1);

                                if sample_messages.len() < 25 {
                                    sample_messages.push(msg.clone());
                                }

                                let err_str = msg
                                    .split("unexpectedly failed parse: ")
                                    .nth(1)
                                    .unwrap_or("");
                                if err_str.contains("Expression")
                                    || err_str.contains("fn:")
                                    || err_str.contains("dfdl:")
                                    || err_str.contains("eval")
                                    || err_str.contains("Function")
                                    || err_str.contains("UnknownFunction")
                                    || err_str.contains("Unsupported")
                                {
                                    parse_sub_unsupported_fn =
                                        parse_sub_unsupported_fn.saturating_add(1);
                                    let sanitized_err =
                                        if let Some(idx) = err_str.find("DFDLError {") {
                                            &err_str[idx..]
                                        } else {
                                            err_str
                                        };
                                    *expr_unsupported_clusters
                                        .entry(sanitized_err.to_string())
                                        .or_insert(0usize) += 1;
                                } else if err_str.contains("dateTime")
                                    || err_str.contains("date")
                                    || err_str.contains("decimal")
                                    || err_str.contains("float")
                                    || err_str.contains("hexBinary")
                                    || err_str.contains("UnsupportedType")
                                {
                                    parse_sub_unsupported_type =
                                        parse_sub_unsupported_type.saturating_add(1);
                                    let sanitized_err =
                                        if let Some(idx) = err_str.find("DFDLError {") {
                                            &err_str[idx..]
                                        } else {
                                            err_str
                                        };
                                    *unsupported_type_clusters
                                        .entry(sanitized_err.to_string())
                                        .or_insert(0usize) += 1;
                                    if unsupported_type_sample_tests.len() < 80 {
                                        unsupported_type_sample_tests.push(format!(
                                            "{} in {}",
                                            msg,
                                            path.file_name().and_then(|n| n.to_str()).unwrap_or("")
                                        ));
                                    }
                                } else if err_str.contains("separator")
                                    || err_str.contains("delimiter")
                                    || err_str.contains("initiator")
                                    || err_str.contains("terminator")
                                    || err_str.contains("Delimiter mismatch")
                                {
                                    parse_sub_delimiter_mismatch =
                                        parse_sub_delimiter_mismatch.saturating_add(1);
                                    let sanitized_err =
                                        if let Some(idx) = err_str.find("DFDLError {") {
                                            &err_str[idx..]
                                        } else {
                                            err_str
                                        };
                                    *delim_clusters
                                        .entry(sanitized_err.to_string())
                                        .or_insert(0usize) += 1;
                                    if delim_sample_tests.len() < 40 {
                                        delim_sample_tests.push(msg.clone());
                                    }
                                } else if err_str.contains("EOF")
                                    || err_str.contains("underflow")
                                    || msg.contains("bitstream")
                                    || err_str.contains("End of input")
                                    || err_str.contains("Unexpected end of data")
                                {
                                    parse_sub_eof = parse_sub_eof.saturating_add(1);
                                    let suite_name = path
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("unknown");
                                    let section = path
                                        .parent()
                                        .and_then(|p| p.file_name())
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("unknown");
                                    *eof_clusters
                                        .entry(format!("{}/{}", section, suite_name))
                                        .or_insert(0usize) += 1;
                                } else if err_str.contains("choice")
                                    || err_str.contains("Choice")
                                    || err_str.contains("branch")
                                {
                                    parse_sub_choice_failed =
                                        parse_sub_choice_failed.saturating_add(1);
                                } else if err_str.contains("minOccurs")
                                    || err_str.contains("maxOccurs")
                                    || err_str.contains("array")
                                {
                                    parse_sub_array_bounds =
                                        parse_sub_array_bounds.saturating_add(1);
                                } else {
                                    parse_sub_other = parse_sub_other.saturating_add(1);
                                    let sanitized_err =
                                        if let Some(idx) = err_str.find("DFDLError {") {
                                            &err_str[idx..]
                                        } else {
                                            err_str
                                        };
                                    let key = if sanitized_err.contains(
                                        "Insufficient text data for explicit length scalar",
                                    ) || sanitized_err
                                        .contains("Insufficient binary data for primitive scalar")
                                    {
                                        format!(
                                            "{} [{}]",
                                            sanitized_err,
                                            msg.split('\'').nth(1).unwrap_or("unknown")
                                        )
                                    } else {
                                        sanitized_err.to_string()
                                    };
                                    *other_parse_clusters.entry(key).or_insert(0usize) += 1;

                                    if sanitized_err.contains("Left over data remaining") {
                                        if leftover_sample_tests.len() < 50 {
                                            leftover_sample_tests.push(format!(
                                                "{} in {}",
                                                msg,
                                                path.file_name()
                                                    .and_then(|n| n.to_str())
                                                    .unwrap_or("")
                                            ));
                                        }
                                    } else if other_parse_sample_tests.len() < 50 {
                                        other_parse_sample_tests.push(format!(
                                            "{} in {}",
                                            msg,
                                            path.file_name().and_then(|n| n.to_str()).unwrap_or("")
                                        ));
                                    }
                                }
                            } else if msg.contains("expected parse error but succeeded")
                                || msg.contains("expected unparse error but succeeded")
                            {
                                cat_expected_error_succeeded =
                                    cat_expected_error_succeeded.saturating_add(1);
                                let exp_str =
                                    msg.split("Expected: ").nth(1).unwrap_or(msg.as_str());
                                *expected_error_clusters
                                    .entry(exp_str.to_string())
                                    .or_insert(0usize) += 1;
                                if !p_str.contains("TestLayers")
                                    && expected_sample_tests.len() < 120
                                {
                                    expected_sample_tests.push(format!("{} in {}", msg, p_str));
                                }
                            } else if msg.contains("infoset mismatch") {
                                cat_infoset_mismatch = cat_infoset_mismatch.saturating_add(1);
                                let file_name = std::path::Path::new(&p_str)
                                    .file_name()
                                    .map(|s| s.to_string_lossy().to_string())
                                    .unwrap_or_else(|| p_str.to_string());
                                *infoset_clusters.entry(file_name).or_insert(0usize) += 1;
                                if infoset_sample_tests.len() < 30 {
                                    infoset_sample_tests.push(format!("{} in {}", msg, p_str));
                                }
                            } else if msg.contains("unparse failed")
                                || msg.contains("unparse output bytes mismatch")
                            {
                                cat_unparse_failure = cat_unparse_failure.saturating_add(1);
                                let cluster_key =
                                    if let Some(err_part) = msg.split("unparse failed: ").nth(1) {
                                        if let Some(idx) = err_part.find("DFDLError {") {
                                            &err_part[idx..]
                                        } else {
                                            err_part
                                        }
                                    } else {
                                        "unparse output bytes mismatch"
                                    };
                                *unparse_failure_clusters
                                    .entry(cluster_key.to_string())
                                    .or_insert(0usize) += 1;
                                if unparse_sample_tests.len() < 120 {
                                    unparse_sample_tests.push(format!("{} in {}", msg, p_str));
                                }
                            } else if msg.contains("error message mismatch")
                                || msg.contains("validation error mismatch")
                            {
                                cat_error_msg_mismatch = cat_error_msg_mismatch.saturating_add(1);
                                if error_msg_sample_tests.len() < 200 {
                                    error_msg_sample_tests.push(format!("{} in {}", msg, p_str));
                                }
                            } else {
                                cat_other = cat_other.saturating_add(1);
                                if other_sample_tests.len() < 50 {
                                    other_sample_tests.push(format!("{} in {}", msg, p_str));
                                }
                            }
                        }
            }
        }

        eprintln!(
            "\n========================================================================\n\
             [APACHE DAFFODIL TDML CONFORMANCE FAILURE ANALYSIS REPORT]\n\
             ------------------------------------------------------------------------\n\
             Discovered TDML Files    : {}\n\
             Suites Executed          : {}\n\
             Known Malformed Skipped  : {}\n\
             Total Test Cases         : {}\n\
             Passed Test Cases        : {} ({:.1}%)\n\
             XFailed (Upstream)       : {} ({:.1}%)\n\
             Failed Test Cases        : {} ({:.1}%)\n\
             ------------------------------------------------------------------------\n\
             FAILURE CLUSTERS BREAKDOWN:\n\
             1. Schema Compilation Rejections : {} ({:.1}%)\n\
             2. Parse Execution Failures      : {} ({:.1}%)\n\
                ├── a. Unsupported Expressions/Functions : {} ({:.1}%)\n\
                ├── b. Unsupported Types/Formatters      : {} ({:.1}%)\n\
                ├── c. Delimiter/Separator Mismatches    : {} ({:.1}%)\n\
                ├── d. Bitstream EOF/Underflow           : {} ({:.1}%)\n\
                ├── e. Choice Branch Failures            : {} ({:.1}%)\n\
                ├── f. Array Bounds/Occurs Failures      : {} ({:.1}%)\n\
                └── g. Other Parse Errors                : {} ({:.1}%)\n\
             3. Infoset Verification Mismatch : {} ({:.1}%)\n\
             4. Expected Error Not Raised     : {} ({:.1}%)\n\
             5. Unparse Execution Failures    : {} ({:.1}%)\n\
             6. Error Message Substring Diff  : {} ({:.1}%)\n\
             7. Other Uncategorized           : {} ({:.1}%)\n\
             ========================================================================\n",
            tdml_files.len(),
            suites_executed,
            known_malformed_skipped,
            total_cases,
            total_passed,
            if total_cases > 0 {
                (total_passed as f64 / total_cases as f64) * 100.0
            } else {
                0.0
            },
            total_xfailed,
            if total_cases > 0 {
                (total_xfailed as f64 / total_cases as f64) * 100.0
            } else {
                0.0
            },
            total_failed,
            if total_cases > 0 {
                (total_failed as f64 / total_cases as f64) * 100.0
            } else {
                0.0
            },
            cat_schema_compilation,
            if total_failed > 0 {
                (cat_schema_compilation as f64 / total_failed as f64) * 100.0
            } else {
                0.0
            },
            cat_parse_unexpected_error,
            if total_failed > 0 {
                (cat_parse_unexpected_error as f64 / total_failed as f64) * 100.0
            } else {
                0.0
            },
            parse_sub_unsupported_fn,
            if cat_parse_unexpected_error > 0 {
                (parse_sub_unsupported_fn as f64 / cat_parse_unexpected_error as f64) * 100.0
            } else {
                0.0
            },
            parse_sub_unsupported_type,
            if cat_parse_unexpected_error > 0 {
                (parse_sub_unsupported_type as f64 / cat_parse_unexpected_error as f64) * 100.0
            } else {
                0.0
            },
            parse_sub_delimiter_mismatch,
            if cat_parse_unexpected_error > 0 {
                (parse_sub_delimiter_mismatch as f64 / cat_parse_unexpected_error as f64) * 100.0
            } else {
                0.0
            },
            parse_sub_eof,
            if cat_parse_unexpected_error > 0 {
                (parse_sub_eof as f64 / cat_parse_unexpected_error as f64) * 100.0
            } else {
                0.0
            },
            parse_sub_choice_failed,
            if cat_parse_unexpected_error > 0 {
                (parse_sub_choice_failed as f64 / cat_parse_unexpected_error as f64) * 100.0
            } else {
                0.0
            },
            parse_sub_array_bounds,
            if cat_parse_unexpected_error > 0 {
                (parse_sub_array_bounds as f64 / cat_parse_unexpected_error as f64) * 100.0
            } else {
                0.0
            },
            parse_sub_other,
            if cat_parse_unexpected_error > 0 {
                (parse_sub_other as f64 / cat_parse_unexpected_error as f64) * 100.0
            } else {
                0.0
            },
            cat_infoset_mismatch,
            if total_failed > 0 {
                (cat_infoset_mismatch as f64 / total_failed as f64) * 100.0
            } else {
                0.0
            },
            cat_expected_error_succeeded,
            if total_failed > 0 {
                (cat_expected_error_succeeded as f64 / total_failed as f64) * 100.0
            } else {
                0.0
            },
            cat_unparse_failure,
            if total_failed > 0 {
                (cat_unparse_failure as f64 / total_failed as f64) * 100.0
            } else {
                0.0
            },
            cat_error_msg_mismatch,
            if total_failed > 0 {
                (cat_error_msg_mismatch as f64 / total_failed as f64) * 100.0
            } else {
                0.0
            },
            cat_other,
            if total_failed > 0 {
                (cat_other as f64 / total_failed as f64) * 100.0
            } else {
                0.0
            },
        );

        eprintln!("\n--- TOP SCHEMA COMPILATION REJECTION CLUSTERS ---");
        let mut sorted_schema: Vec<_> = schema_compilation_clusters.into_iter().collect();
        sorted_schema.sort_by_key(|a| std::cmp::Reverse(a.1));
        for (err, count) in sorted_schema.iter() {
            eprintln!("{:65} : {} test cases", err, count);
        }
        eprintln!("\n--- SCHEMA COMPILATION SAMPLE TESTS ---");
        for (idx, sample) in schema_sample_tests.iter().enumerate() {
            eprintln!("[SchemaComp Sample {}] {}", idx + 1, sample);
        }

        eprintln!("\n--- TOP UNSUPPORTED EXPRESSIONS / FUNCTIONS CLUSTERS ---");
        let mut sorted_expr: Vec<_> = expr_unsupported_clusters.into_iter().collect();
        sorted_expr.sort_by_key(|a| std::cmp::Reverse(a.1));
        for (err, count) in sorted_expr.iter().take(30) {
            eprintln!("{:65} : {} test cases", err, count);
        }

        eprintln!("\n--- TOP UNSUPPORTED TYPES / FORMATTERS CLUSTERS ---");
        let mut sorted_types: Vec<_> = unsupported_type_clusters.into_iter().collect();
        sorted_types.sort_by_key(|a| std::cmp::Reverse(a.1));
        for (err, count) in sorted_types.iter().take(30) {
            eprintln!("{:65} : {} test cases", err, count);
        }
        eprintln!("\n--- UNSUPPORTED TYPES / FORMATTERS SAMPLE TESTS ---");
        for (idx, sample) in unsupported_type_sample_tests.iter().enumerate() {
            eprintln!("[UnsupportedType Sample {}] {}", idx + 1, sample);
        }

        eprintln!("\n--- TOP DELIMITER / SEPARATOR MISMATCH CLUSTERS ---");
        let mut sorted_delim: Vec<_> = delim_clusters.into_iter().collect();
        sorted_delim.sort_by_key(|a| std::cmp::Reverse(a.1));
        for (err, count) in sorted_delim.iter().take(30) {
            eprintln!("{:65} : {} test cases", err, count);
        }
        eprintln!("\n--- DELIMITER / SEPARATOR MISMATCH SAMPLE TESTS ---");
        for (idx, sample) in delim_sample_tests.iter().enumerate() {
            eprintln!("[Delim Sample {}] {}", idx + 1, sample);
        }

        eprintln!("\n--- TOP BITSTREAM EOF / UNDERFLOW FAILURE CLUSTERS ---");
        let mut sorted_eof: Vec<_> = eof_clusters.into_iter().collect();
        sorted_eof.sort_by_key(|a| std::cmp::Reverse(a.1));
        for (cluster, count) in sorted_eof.iter().take(30) {
            eprintln!("{:55} : {} test cases", cluster, count);
        }

        eprintln!("\n--- TOP OTHER PARSE ERROR CLUSTERS ---");
        let mut sorted_other: Vec<_> = other_parse_clusters.into_iter().collect();
        sorted_other.sort_by_key(|a| std::cmp::Reverse(a.1));
        for (err, count) in sorted_other.iter().take(30) {
            eprintln!("{:65} : {} test cases", err, count);
        }
        let binary_insufficient: Vec<_> = sorted_other
            .iter()
            .filter(|(k, _)| k.contains("Insufficient binary data"))
            .collect();
        eprintln!(
            "\n--- INSUFFICIENT BINARY DATA SAMPLE TESTS ({} total) ---",
            binary_insufficient.len()
        );
        for (err, count) in binary_insufficient.iter().take(20) {
            eprintln!("{:65} : {} test cases", err, count);
        }

        eprintln!(
            "\n--- LEFT OVER DATA SAMPLE TESTS ({} collected) ---",
            leftover_sample_tests.len()
        );
        for (idx, sample) in leftover_sample_tests.iter().enumerate() {
            eprintln!("[LeftOver Sample {}] {}", idx + 1, sample);
        }

        eprintln!(
            "\n--- OTHER PARSE ERROR SAMPLE TESTS ({} collected) ---",
            other_parse_sample_tests.len()
        );
        for (idx, sample) in other_parse_sample_tests.iter().enumerate() {
            eprintln!("[OtherParse Sample {}] {}", idx + 1, sample);
        }

        eprintln!("\n--- TOP EXPECTED ERROR NOT RAISED CLUSTERS ---");
        let mut sorted_expected: Vec<_> = expected_error_clusters.into_iter().collect();
        sorted_expected.sort_by_key(|a| std::cmp::Reverse(a.1));
        for (err, count) in sorted_expected.iter().take(50) {
            eprintln!("{:65} : {} test cases", err, count);
        }
        eprintln!(
            "\n--- EXPECTED ERROR NOT RAISED SAMPLE TESTS ({} collected) ---",
            expected_sample_tests.len()
        );
        for (idx, sample) in expected_sample_tests.iter().enumerate() {
            eprintln!("[ExpectedError Sample {}] {}", idx + 1, sample);
        }

        eprintln!("\n--- TOP UNPARSE EXECUTION FAILURE CLUSTERS ---");
        let mut sorted_unparse: Vec<_> = unparse_failure_clusters.into_iter().collect();
        sorted_unparse.sort_by_key(|a| std::cmp::Reverse(a.1));
        for (err, count) in sorted_unparse.iter().take(50) {
            eprintln!("{:65} : {} test cases", err, count);
        }
        eprintln!(
            "\n--- UNPARSE EXECUTION FAILURE SAMPLE TESTS ({} collected) ---",
            unparse_sample_tests.len()
        );
        for (idx, sample) in unparse_sample_tests.iter().enumerate() {
            eprintln!("[Unparse Sample {}] {}", idx + 1, sample);
        }

        eprintln!(
            "\n--- ERROR MESSAGE MISMATCH SAMPLE TESTS ({} collected) ---",
            error_msg_sample_tests.len()
        );
        for (idx, sample) in error_msg_sample_tests.iter().enumerate() {
            eprintln!("[ErrorMsg Sample {}] {}", idx + 1, sample);
        }

        eprintln!(
            "\n--- OTHER UNCATEGORIZED SAMPLE TESTS ({} collected) ---",
            other_sample_tests.len()
        );
        for (idx, sample) in other_sample_tests.iter().enumerate() {
            eprintln!("[Other Sample {}] {}", idx + 1, sample);
        }


        eprintln!("\n--- TOP INFOSET MISMATCH CLUSTERS (BY TDML FILE) ---");
        let mut sorted_infoset: Vec<_> = infoset_clusters.into_iter().collect();
        sorted_infoset.sort_by_key(|a| std::cmp::Reverse(a.1));
        for (file, count) in sorted_infoset.iter() {
            eprintln!("{:65} : {} test cases", file, count);
        }
        eprintln!(
            "\n--- INFOSET MISMATCH SAMPLE TESTS ({} collected) ---",
            infoset_sample_tests.len()
        );
        for (idx, sample) in infoset_sample_tests.iter().enumerate() {
            eprintln!("[InfosetMismatch Sample {}] {}", idx.saturating_add(1), sample);
        }

        eprintln!("\n--- SAMPLE PARSE FAILURE DIAGNOSTICS ---");
        for (idx, sample) in sample_messages.iter().enumerate() {
            eprintln!("[Sample {}] {}", idx.saturating_add(1), sample);
        }

        assert!(
            suites_executed > 0,
            "No valid TDML test suites parsed from Apache Daffodil repository"
        );
        assert!(
            total_cases > 0,
            "Executed 0 test cases from Apache Daffodil section TDML files"
        );
        assert!(
            total_passed > 0,
            "Passed 0 test cases from Apache Daffodil section TDML files"
        );
        if (override_file_filter.is_none() && test_filter.is_none())
            || override_file_filter == Some("section06/namespaces/multiFile.tdml")
        {
            assert!(
                io_read_errors.is_empty(),
                "TDML IO read errors: {:?}",
                io_read_errors
            );
            assert!(
                xml_parse_errors.is_empty(),
                "Unexpected TDML XML parse errors: {:?}",
                xml_parse_errors
            );
            assert_eq!(total_failed, 0, "Total TDML failures must be zero");
            assert_eq!(
                cat_schema_compilation, 0,
                "No schema compilation failures allowed"
            );
            assert_eq!(
                cat_parse_unexpected_error, 0,
                "No unexpected parse failures allowed"
            );
            assert_eq!(cat_infoset_mismatch, 0, "No infoset mismatches allowed");
            assert_eq!(
                cat_expected_error_succeeded, 0,
                "No missed errors allowed"
            );
            assert_eq!(cat_unparse_failure, 0, "No unparse failures allowed");
            assert_eq!(
                cat_error_msg_mismatch, 0,
                "No error message mismatches allowed"
            );
            assert_eq!(cat_other, 0, "No other failures allowed");
            assert_eq!(
                total_passed.saturating_add(total_xfailed),
                total_cases,
                "Accounting mismatch: passed ({}) + xfailed ({}) != total ({})",
                total_passed,
                total_xfailed,
                total_cases
            );
            if override_file_filter.is_none() {
                assert!(
                    total_passed >= 4600,
                    "Apache Daffodil official TDML benchmark suite: {} passed, {} xfailed, {} failed out of {}",
                    total_passed,
                    total_xfailed,
                    total_failed,
                    total_cases
                );
            }
        }
    }

    #[test]
    fn test_apache_daffodil_official_tdml_suite() {
        run_apache_daffodil_official_tdml_suite_impl(None);
    }

    #[test]
    fn test_apache_daffodil_official_tdml_suite_smoke() {
        run_apache_daffodil_official_tdml_suite_impl(Some("section06/namespaces/multiFile.tdml"));
    }

    #[test]
    fn test_apache_daffodil_official_tdml_suite_reporter_coverage() {
        run_apache_daffodil_official_tdml_suite_impl(Some("conformance_reporter_test.tdml"));
    }

    #[test]
    fn test_optional_with_separators_case() {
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

        let path_buf = if Path::new(
            "tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml",
        )
        .exists()
        {
            Path::new("tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml")
                .to_path_buf()
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml").to_path_buf()
        };
        let path = path_buf.as_path();
        let tdml_content = fs::read_to_string(path).expect("read ArrayOptionalElem.tdml");
        let mut suite =
            TdmlTestSuite::parse_xml(&tdml_content).expect("parse ArrayOptionalElem.tdml");
        suite.test_cases.retain(|tc| {
            matches!(
                tc.name.as_str(),
                "optionalWithSeparators"
                    | "ambigSep1"
                    | "ambigSep2"
                    | "occursCountKindImplicitSeparators01a"
                    | "occursCountKindImplicitSeparators01b"
                    | "occursCountKindImplicitSeparators02"
                    | "occursCountKindImplicitSeparators03"
            )
        });
        let report = TdmlRunner::run_suite_with_base_dir(&suite, default_schema, path.parent());
        for msg in &report.failure_messages {
            eprintln!("[FAILURE] {}", msg);
        }
        assert_eq!(report.total, 7, "Unexpected case count in optionalWithSeparators");
        assert_eq!(report.xfailed, 0, "Unexpected xfailed count in optionalWithSeparators");
        assert_eq!(
            report.failed, 0,
            "optionalWithSeparators failed: {:?}",
            report.failure_messages
        );
        assert_eq!(report.passed, report.total);
    }

    #[test]
    fn test_regular_expressions_requested_cases() {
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

        let rel = "section24/regular_expressions/RegularExpressions.tdml";
        let path_buf = if Path::new("tests/daffodil").join(rel).exists() {
            Path::new("tests/daffodil").join(rel)
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil").join(rel)
        };
        let tdml_content =
            fs::read_to_string(&path_buf).expect("read RegularExpressions.tdml");
        let mut suite =
            TdmlTestSuite::parse_xml(&tdml_content).expect("parse RegularExpressions.tdml");
        let targets = [
            "testDFDL_922",
            "testDFDL_922_2",
            "testAssertWithPattern1",
            "testRegEx_04",
            "testRegEx_05",
            "testRegEx_06",
            "testRegEx_07",
        ];
        suite
            .test_cases
            .retain(|tc| targets.contains(&tc.name.as_str()));
        let report =
            TdmlRunner::run_suite_with_base_dir(&suite, default_schema, path_buf.parent());
        for msg in &report.failure_messages {
            eprintln!("[FAILURE] {}", msg);
        }
        assert_eq!(report.total, 7, "Unexpected case count in RegularExpressions");
        assert_eq!(report.xfailed, 0, "Unexpected xfailed count in RegularExpressions");
        assert_eq!(
            report.failed, 0,
            "RegularExpressions requested tests failed: {:?}",
            report.failure_messages
        );
        assert_eq!(report.passed, report.total);
    }

    #[test]
    fn test_toplevel_annotation_invalid_02_case() {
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

        let rel = "section06/namespaces/namespaces.tdml";
        let path_buf = if Path::new("tests/daffodil").join(rel).exists() {
            Path::new("tests/daffodil").join(rel)
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil").join(rel)
        };
        let tdml_content = fs::read_to_string(&path_buf).expect("read namespaces.tdml");
        let mut suite =
            TdmlTestSuite::parse_xml(&tdml_content).expect("parse namespaces.tdml");
        suite.test_cases.retain(|tc| {
            tc.name == "toplevel_annotation_invalid_02"
                || tc.name == "junkAnnotation01"
                || tc.name == "error_messages_01"
                || tc.name == "namespace_scope_01"
        });
        let report =
            TdmlRunner::run_suite_with_base_dir(&suite, default_schema, path_buf.parent());
        for msg in &report.failure_messages {
            eprintln!("[FAILURE] {}", msg);
        }
        assert_eq!(report.total, 4, "Unexpected case count in toplevel_annotation_invalid_02");
        assert_eq!(report.xfailed, 0, "Unexpected xfailed count in toplevel_annotation_invalid_02");
        assert_eq!(
            report.failed, 0,
            "Annotation invalid tests failed: {:?}",
            report.failure_messages
        );
        assert_eq!(report.passed, report.total);
    }

