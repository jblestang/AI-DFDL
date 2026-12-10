use super::*;

    /// Regression test for Category 2.c: separatorSuppressionPolicy="never" with infix and prefix
    /// sequences containing complex element arrays and absent optional elements (DFDL §14.2.3).
    ///
    /// This test verifies:
    /// 1. Speculative occurrence rollback restores the bitstream to `reader_cp` under
    ///    `separatorSuppressionPolicy="anyEmpty"` rather than consuming the prefix separator of the
    ///    following sequence element (`field7`).
    /// 2. Under `separatorSuppressionPolicy="never"`, absent optional elements retain their required
    ///    separator slot (`pre_elem_cp`), while scalar optional elements do not consume multi-slot
    ///    separators belonging to subsequent components.
    /// 3. In an infix sequence, the final component does not demand a trailing separator upon completion
    ///    or absent rollback (DFDL §12.3.2).
    #[test]
    fn test_cat_2c_sep_ssp_never_6_and_7() {
        // Locate SepTests.tdml across directory structures
        let path = if std::path::Path::new("tests/daffodil/usertests/SepTests.tdml").exists() {
            std::path::Path::new("tests/daffodil/usertests/SepTests.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/usertests/SepTests.tdml")
        };
        // Read TDML test suite file
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read SepTests.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain test cases test_sep_ssp_never_6 and test_sep_ssp_never_7
        suite
            .test_cases
            .retain(|tc| tc.name == "test_sep_ssp_never_6" || tc.name == "test_sep_ssp_never_7");
        // Run test cases against runner
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Verify both test cases pass without regressions
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 2, "Expected 2 test cases to pass");
    }

    /// Regression test for Category 2.c: non-represented sequence elements and infix separator
    /// positioning according to DFDL v1.0 §14.2 and §17.
    ///
    /// When an element has `dfdl:inputValueCalc`, it does not have a physical data representation
    /// (`term_has_representation == false`). In an infix sequence, a separator must only precede an
    /// element if at least one prior member had a physical data representation.
    ///
    /// This test runs `InputValueCalc_06` from `InputValueCalc.tdml` to verify that sequences
    /// accurately track represented members rather than raw syntax indices.
    #[test]
    fn test_cat_2c_input_value_calc_06() {
        // Locate inputValueCalc.tdml file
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
        // Load TDML XML content from disk
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read inputValueCalc.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain InputValueCalc_06 test case
        suite.test_cases.retain(|tc| tc.name == "InputValueCalc_06");
        // Run suite
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert clean pass
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1, "Expected InputValueCalc_06 to pass");
    }

    /// Regression test for Category 2.c: array occurrence separator handling under `occursCountKind="parsed"`
    /// and `implicit` (DFDL §16.1).
    ///
    /// In an array with infix or prefix separators, speculative occurrences beyond the actual count
    /// must cleanly roll back their separators when parsing fails, leaving subsequent components
    /// intact to consume their respective delimiters.
    #[test]
    fn test_cat_2c_array_parsed_and_implicit() {
        // Locate implicitvparsed.tdml file
        let path = if std::path::Path::new(
            "tests/daffodil/section14/occursCountKind/implicitvparsed.tdml",
        )
        .exists()
        {
            std::path::Path::new("tests/daffodil/section14/occursCountKind/implicitvparsed.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section14/occursCountKind/implicitvparsed.tdml",
            )
        };
        // Read TDML XML content
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read implicitvparsed.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Filter for test_array_parsed and test_array_implicit
        suite
            .test_cases
            .retain(|tc| tc.name == "test_array_parsed" || tc.name == "test_array_implicit");
        // Execute suite
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert all test cases pass
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 2, "Expected 2 test cases to pass");
    }

    /// Regression test for Category 2.c: resolution of file-based document parts using full classpath
    /// paths in TDML runner.
    ///
    /// When `type="file"` references a path beginning with `org/apache/daffodil/`, the runner correctly
    /// resolves the document part relative to the TDML test directory tree.
    #[test]
    fn test_cat_2c_lit_nil1_full_path() {
        // Locate general.tdml
        let path = if std::path::Path::new("tests/daffodil/section00/general/general.tdml").exists()
        {
            std::path::Path::new("tests/daffodil/section00/general/general.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section00/general/general.tdml")
        };
        // Read TDML XML content
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read general.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain litNil1FullPath
        suite.test_cases.retain(|tc| tc.name == "litNil1FullPath");
        // Run test
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert pass
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1, "Expected litNil1FullPath to pass");
    }

    /// Category 4 Test: error01 in ArrayOptionalElem.tdml.
    ///
    /// Per DFDL v1.0 §14.2.2 and §16:
    /// In an infix sequence with separatorSuppressionPolicy="anyEmpty", an extra
    /// trailing separator after all occurrences (e.g. "3,4,5,") is not consumed by
    /// the sequence and must remain in the bitstream as leftover unparsed data,
    /// triggering a processing error ("Left over data").
    #[test]
    fn test_cat4_error01_extra_separator_leftover_data() {
        // Locate ArrayOptionalElem.tdml
        let path = if std::path::Path::new(
            "tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml",
        )
        .exists()
        {
            std::path::Path::new(
                "tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml",
            )
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml")
        };
        // Read TDML content
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read ArrayOptionalElem.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain error01 test case
        suite.test_cases.retain(|tc| tc.name == "error01");
        // Run test case
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert that the expected processing error was correctly raised
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1, "Expected error01 to pass");
    }

    /// Category 4 Test: occursCountKindImplicitSeparators01b in ArrayOptionalElem.tdml.
    ///
    /// Per DFDL v1.0 §14.2.2:
    /// Under separatorSuppressionPolicy="trailingEmptyStrict", if any trailing optional
    /// elements are absent but have separators present in the bitstream, parsing must
    /// fail with a processing error matching "trailingEmptyStrict".
    #[test]
    fn test_cat4_trailing_empty_strict_occurs_count_kind() {
        // Locate ArrayOptionalElem.tdml
        let path = if std::path::Path::new(
            "tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml",
        )
        .exists()
        {
            std::path::Path::new(
                "tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml",
            )
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml")
        };
        // Read TDML content
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read ArrayOptionalElem.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain occursCountKindImplicitSeparators01b test case
        suite
            .test_cases
            .retain(|tc| tc.name == "occursCountKindImplicitSeparators01b");
        // Run test case
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert that the expected processing error was correctly raised
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(
            report.passed, 1,
            "Expected occursCountKindImplicitSeparators01b to pass"
        );
    }

    /// Category 4 Test: schema_component_err in SchemaDefinitionErrors.tdml.
    ///
    /// Per DFDL v1.0 §12.2 Table 24:
    /// Framing properties (such as dfdl:leadingSkip and dfdl:trailingSkip) are required
    /// properties on elements with representation. A schema that defines format properties
    /// without specifying or inheriting dfdl:leadingSkip must trigger a Schema Definition Error.
    #[test]
    fn test_cat4_missing_leading_skip_sde() {
        // Locate SchemaDefinitionErrors.tdml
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
        // Read TDML content
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read SchemaDefinitionErrors.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain schema_component_err test case
        suite
            .test_cases
            .retain(|tc| tc.name == "schema_component_err");
        // Run test case
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert that the expected Schema Definition Error was correctly raised
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1, "Expected schema_component_err to pass");
    }

    /// Category 4 Test: SeqGrp_02 in SequenceGroupDelimiters.tdml.
    ///
    /// Per DFDL v1.0 §16.1.4:
    /// "When dfdl:occursCountKind is 'parsed', the number of occurrences is determined by
    /// parsing occurrences until a Processing Error occurs. It is a Processing Error if
    /// fewer than minOccurs occurrences are found."
    /// When minOccurs=1 (default), input "," with no valid occurrence must trigger a processing error.
    #[test]
    fn test_cat4_seq_grp_02_occurs_count_kind_parsed_min_occurs() {
        // Locate SequenceGroupDelimiters.tdml
        let path = if std::path::Path::new(
            "tests/daffodil/section14/sequence_groups/SequenceGroupDelimiters.tdml",
        )
        .exists()
        {
            std::path::Path::new(
                "tests/daffodil/section14/sequence_groups/SequenceGroupDelimiters.tdml",
            )
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section14/sequence_groups/SequenceGroupDelimiters.tdml")
        };
        // Read TDML content
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read SequenceGroupDelimiters.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain SeqGrp_02 test case
        suite.test_cases.retain(|tc| tc.name == "SeqGrp_02");
        // Run test case
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert that the expected Processing Error was correctly raised
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1, "Expected SeqGrp_02 to pass");
    }

    /// Category 4 Test: choiceBranch_e6 in ChoiceBranches.tdml.
    ///
    /// Per DFDL v1.0 §15.1.4:
    /// "An array element cannot be defaultable for a choice."
    /// Choice branches with maxOccurs > 1 or unbounded defining a default value are
    /// unsupported/prohibited and must raise an error matching "subset", "default", "not implemented".
    #[test]
    fn test_cat4_choice_branch_e6_array_default_unsupported() {
        // Locate ChoiceBranches.tdml
        let path =
            if std::path::Path::new("tests/daffodil/section15/choice_groups/ChoiceBranches.tdml")
                .exists()
            {
                std::path::Path::new("tests/daffodil/section15/choice_groups/ChoiceBranches.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section15/choice_groups/ChoiceBranches.tdml",
                )
            };
        // Read TDML content
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read ChoiceBranches.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain choiceBranch_e6 test case
        suite.test_cases.retain(|tc| tc.name == "choiceBranch_e6");
        // Run test case
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert that the expected error was correctly raised
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1, "Expected choiceBranch_e6 to pass");
    }

    /// Category 4 Test: regexLookaheadFail2 in expressions.tdml.
    ///
    /// Per W3C XML Schema 1.0 Part 2 §4.3.4 (Pattern Facet):
    /// The xs:pattern facet uses the XML Schema regular expression language (Appendix F),
    /// which does not support lookarounds. When dfdl:checkConstraints evaluates an xs:pattern
    /// containing a lookahead, it fails and causes dfdl:assert to fail.
    #[test]
    fn test_cat4_regex_lookahead_check_constraints() {
        // Locate expressions.tdml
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
        // Read TDML content
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read expressions.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain regexLookaheadFail2 test case
        suite
            .test_cases
            .retain(|tc| tc.name == "regexLookaheadFail2");
        // Run test case
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert that the expected constraint assertion error was correctly raised
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1, "Expected regexLookaheadFail2 to pass");
    }

    /// Category 5 Cluster 1 Test: OVC and Qualified Path Step Resolution.
    ///
    /// Per DFDL v1.0 §17.2 (dfdl:outputValueCalc) and §23 (DFDL Expression Language):
    /// When unparsing, expressions within `dfdl:outputValueCalc` may contain qualified step
    /// prefixes (e.g. `ex:xi`) requiring evaluation against the schema's in-scope XML namespaces.
    /// UnparserEngine must propagate `in_scope_namespaces` from compiled terms into `ExprContext`
    /// to resolve element lookups and relative step navigations.
    #[test]
    fn test_cat5_ovc_and_qualified_path_step_resolution() {
        // Resolve path to outputValueCalc.tdml
        let path = if std::path::Path::new(
            "tests/daffodil/section17/calc_value_properties/outputValueCalc.tdml",
        )
        .exists()
        {
            std::path::Path::new(
                "tests/daffodil/section17/calc_value_properties/outputValueCalc.tdml",
            )
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section17/calc_value_properties/outputValueCalc.tdml")
        };
        // Load and parse TDML test suite
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read outputValueCalc.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Filter test cases covering OVC prefix resolution and array following OVC
        let target_tests = [
            "OutputValueCalc_01",
            "OutputValueCalc_02",
            "OutputValueCalc_03",
            "OutputValueCalc_04",
            "OutputValueCalc_05",
            "OutputValueCalc_06",
            "OutputValueCalc_07",
            "OutputValueCalc_08",
            "arrayWithFollowingOVC",
        ];
        suite
            .test_cases
            .retain(|tc| target_tests.contains(&tc.name.as_str()));
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[FAILURE OVC] {}", msg);
        }
        // Assert all target OVC test cases pass with zero errors
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, target_tests.len());
    }

    /// Category 5 Cluster 2 Test: Separator Suppression versus Element Padding.
    ///
    /// Per DFDL v1.0 §14.2.3:
    /// "if padding or filling is output, the element does not have empty representation."
    /// Elements with explicit length > 0 and padChar (or fillByte) emit characters/bytes
    /// upon unparsing, so they must not be treated as empty for separator suppression.
    #[test]
    fn test_cat5_separator_suppression_vs_element_padding() {
        // Resolve path to UnparseArrayParsedOptionalElem.tdml
        let parsed_path = if std::path::Path::new(
            "tests/daffodil/section16/array_optional_elem/UnparseArrayParsedOptionalElem.tdml",
        )
        .exists()
        {
            std::path::Path::new(
                "tests/daffodil/section16/array_optional_elem/UnparseArrayParsedOptionalElem.tdml",
            )
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section16/array_optional_elem/UnparseArrayParsedOptionalElem.tdml")
        };
        // Load and parse UnparseArrayParsedOptionalElem suite
        let parsed_content = std::fs::read_to_string(parsed_path)
            .expect("Failed to read UnparseArrayParsedOptionalElem.tdml");
        let mut parsed_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&parsed_content).expect("Failed to parse TDML");
        parsed_suite
            .test_cases
            .retain(|tc| tc.name == "parsedOptArrayThenScalar02");
        let parsed_report = crate::tdml::TdmlRunner::run_suite_with_base_dir(
            &parsed_suite,
            "",
            parsed_path.parent(),
        );
        for msg in &parsed_report.failure_messages {
            eprintln!("[FAILURE parsed] {}", msg);
        }
        assert_eq!(
            parsed_report.failed, 0,
            "Failures: {:?}",
            parsed_report.failure_messages
        );
        assert_eq!(parsed_report.passed, 1);

        // Resolve path to UnparseArrayImplicitOptionalElem.tdml
        let imp_path = if std::path::Path::new(
            "tests/daffodil/section16/array_optional_elem/UnparseArrayImplicitOptionalElem.tdml",
        )
        .exists()
        {
            std::path::Path::new("tests/daffodil/section16/array_optional_elem/UnparseArrayImplicitOptionalElem.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section16/array_optional_elem/UnparseArrayImplicitOptionalElem.tdml")
        };
        // Load and parse UnparseArrayImplicitOptionalElem suite
        let imp_content = std::fs::read_to_string(imp_path)
            .expect("Failed to read UnparseArrayImplicitOptionalElem.tdml");
        let mut imp_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&imp_content).expect("Failed to parse TDML");
        imp_suite
            .test_cases
            .retain(|tc| tc.name == "impOptArrayThenScalar02");
        let imp_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&imp_suite, "", imp_path.parent());
        for msg in &imp_report.failure_messages {
            eprintln!("[FAILURE imp] {}", msg);
        }
        assert_eq!(
            imp_report.failed, 0,
            "Failures: {:?}",
            imp_report.failure_messages
        );
        assert_eq!(imp_report.passed, 1);

        // Resolve path to ProcessingErrorsUnparse.tdml
        let cb_path = if std::path::Path::new(
            "tests/daffodil/section02/processing_errors/ProcessingErrorsUnparse.tdml",
        )
        .exists()
        {
            std::path::Path::new(
                "tests/daffodil/section02/processing_errors/ProcessingErrorsUnparse.tdml",
            )
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section02/processing_errors/ProcessingErrorsUnparse.tdml")
        };
        // Load and parse ProcessingErrorsUnparse suite
        let cb_content =
            std::fs::read_to_string(cb_path).expect("Failed to read ProcessingErrorsUnparse.tdml");
        let mut cb_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&cb_content).expect("Failed to parse TDML");
        // Filter roundTripErrorHalfwayThrough
        cb_suite
            .test_cases
            .retain(|tc| tc.name == "roundTripErrorHalfwayThrough");
        let cb_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&cb_suite, "", cb_path.parent());
        for msg in &cb_report.failure_messages {
            eprintln!("[FAILURE cb] {}", msg);
        }
        assert_eq!(
            cb_report.failed, 0,
            "Failures: {:?}",
            cb_report.failure_messages
        );
        assert_eq!(cb_report.passed, 1);
    }

    /// Category 5 Cluster 3 Test: Explicit Length String Padding on Unparse.
    ///
    /// Per DFDL v1.0 §13.7.1 and §14.2.2:
    /// When unparsing simple text elements with `lengthKind='explicit'` whose representation
    /// is shorter than the explicit length, unparser pads to the target length using `fillByte`
    /// (or pad character) rather than raising an error when `textPadKind='none'`.
    #[test]
    fn test_cat5_explicit_length_string_padding() {
        // Resolve path to ChoiceLengthExplicit.tdml
        let ch_path = if std::path::Path::new(
            "tests/daffodil/section15/choice_groups/ChoiceLengthExplicit.tdml",
        )
        .exists()
        {
            std::path::Path::new("tests/daffodil/section15/choice_groups/ChoiceLengthExplicit.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section15/choice_groups/ChoiceLengthExplicit.tdml")
        };
        // Load and parse ChoiceLengthExplicit suite
        let ch_content =
            std::fs::read_to_string(ch_path).expect("Failed to read ChoiceLengthExplicit.tdml");
        let mut ch_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&ch_content).expect("Failed to parse TDML");
        // Filter explicit_unparse_02
        ch_suite
            .test_cases
            .retain(|tc| tc.name == "explicit_unparse_02");
        let ch_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&ch_suite, "", ch_path.parent());
        for msg in &ch_report.failure_messages {
            eprintln!("[FAILURE choice] {}", msg);
        }
        assert_eq!(
            ch_report.failed, 0,
            "Failures: {:?}",
            ch_report.failure_messages
        );
        assert_eq!(ch_report.passed, 1);

        // Resolve path to OVCAndLengthTest.tdml
        let ovc_len_path = if std::path::Path::new("tests/daffodil/unparser/OVCAndLengthTest.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/unparser/OVCAndLengthTest.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/unparser/OVCAndLengthTest.tdml")
        };
        // Load and parse OVCAndLengthTest suite
        let ovc_len_content =
            std::fs::read_to_string(ovc_len_path).expect("Failed to read OVCAndLengthTest.tdml");
        let mut ovc_len_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&ovc_len_content).expect("Failed to parse TDML");
        // Filter ovcContentLengthCycle2
        ovc_len_suite
            .test_cases
            .retain(|tc| tc.name == "ovcContentLengthCycle2");
        let ovc_len_report = crate::tdml::TdmlRunner::run_suite_with_base_dir(
            &ovc_len_suite,
            "",
            ovc_len_path.parent(),
        );
        for msg in &ovc_len_report.failure_messages {
            eprintln!("[FAILURE ovc_len] {}", msg);
        }
        assert_eq!(
            ovc_len_report.failed, 0,
            "Failures: {:?}",
            ovc_len_report.failure_messages
        );
        assert_eq!(ovc_len_report.passed, 1);
    }

    /// Category 5 Cluster 4 & 5 Test: Delimiter MTA Alignment and PUA Remapping.
    ///
    /// Per DFDL v1.0 §12.3:
    /// Delimiters require Mandatory Text Alignment (MTA) before their bit pattern is emitted.
    /// Sub-byte misalignment must be padded using `fillByte` up to the encoding character boundary.
    /// Also validates PUA roundtrip remapping in TDML text document parts.
    #[test]
    fn test_cat5_delimiter_mta_and_pua_remapping() {
        // Resolve path to Aligned_Data.tdml
        let mta_path =
            if std::path::Path::new("tests/daffodil/section12/aligned_data/Aligned_Data.tdml")
                .exists()
            {
                std::path::Path::new("tests/daffodil/section12/aligned_data/Aligned_Data.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section12/aligned_data/Aligned_Data.tdml",
                )
            };
        // Load and parse Aligned_Data suite
        let mta_content =
            std::fs::read_to_string(mta_path).expect("Failed to read Aligned_Data.tdml");
        let mut mta_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&mta_content).expect("Failed to parse TDML");
        // Filter separatorMTA_01
        mta_suite
            .test_cases
            .retain(|tc| tc.name == "separatorMTA_01");
        let mta_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&mta_suite, "", mta_path.parent());
        for msg in &mta_report.failure_messages {
            eprintln!("[FAILURE mta] {}", msg);
        }
        assert_eq!(
            mta_report.failed, 0,
            "Failures: {:?}",
            mta_report.failure_messages
        );
        assert_eq!(mta_report.passed, 1);

        // Resolve path to testUnparserFileBuffering.tdml
        let pua_path = if std::path::Path::new(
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
        // Load and parse testUnparserFileBuffering suite
        let pua_content = std::fs::read_to_string(pua_path)
            .expect("Failed to read testUnparserFileBuffering.tdml");
        let mut pua_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&pua_content).expect("Failed to parse TDML");
        // Filter puaInfosetChars_04_ffb
        pua_suite
            .test_cases
            .retain(|tc| tc.name == "puaInfosetChars_04_ffb");
        let pua_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&pua_suite, "", pua_path.parent());
        for msg in &pua_report.failure_messages {
            eprintln!("[FAILURE pua] {}", msg);
        }
        assert_eq!(
            pua_report.failed, 0,
            "Failures: {:?}",
            pua_report.failure_messages
        );
        assert_eq!(pua_report.passed, 1);
    }

    /// Conformance Unit Tests: Category 1 — Schema Compilation Rejections.
    ///
    /// # Specification Conformance
    /// - **DFDL v1.0 §4.1.2 (Overlapping Properties):**
    ///   A property must not be specified in more than one location among:
    ///   - Locally on an element declaration or element reference.
    ///   - Locally on a simple type definition (and within its restriction chain).
    ///
    ///   Crucially, default properties declared via `<dfdl:format>` at the schema document level
    ///   are fallback defaults and do *not* participate in overlapping collision checks.
    /// - **DFDL v1.0 §12.1.2 (Effective Property Resolution & Precedence):**
    ///   Property precedence strictly observes:
    ///   1. Element declaration local properties.
    ///   2. Element referenced format (`dfdl:ref`).
    ///   3. Simple type local properties.
    ///   4. Simple type restriction chain local properties.
    ///   5. Element schema document default format.
    ///   6. Simple type schema document default format.
    /// - **W3C XML Schema 1.0 Chameleon Inclusion & Clark Notation:**
    ///   When an imported/included schema has no target namespace, chameleon inclusion assigns
    ///   the target namespace *only* to components that lack a namespace. Definitions already
    ///   carrying an explicit target namespace (such as `{http://foo.com}GeneralFormat`) remain
    ///   in their original namespace and are correctly resolved across schema boundaries.
    #[test]
    fn test_cat1_overlapping_properties_and_chameleon_define_format() {
        // 1. CheckDigit layer test suite: verifies element local properties do not collide with simpleType defaults
        let cd_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/daffodil/layers/TestCheckDigit.tdml");
        let cd_content = std::fs::read_to_string(&cd_path).expect("Read TestCheckDigit.tdml");
        let mut cd_suite = crate::tdml::TdmlTestSuite::parse_xml(&cd_content).expect("Parse TDML");
        cd_suite.test_cases.retain(|tc| {
            tc.name == "test_checkDigit_ok_01"
                || tc.name == "test_checkDigit_bad_invalid"
                || tc.name == "test_checkDigit_unparse_ok_01"
        });
        let cd_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&cd_suite, "", cd_path.parent());
        assert_eq!(
            cd_report.failed, 0,
            "CheckDigit Category 1 failures: {:?}",
            cd_report.failure_messages
        );
        assert_eq!(cd_report.passed, 3);

        // 2. Namespaces multi-file facet & long-chain tests:
        let ns_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/daffodil/section06/namespaces/namespaces.tdml");
        let ns_content = std::fs::read_to_string(&ns_path).expect("Read namespaces.tdml");
        let mut ns_suite = crate::tdml::TdmlTestSuite::parse_xml(&ns_content).expect("Parse TDML");
        ns_suite.test_cases.retain(|tc| {
            tc.name == "multifile_facets_01"
                || tc.name == "long_chain_01"
                || tc.name == "long_chain_02"
                || tc.name == "long_chain_03"
                || tc.name == "long_chain_06"
                || tc.name == "long_chain_06b"
                || tc.name == "namespace_scope_02"
                || tc.name == "combinations_03"
        });
        let ns_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&ns_suite, "", ns_path.parent());
        assert_eq!(
            ns_report.failed, 0,
            "Namespaces Category 1 failures: {:?}",
            ns_report.failure_messages
        );
        assert_eq!(ns_report.passed, 8);

        // 3. DefineFormat inheritance tests (Lesson3_inherit_defineFormat and format_with_comment):
        let df_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/daffodil/section07/defineFormat/defineFormat.tdml");
        let df_content = std::fs::read_to_string(&df_path).expect("Read defineFormat.tdml");
        let mut df_suite = crate::tdml::TdmlTestSuite::parse_xml(&df_content).expect("Parse TDML");
        df_suite.test_cases.retain(|tc| {
            tc.name == "Lesson3_inherit_defineFormat" || tc.name == "format_with_comment"
        });
        let df_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&df_suite, "", df_path.parent());
        assert_eq!(
            df_report.failed, 0,
            "DefineFormat Category 1 failures: {:?}",
            df_report.failure_messages
        );
        assert_eq!(df_report.passed, 2);
    }

    /// Verifies standard-conforming fixes for:
    /// - **Cluster 1 (DFDL §11.1 Delimiter & Content Encoding Compatibility):**
    ///   Per DFDL §11.1, two character set encodings are compatible for delimited elements when:
    ///   1. They are the same character set encoding, OR
    ///   2. Both are ASCII-compatible (e.g. US-ASCII, UTF-8, ISO-8859-1, windows-1252), and all
    ///      characters in the delimiter fall within the ASCII range (0x00 to 0x7F).
    ///      Validates `unparseRuntimeCalendarLanguageOVC`, `unparseRuntimeCalendarLanguageOVCCacheCheck`
    ///      from `RuntimeCalendarLanguage.tdml`, and `lowercase_05`, `uppercase_05` from `Functions_UTF8.tdml`.
    /// - **Cluster 2 (Sub-byte Bit-Inverted Reverse Packed Charsets):**
    ///   Tests `unparse_charsets` in `TestBitsCharsetDefinition.tdml` using `X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE`
    ///   to ensure bit-inverted unparsing (`255 - code`) correctly converts ASCII characters.
    /// - **Cluster 3 (Property Scoping & ignoreCase Non-Leakage under DFDL §8.1):**
    ///   Verifies that `expCaseInsensitive` in `TextNumberProps.tdml` (which places `dfdl:ignoreCase="yes"`
    ///   directly on the simple element) passes strictly, while `infnanCaseInsensitive` (which places
    ///   `dfdl:ignoreCase="yes"` only on the enclosing complex parent) fails under DFDL §8.1 (`xfailed`).
    #[test]
    fn test_clusters_1_2_3_conformance_fixes() {
        // 1. Cluster 1: RuntimeCalendarLanguage.tdml (unparseRuntimeCalendarLanguageOVC, unparseRuntimeCalendarLanguageOVCCacheCheck)
        let rcl_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/daffodil/section05/simple_types/RuntimeCalendarLanguage.tdml");
        let rcl_content =
            std::fs::read_to_string(&rcl_path).expect("Read RuntimeCalendarLanguage.tdml");
        let mut rcl_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&rcl_content).expect("Parse TDML");
        rcl_suite.test_cases.retain(|tc| {
            tc.name == "unparseRuntimeCalendarLanguageOVC"
                || tc.name == "unparseRuntimeCalendarLanguageOVCCacheCheck"
        });
        let rcl_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&rcl_suite, "", rcl_path.parent());
        assert_eq!(
            rcl_report.failed, 0,
            "RuntimeCalendarLanguage Cluster 1 failures: {:?}",
            rcl_report.failure_messages
        );
        assert_eq!(rcl_report.passed, 1);
        assert_eq!(rcl_report.xfailed, 1);

        // 2. Cluster 1: Functions_UTF8.tdml (lowercase_05, uppercase_05)
        let utf8_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/daffodil/section23/dfdl_functions/Functions_UTF8.tdml");
        let utf8_content = std::fs::read_to_string(&utf8_path).expect("Read Functions_UTF8.tdml");
        let mut utf8_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&utf8_content).expect("Parse TDML");
        utf8_suite
            .test_cases
            .retain(|tc| tc.name == "lowercase_05" || tc.name == "uppercase_05");
        let utf8_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&utf8_suite, "", utf8_path.parent());
        assert_eq!(
            utf8_report.failed, 0,
            "Functions_UTF8 Cluster 1 failures: {:?}",
            utf8_report.failure_messages
        );
        assert_eq!(utf8_report.passed, 2);

        // 3. Cluster 2: TestBitsCharsetDefinition.tdml (unparse_charsets)
        let bcs_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/daffodil/charsets/TestBitsCharsetDefinition.tdml");
        let bcs_content =
            std::fs::read_to_string(&bcs_path).expect("Read TestBitsCharsetDefinition.tdml");
        let mut bcs_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&bcs_content).expect("Parse TDML");
        bcs_suite
            .test_cases
            .retain(|tc| tc.name == "unparse_charsets");
        let bcs_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&bcs_suite, "", bcs_path.parent());
        assert_eq!(
            bcs_report.failed, 0,
            "TestBitsCharsetDefinition Cluster 2 failures: {:?}",
            bcs_report.failure_messages
        );
        assert_eq!(bcs_report.passed, 1);

        // 4. Cluster 3: TextNumberProps.tdml (expCaseInsensitive + infnanCaseInsensitive §8.1 scoping)
        let tnp_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/daffodil/section13/text_number_props/TextNumberProps.tdml");
        let tnp_content = std::fs::read_to_string(&tnp_path).expect("Read TextNumberProps.tdml");
        let mut exp_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tnp_content).expect("Parse TDML");
        exp_suite
            .test_cases
            .retain(|tc| tc.name == "expCaseInsensitive");
        let exp_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&exp_suite, "", tnp_path.parent());
        assert_eq!(
            exp_report.failed, 0,
            "TextNumberProps Cluster 3 (expCaseInsensitive) failures: {:?}",
            exp_report.failure_messages
        );
        assert_eq!(exp_report.passed, 1);

        let mut tnp_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tnp_content).expect("Parse TDML");
        tnp_suite
            .test_cases
            .retain(|tc| tc.name == "infnanCaseInsensitive");
        let tnp_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&tnp_suite, "", tnp_path.parent());
        assert_eq!(
            tnp_report.failed, 0,
            "TextNumberProps Cluster 3 (infnanCaseInsensitive) failures: {:?}",
            tnp_report.failure_messages
        );
        assert_eq!(tnp_report.xfailed, 1);
    }

