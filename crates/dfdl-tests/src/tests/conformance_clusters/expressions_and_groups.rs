use super::*;

    /// Verifies resolution of the remaining schema compilation rejections:
    /// - `include01` and `include02` in `includeImport.tdml`
    /// - `dateTextNumberRep` in `SimpleTypes.tdml`
    #[test]
    fn test_schema_rejection_fixes() {
        let inc_path =
            if std::path::Path::new("tests/daffodil/section06/namespaces/includeImport.tdml")
                .exists()
            {
                std::path::Path::new("tests/daffodil/section06/namespaces/includeImport.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section06/namespaces/includeImport.tdml",
                )
            };
        let inc_content =
            std::fs::read_to_string(inc_path).expect("Failed to read includeImport.tdml");
        let mut inc_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&inc_content).expect("Failed to parse TDML");
        inc_suite
            .test_cases
            .retain(|tc| tc.name == "include01" || tc.name == "include02");
        let inc_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&inc_suite, "", inc_path.parent());
        for msg in &inc_report.failure_messages {
            eprintln!("[FAILURE inc] {}", msg);
        }
        assert_eq!(
            inc_report.failed, 0,
            "Failures: {:?}",
            inc_report.failure_messages
        );
        assert_eq!(inc_report.passed, 2);

        let date_path =
            if std::path::Path::new("tests/daffodil/section05/simple_types/SimpleTypes.tdml")
                .exists()
            {
                std::path::Path::new("tests/daffodil/section05/simple_types/SimpleTypes.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml",
                )
            };
        let date_content =
            std::fs::read_to_string(date_path).expect("Failed to read SimpleTypes.tdml");
        let mut date_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&date_content).expect("Failed to parse TDML");
        date_suite
            .test_cases
            .retain(|tc| tc.name == "dateTextNumberRep");
        let date_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&date_suite, "", date_path.parent());
        for msg in &date_report.failure_messages {
            eprintln!("[FAILURE date] {}", msg);
        }
        assert_eq!(
            date_report.failed, 0,
            "Failures: {:?}",
            date_report.failure_messages
        );
        assert_eq!(date_report.passed, 1);
    }

    /// Verifies unparsing fixes for literal character nils and blob data:
    /// - `text_01` and `text_01a` in `literal-character-nils-unparse.tdml`
    /// - `blob_04` and `blob_06` in `Blobs.tdml`
    #[test]
    fn test_unparse_blobs_and_literal_nils() {
        let nil_path = if std::path::Path::new(
            "tests/daffodil/section13/nillable/literal-character-nils-unparse.tdml",
        )
        .exists()
        {
            std::path::Path::new(
                "tests/daffodil/section13/nillable/literal-character-nils-unparse.tdml",
            )
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section13/nillable/literal-character-nils-unparse.tdml")
        };
        let nil_content = std::fs::read_to_string(nil_path)
            .expect("Failed to read literal-character-nils-unparse.tdml");
        let mut nil_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&nil_content).expect("Failed to parse TDML");
        nil_suite
            .test_cases
            .retain(|tc| tc.name == "text_01" || tc.name == "text_01a");
        let nil_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&nil_suite, "", nil_path.parent());
        for msg in &nil_report.failure_messages {
            eprintln!("[FAILURE nil] {}", msg);
        }
        assert_eq!(
            nil_report.failed, 0,
            "Failures: {:?}",
            nil_report.failure_messages
        );
        assert_eq!(nil_report.passed, 2);

        let blob_path =
            if std::path::Path::new("tests/daffodil/section05/simple_types/Blobs.tdml").exists() {
                std::path::Path::new("tests/daffodil/section05/simple_types/Blobs.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section05/simple_types/Blobs.tdml",
                )
            };
        let blob_content = std::fs::read_to_string(blob_path).expect("Failed to read Blobs.tdml");
        let mut blob_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&blob_content).expect("Failed to parse TDML");
        blob_suite
            .test_cases
            .retain(|tc| tc.name == "blob_04" || tc.name == "blob_06");
        let blob_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&blob_suite, "", blob_path.parent());
        for msg in &blob_report.failure_messages {
            eprintln!("[FAILURE blob] {}", msg);
        }
        assert_eq!(
            blob_report.failed, 0,
            "Failures: {:?}",
            blob_report.failure_messages
        );
        assert_eq!(blob_report.passed, 2);

        let ab_path = if std::path::Path::new("tests/daffodil/section12/lengthKind/AB.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section12/lengthKind/AB.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section12/lengthKind/AB.tdml")
        };
        let ab_content = std::fs::read_to_string(ab_path).expect("Failed to read AB.tdml");
        let mut ab_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&ab_content).expect("Failed to parse TDML");
        ab_suite.test_cases.retain(|tc| tc.name == "AB005_unparse");
        let ab_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&ab_suite, "", ab_path.parent());
        for msg in &ab_report.failure_messages {
            eprintln!("[FAILURE ab] {}", msg);
        }
        assert_eq!(
            ab_report.failed, 0,
            "Failures: {:?}",
            ab_report.failure_messages
        );
        assert_eq!(ab_report.passed, 1);
    }

    #[test]
    fn test_reptype_debug() {
        let path = if std::path::Path::new("tests/daffodil/charsets/TestBitsCharsetDefinition.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/charsets/TestBitsCharsetDefinition.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/charsets/TestBitsCharsetDefinition.tdml",
            )
        };
        let content =
            std::fs::read_to_string(path).expect("Failed to read TestBitsCharsetDefinition.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| tc.name != "unparse_charsets");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        eprintln!(
            "TestBitsCharsetDefinition.tdml: passed={}, failed={}",
            report.passed, report.failed
        );
        for msg in &report.failure_messages {
            eprintln!("   Msg: {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 6);
    }

    #[test]
    fn test_var_instance_13() {
        let path =
            if std::path::Path::new("tests/daffodil/section07/variables/variables.tdml").exists() {
                std::path::Path::new("tests/daffodil/section07/variables/variables.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section07/variables/variables.tdml",
                )
            };
        let content = std::fs::read_to_string(path).expect("Failed to read variables.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| {
            tc.name == "varInstance_13"
                || tc.name == "resetVar_01"
                || tc.name == "varDirection_1"
                || tc.name == "varInstance_08"
        });
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        eprintln!(
            "variables.tdml subset: passed={}, failed={}",
            report.passed, report.failed
        );
        for msg in &report.failure_messages {
            eprintln!("   Msg: {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
    }

    #[test]
    fn test_facet_enumeration_subset() {
        let path = if std::path::Path::new("tests/daffodil/section05/facets/Facets.tdml").exists() {
            std::path::Path::new("tests/daffodil/section05/facets/Facets.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section05/facets/Facets.tdml")
        };
        let content = std::fs::read_to_string(path).expect("Failed to read Facets.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| {
            tc.name == "checkEnumeration_Fail_Subset"
                || tc.name == "facetEnum05"
                || tc.name == "facetEnum06"
        });
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        eprintln!(
            "Facets.tdml subset: passed={}, failed={}",
            report.passed, report.failed
        );
        for msg in &report.failure_messages {
            eprintln!("   Msg: {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 3);
    }

    #[test]
    fn test_input_value_calc_negative() {
        let path = if std::path::Path::new(
            "tests/daffodil/section17/calc_value_properties/inputValueCalc.tdml",
        )
        .exists()
        {
            std::path::Path::new(
                "tests/daffodil/section17/calc_value_properties/inputValueCalc.tdml",
            )
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section17/calc_value_properties/inputValueCalc.tdml")
        };
        let content = std::fs::read_to_string(path).expect("Failed to read inputValueCalc.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| {
            tc.name == "InputValueCalc_circular_ref" || tc.name == "InputValueCalc_global_elem"
        });
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        eprintln!(
            "inputValueCalc.tdml subset: passed={}, xfailed={}, failed={}",
            report.passed, report.xfailed, report.failed
        );
        for msg in &report.failure_messages {
            eprintln!("   Msg: {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1);
        assert_eq!(report.xfailed, 1);
    }

    #[test]
    fn test_expressions_negative_cases() {
        let path =
            if std::path::Path::new("tests/daffodil/section23/dfdl_expressions/expressions.tdml")
                .exists()
            {
                std::path::Path::new("tests/daffodil/section23/dfdl_expressions/expressions.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml",
                )
            };
        let content = std::fs::read_to_string(path).expect("Failed to read expressions.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| {
            tc.name == "asterisk_01"
                || tc.name == "expressionRules06"
                || tc.name == "expresion_bad_path_to_element"
        });
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        eprintln!(
            "expressions.tdml subset: passed={}, failed={}",
            report.passed, report.failed
        );
        for msg in &report.failure_messages {
            eprintln!("   Msg: {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 3);
    }

    /// Regression test for DFDL §12.1 mandatory text alignment with multi-byte encodings (UTF-16BE)
    /// and DFDL §6.3 %NL; line endings (matching LF, CR, CRLF, NEL U+0085, and LS U+2028).
    ///
    /// Ensures that:
    /// 1. Mandatory text alignment does not misalign UTF-16 text occurring at odd byte offsets
    ///    following single-byte separators.
    /// 2. %NL; delimiter matching recognizes Unicode Next Line (0xC285) and Line Separator (0xE280A8).
    #[test]
    fn test_text_entities_utf16_and_nl_delimiters() {
        let path =
            if std::path::Path::new("tests/daffodil/section06/entities/Entities.tdml").exists() {
                std::path::Path::new("tests/daffodil/section06/entities/Entities.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section06/entities/Entities.tdml",
                )
            };
        let content = std::fs::read_to_string(path).expect("Failed to read Entities.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&content).expect("Failed to parse TDML");
        suite
            .test_cases
            .retain(|tc| tc.name == "text_entities_6_03b");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1);
    }

    /// Regression test for DFDL §14.3.1 (hidden group references) and DFDL §16.1.3 (`occursCountKind="parsed"`).
    ///
    /// Validates that:
    /// 1. Scalar elements (minOccurs=1, maxOccurs=1) under `occursCountKind="parsed"` require at least
    ///    1 occurrence to succeed and do not prematurely succeed with 0 occurrences upon parse failure.
    /// 2. Choice branches containing scalar elements properly fail over to alternate branches when the
    ///    first branch fails to match input data.
    /// 3. Hidden and visible group references inside nested sequences correctly process infix separators.
    #[test]
    fn test_sequence_groups_nested_group_refs() {
        let path =
            if std::path::Path::new("tests/daffodil/section14/sequence_groups/SequenceGroup.tdml")
                .exists()
            {
                std::path::Path::new("tests/daffodil/section14/sequence_groups/SequenceGroup.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section14/sequence_groups/SequenceGroup.tdml",
                )
            };
        let content = std::fs::read_to_string(path).expect("Failed to read SequenceGroup.tdml");
        let suite = crate::tdml::TdmlTestSuite::parse_xml(&content).expect("Failed to parse TDML");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(
            report.failed, 0,
            "Failures in SequenceGroup.tdml: {:?}",
            report.failure_messages
        );
        assert_eq!(report.passed, 39);
    }

    /// Verifies standard-conforming fixes for Category 2.b (Unsupported Types/Formatters):
    /// 1. DFDL §13.7.1.4: Intra-digit whitespace rejection in numeric strings under lax and strict check policies.
    /// 2. XML Schema 1.0 §3.2.7 & DFDL §13.11.1: Rejection of prohibited `-00:00` and named timezone strings.
    /// 3. DFDL §5.2.1: Document-level `dfdl:format` default property inheritance for simple types across inclusions (`dfdlx:repType`).
    /// 4. DFDL §13.2.1 & DFDL Extensions: Bit-aligned representation types bypass mandatory text alignment.
    #[test]
    fn test_unsupported_types_and_formatters_conformance_suite() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::path::Path;

        // 1. Verify SimpleTypes.tdml whitespace and implicit datetime pattern fail cases
        let st_path = if Path::new("tests/daffodil/section05/simple_types/SimpleTypes.tdml")
            .exists()
        {
            Path::new("tests/daffodil/section05/simple_types/SimpleTypes.tdml")
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml")
        };
        let st_content = std::fs::read_to_string(st_path).expect("Failed to read SimpleTypes.tdml");
        let mut st_suite =
            TdmlTestSuite::parse_xml(&st_content).expect("Failed to parse SimpleTypes.tdml");
        let target_st_tests = [
            "whiteSpaceDuringValidInt",
            "whiteSpaceDuringValidShort",
            "whiteSpaceDuringValidByte",
            "whiteSpaceDuringValidLong",
            "whiteSpaceDuringValidUnsignedInt",
            "whiteSpaceDuringValidUnsignedShort",
            "whiteSpaceDuringValidUnsignedByte",
            "whiteSpaceDuringValidUnsignedLong",
            "dateTimeImplicitPatternFail2",
            "dateTimeImplicitPatternFail4",
        ];
        st_suite
            .test_cases
            .retain(|tc| target_st_tests.contains(&tc.name.as_str()));
        let st_report = TdmlRunner::run_suite_with_base_dir(&st_suite, "", st_path.parent());
        assert_eq!(
            st_report.failed, 0,
            "Failures in SimpleTypes.tdml: {:?}",
            st_report.failure_messages
        );
        assert_eq!(st_report.passed, target_st_tests.len());

        // 2. Verify repType.tdml cross-namespace schema inclusion format inheritance
        let rep_path = if Path::new("tests/daffodil/extensions/repType/repType.tdml").exists() {
            Path::new("tests/daffodil/extensions/repType/repType.tdml")
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/extensions/repType/repType.tdml")
        };
        let rep_content = std::fs::read_to_string(rep_path).expect("Failed to read repType.tdml");
        let mut rep_suite =
            TdmlTestSuite::parse_xml(&rep_content).expect("Failed to parse repType.tdml");
        rep_suite
            .test_cases
            .retain(|tc| tc.name == "repType_different_namespaces_01");
        let rep_report = TdmlRunner::run_suite_with_base_dir(&rep_suite, "", rep_path.parent());
        assert_eq!(
            rep_report.failed, 0,
            "Failures in repType.tdml: {:?}",
            rep_report.failure_messages
        );
        assert_eq!(rep_report.passed, 1);

        // 3. Verify enums.tdml bit-aligned representation types
        let enum_path = if Path::new("tests/daffodil/extensions/enum/enums.tdml").exists() {
            Path::new("tests/daffodil/extensions/enum/enums.tdml")
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/extensions/enum/enums.tdml")
        };
        let enum_content = std::fs::read_to_string(enum_path).expect("Failed to read enums.tdml");
        let mut enum_suite =
            TdmlTestSuite::parse_xml(&enum_content).expect("Failed to parse enums.tdml");
        enum_suite
            .test_cases
            .retain(|tc| tc.name == "repTypeAlignment");
        let enum_report = TdmlRunner::run_suite_with_base_dir(&enum_suite, "", enum_path.parent());
        assert_eq!(
            enum_report.failed, 0,
            "Failures in enums.tdml: {:?}",
            enum_report.failure_messages
        );
        assert_eq!(enum_report.passed, 1);
    }

    /// Verify alignment and leadingSkip for 7-bit packed ASCII elements.
    /// Verify DFDL §12.1 framing grammar: `LeadingAlignment = LeadingSkip AlignmentFill`.
    ///
    /// Tests `alignmentPacked7BitASCII_04` where `dfdl:alignmentUnits="bits"`,
    /// `dfdl:alignment="2"`, and `dfdl:leadingSkip="1"`.
    /// Per DFDL v1.0 §12.1, LeadingSkip skips 1 bit first, then AlignmentFill
    /// pads 1 bit to reach the 2-bit boundary, perfectly consuming the 2-bit framing
    /// prefix before decoding the two 7-bit characters (total 16 bits).
    #[test]
    fn test_framing_leading_skip_and_alignment() {
        let path = if std::path::Path::new(
            "tests/daffodil/section11/content_framing_properties/ContentFramingProps.tdml",
        )
        .exists()
        {
            std::path::Path::new(
                "tests/daffodil/section11/content_framing_properties/ContentFramingProps.tdml",
            )
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section11/content_framing_properties/ContentFramingProps.tdml")
        };
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read ContentFramingProps.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite
            .test_cases
            .retain(|tc| tc.name == "alignmentPacked7BitASCII_04");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1);
    }

    /// Verify DFDL-2262: separator suppression under occursCountKind="expression".
    ///
    /// Per DFDL v1.0 §14.2 and §16.1.4, when `occursCountKind="expression"`,
    /// the number of occurrences is fixed by expression evaluation. Empty occurrences
    /// and their separators must never be suppressed as trailing.
    #[test]
    fn test_dfdl_2262() {
        let path =
            if std::path::Path::new("tests/daffodil/usertests/UserSubmittedTests.tdml").exists() {
                std::path::Path::new("tests/daffodil/usertests/UserSubmittedTests.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/usertests/UserSubmittedTests.tdml",
                )
            };
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read UserSubmittedTests.tdml");
        let suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[USER SUBMITTED FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 8);
    }

    /// Verify nadaParser test case from SequenceGroup.tdml.
    ///
    /// Tests that an empty sequence inside an explicit-length complex element
    /// (length=0) parses cleanly without error into an empty infoset item.
    #[test]
    fn test_nada_parser() {
        let path =
            if std::path::Path::new("tests/daffodil/section14/sequence_groups/SequenceGroup.tdml")
                .exists()
            {
                std::path::Path::new("tests/daffodil/section14/sequence_groups/SequenceGroup.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section14/sequence_groups/SequenceGroup.tdml",
                )
            };
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read SequenceGroup.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| tc.name == "nadaParser");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[NADA PARSER FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1);
    }

    /// Verify SequenceGroupInitiatedContent suite from section 14 sequence groups.
    ///
    /// Validates that sequence groups with `dfdl:initiatedContent="yes"` correctly
    /// discriminate element occurrences when their initiator matches, and that failed
    /// assertions or parse errors cause the element and sequence to fail without backtracking.
    #[test]
    fn test_sequence_group_initiated_content() {
        let path = if std::path::Path::new(
            "tests/daffodil/section14/sequence_groups/SequenceGroupInitiatedContent.tdml",
        )
        .exists()
        {
            std::path::Path::new(
                "tests/daffodil/section14/sequence_groups/SequenceGroupInitiatedContent.tdml",
            )
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section14/sequence_groups/SequenceGroupInitiatedContent.tdml")
        };
        let tdml_content = std::fs::read_to_string(path)
            .expect("Failed to read SequenceGroupInitiatedContent.tdml");
        let suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[SEQ DISC FAILURE] {}", msg);
        }
        eprintln!(
            "[SEQ DISC TOTAL] passed={}, failed={}",
            report.passed, report.failed
        );
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
    }

    /// Verify ChoiceGroupInitiatedContent suite from section 15 choice groups.
    ///
    /// Validates that choice groups with `dfdl:initiatedContent="yes"` correctly
    /// discriminate the choice when an alternative or array occurrence initiator matches,
    /// and that failed alternatives do not backtrack across discriminated choices.
    #[test]
    fn test_choice_group_initiated_content() {
        let path = if std::path::Path::new(
            "tests/daffodil/section15/choice_groups/ChoiceGroupInitiatedContent.tdml",
        )
        .exists()
        {
            std::path::Path::new(
                "tests/daffodil/section15/choice_groups/ChoiceGroupInitiatedContent.tdml",
            )
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section15/choice_groups/ChoiceGroupInitiatedContent.tdml")
        };
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read ChoiceGroupInitiatedContent.tdml");
        let suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[CHOICE INIT FAILURE] {}", msg);
        }
        eprintln!(
            "[CHOICE INIT TOTAL] passed={}, failed={}",
            report.passed, report.failed
        );
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
    }

    /// Verify hexBinaryLengthKindPattern01 from PatternTests.tdml.
    ///
    /// Validates lengthKind="pattern" on xs:hexBinary elements using regex patterns
    /// scanned over binary data interpreted under the element's encoding (e.g. ISO-8859-1).
    #[test]
    fn test_hex_binary_length_kind_pattern_01() {
        let path = if std::path::Path::new("tests/daffodil/section12/lengthKind/PatternTests.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section12/lengthKind/PatternTests.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section12/lengthKind/PatternTests.tdml",
            )
        };
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read PatternTests.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite
            .test_cases
            .retain(|tc| tc.name == "hexBinaryLengthKindPattern01");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[HEX PATTERN FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1);
    }

    /// Verify pl_text_string_txt_chars_padding from PrefixedTests.tdml.
    ///
    /// Tests that prefixed length elements whose prefixLengthType specifies padded text numbers
    /// (e.g. dfdl:textNumberPadCharacter="X") strip pad characters and correctly decode the prefix length.
    #[test]
    fn test_pl_text_string_txt_chars_padding() {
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
            .retain(|tc| tc.name == "pl_text_string_txt_chars_padding");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[PREFIX PADDING FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1);
    }

    /// Run full PrefixedTests.tdml suite to verify all prefixed length features.
    #[test]
    fn test_prefixed_tests_suite() {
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
        let suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[PREFIXED SUITE FAILURE] {}", msg);
        }
        eprintln!(
            "[PREFIXED SUITE TOTAL] passed={}, failed={}",
            report.passed, report.failed
        );
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
    }

    /// Verifies DFDL §16.1.4 conformance: when `dfdl:occursCountKind="parsed"`, the element
    /// is parsed dynamically until a processing error occurs.
    ///
    /// Consequently, the element behaves as a dynamic array regardless of whether XSD
    /// `maxOccurs` is 1 or unbounded, permitting 1-based indexing in DPath expressions
    /// such as `/ex:e1/ex:password[1]`.
    ///
    /// This test runs the `hiddenDataExpression` and `hiddenDataExpression2` test cases from
    /// `expressions.tdml`, asserting that both parse successfully with 0 failures.
    #[test]
    fn test_hidden_data_expression_parsed_occurs() {
        // Locate expressions.tdml in tests/daffodil or crates/dfdl-tests/tests/daffodil
        let path =
            if std::path::Path::new("tests/daffodil/section23/dfdl_expressions/expressions.tdml")
                .exists()
            {
                std::path::Path::new("tests/daffodil/section23/dfdl_expressions/expressions.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml",
                )
            };
        // Load the TDML suite content
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read expressions.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Filter suite to run only hiddenDataExpression and hiddenDataExpression2
        suite
            .test_cases
            .retain(|tc| tc.name == "hiddenDataExpression" || tc.name == "hiddenDataExpression2");
        // Execute the filtered test cases against the DFDL processor
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Verify both test cases executed and passed with zero failures
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 2);
    }

    /// Verifies DFDL §3.3 conformance: `xs:appinfo` elements without a valid DFDL source
    /// attribute (`http://www.ogf.org/dfdl/` or `http://www.ogf.org/dfdl/dfdl-1.0/`) must NOT
    /// have their contents interpreted as DFDL annotations.
    ///
    /// When an `xs:appinfo` annotation has no source attribute (or a non-DFDL source URI like
    /// Schematron), its inner elements (such as `dfdl:discriminator` or non-DFDL markers) are
    /// ignored by the DFDL processor, preventing unwarranted discriminator or parse failures.
    ///
    /// This test executes `missing_appinfo_source` and `missing_appinfo_source_nondfdl` from
    /// `SchemaDefinitionErrors.tdml`, ensuring that schema warnings are appropriately captured
    /// and that the payloads parse cleanly.
    #[test]
    fn test_missing_appinfo_source() {
        // Locate SchemaDefinitionErrors.tdml across potential test roots
        let path = if std::path::Path::new(
            "tests/daffodil/section02/schema_definition_errors/SchemaDefinitionErrors.tdml",
        )
        .exists()
        {
            std::path::Path::new(
                "tests/daffodil/section02/schema_definition_errors/SchemaDefinitionErrors.tdml",
            )
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section02/schema_definition_errors/SchemaDefinitionErrors.tdml")
        };
        // Read TDML XML content from disk
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read SchemaDefinitionErrors.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain only missing_appinfo_source test cases
        suite
            .test_cases
            .retain(|tc| tc.name.starts_with("missing_appinfo_source"));
        // Execute suite with base directory
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert all test cases pass with zero failures
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 2);
    }

    #[test]
    fn test_delims_ignorecase_02() {
        // Locate DelimiterProperties.tdml
        let path = if std::path::Path::new(
            "tests/daffodil/section12/delimiter_properties/DelimiterProperties.tdml",
        )
        .exists()
        {
            std::path::Path::new(
                "tests/daffodil/section12/delimiter_properties/DelimiterProperties.tdml",
            )
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section12/delimiter_properties/DelimiterProperties.tdml")
        };
        // Read TDML XML content from disk
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read DelimiterProperties.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain only delims_ignorecase_02
        suite
            .test_cases
            .retain(|tc| tc.name == "delims_ignorecase_02");
        // Execute suite with base directory
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        println!("Failure messages: {:?}", report.failure_messages);
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
    }

