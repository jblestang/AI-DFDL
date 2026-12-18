//! Conformance regression tests for Apache Daffodil TDML Categories 1 through 5.
//!
//! # Architecture Role
//! This module lives under `conformance_clusters` and pins targeted subsets of upstream
//! Apache Daffodil TDML test suites so regressions in schema compilation, parser
//! backtracking, delimiter/separator handling, error diagnostics, and unparser
//! output calculation are caught deterministically during `cargo test`.
//!
//! # Key Invariants
//! - Each test loads an upstream `.tdml` XML suite via `TdmlTestSuite::parse_xml`
//!   and filters `suite.test_cases` to the exact named cases belonging to the cluster.
//! - Suites are executed through `TdmlRunner::run_suite_with_base_dir` with `base_dir`
//!   set to the `.tdml` file's parent directory so relative schema imports and external
//!   document-part files resolve consistently from either crate-root or workspace-root CWDs.
//! - Every assertion verifies both zero unexpected failures (`report.failed == 0`) and
//!   the exact expected `passed` / `xfailed` count matching the retained cases.
//!
//! # Normative References
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
//! - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
//! - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)

use super::*;

    /// Regression test for Category 2.c: `separatorSuppressionPolicy="never"` with infix and prefix
    /// sequences containing complex element arrays and absent optional elements.
    ///
    /// This test verifies three parser invariants:
    /// 1. Speculative occurrence rollback restores the bitstream to `reader_cp` under
    ///    `separatorSuppressionPolicy="anyEmpty"` rather than consuming the prefix separator of the
    ///    following sequence element (`field7`).
    /// 2. Under `separatorSuppressionPolicy="never"`, absent optional elements retain their required
    ///    separator slot (`pre_elem_cp`), while scalar optional elements do not consume multi-slot
    ///    separators belonging to subsequent components.
    /// 3. In an infix sequence, the final component does not demand a trailing separator upon completion
    ///    or absent rollback.
    ///
    /// # Verification
    /// Runs `test_sep_ssp_never_6` and `test_sep_ssp_never_7` from `SepTests.tdml` and expects
    /// `passed == 2` and `failed == 0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    fn test_cat_2c_sep_ssp_never_6_and_7() {
        // Locate SepTests.tdml across crate-local or workspace-root working directories.
        let path = if std::path::Path::new("tests/daffodil/usertests/SepTests.tdml").exists() {
            std::path::Path::new("tests/daffodil/usertests/SepTests.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/usertests/SepTests.tdml")
        };
        // Read and parse the TDML XML suite into executable test cases.
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read SepTests.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain only the two Category 2.c separator-suppression cases under test.
        suite
            .test_cases
            .retain(|tc| tc.name == "test_sep_ssp_never_6" || tc.name == "test_sep_ssp_never_7");
        // Execute the filtered suite with the TDML parent directory as base_dir for relative schemas.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Verify zero failures and exact expected pass count (2 of 2).
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 2, "Expected 2 test cases to pass");
    }

    /// Regression test for Category 2.c: non-represented sequence elements and infix separator
    /// positioning when `dfdl:inputValueCalc` is present.
    ///
    /// When an element carries `dfdl:inputValueCalc`, it has no physical data representation in
    /// the bitstream (`term_has_representation == false`). In an infix sequence, a separator must
    /// only precede an element if at least one prior member had a physical representation, so
    /// sequences must track represented members rather than raw syntax child indices.
    ///
    /// # Verification
    /// Runs `InputValueCalc_06` from `inputValueCalc.tdml` and expects `passed == 1`, `failed == 0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    fn test_cat_2c_input_value_calc_06() {
        // Locate inputValueCalc.tdml across crate-local or workspace-root CWDs.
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
        // Load TDML XML content from disk and parse its embedded schemas and test cases.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read inputValueCalc.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain only the InputValueCalc_06 test case targeting infix represented-member tracking.
        suite.test_cases.retain(|tc| tc.name == "InputValueCalc_06");
        // Run the filtered suite relative to its parent directory.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert clean pass with no diagnostic failures.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1, "Expected InputValueCalc_06 to pass");
    }

    /// Regression test for Category 2.c: array occurrence separator handling under
    /// `occursCountKind="parsed"` and `occursCountKind="implicit"`.
    ///
    /// In an array with infix or prefix separators, speculative occurrences beyond the actual
    /// element count must cleanly roll back their consumed separator bytes when occurrence parsing
    /// fails, leaving subsequent sibling components intact to match their own delimiters.
    ///
    /// # Verification
    /// Runs `test_array_parsed` and `test_array_implicit` from `implicitvparsed.tdml` and expects
    /// `passed == 2`, `failed == 0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    fn test_cat_2c_array_parsed_and_implicit() {
        // Locate implicitvparsed.tdml regardless of whether cargo runs at crate or workspace root.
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
        // Read and deserialize the TDML test suite XML.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read implicitvparsed.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Filter for the parsed-vs-implicit array occurrence separator regression cases.
        suite
            .test_cases
            .retain(|tc| tc.name == "test_array_parsed" || tc.name == "test_array_implicit");
        // Execute both cases using the TDML parent directory for external resource resolution.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert both cases pass without separator-rollback regressions.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 2, "Expected 2 test cases to pass");
    }

    /// Regression test for Category 2.c: resolution of file-based TDML document parts using
    /// full Daffodil classpath-style paths.
    ///
    /// When a `<tdml:documentPart type="file">` element references a path prefixed with
    /// `org/apache/daffodil/`, the TDML runner must strip/map the classpath prefix and resolve
    /// the binary or text fixture relative to the TDML test directory tree.
    ///
    /// # Verification
    /// Runs `litNil1FullPath` from `general.tdml` and expects `passed == 1`, `failed == 0`.
    ///
    /// # Normative References
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
    #[test]
    fn test_cat_2c_lit_nil1_full_path() {
        // Locate general.tdml across crate-local or workspace-root layouts.
        let path = if std::path::Path::new("tests/daffodil/section00/general/general.tdml").exists()
        {
            std::path::Path::new("tests/daffodil/section00/general/general.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section00/general/general.tdml")
        };
        // Read and parse general.tdml.
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read general.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain only litNil1FullPath to test classpath-prefixed documentPart resolution.
        suite.test_cases.retain(|tc| tc.name == "litNil1FullPath");
        // Execute the suite with base_dir pointing at section00/general so relative paths resolve.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert clean pass.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1, "Expected litNil1FullPath to pass");
    }

    /// Category 4 Test: `error01` in `ArrayOptionalElem.tdml` (trailing separator leftover data).
    ///
    /// In an infix sequence with `separatorSuppressionPolicy="anyEmpty"`, an extra trailing
    /// separator after all occurrences (for example, `"3,4,5,"`) is not consumed by the
    /// sequence and must remain in the bitstream as leftover unparsed data, triggering a
    /// processing error (`"Left over data"`).
    ///
    /// # Verification
    /// Runs `error01` from `ArrayOptionalElem.tdml` and expects the TDML negative test to match
    /// its expected processing error (`passed == 1`, `failed == 0`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    fn test_cat4_error01_extra_separator_leftover_data() {
        // Locate ArrayOptionalElem.tdml across crate-local or workspace-root paths.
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
        // Read and parse the TDML suite XML.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read ArrayOptionalElem.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain only error01, which expects a leftover-data processing error on trailing comma.
        suite.test_cases.retain(|tc| tc.name == "error01");
        // Run the negative test case against the TDML runner.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert that the expected processing error was raised and matched by the TDML assertions.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1, "Expected error01 to pass");
    }

    /// Category 4 Test: `occursCountKindImplicitSeparators01b` in `ArrayOptionalElem.tdml`.
    ///
    /// Under `separatorSuppressionPolicy="trailingEmptyStrict"`, if trailing optional elements
    /// are absent (empty representation) yet have separators present in the bitstream, parsing
    /// must fail with a processing error matching `"trailingEmptyStrict"`.
    ///
    /// # Verification
    /// Runs `occursCountKindImplicitSeparators01b` from `ArrayOptionalElem.tdml` and expects
    /// `passed == 1`, `failed == 0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    fn test_cat4_trailing_empty_strict_occurs_count_kind() {
        // Locate ArrayOptionalElem.tdml across crate-local or workspace-root layouts.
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
        // Read and parse the TDML suite.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read ArrayOptionalElem.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain only occursCountKindImplicitSeparators01b.
        suite
            .test_cases
            .retain(|tc| tc.name == "occursCountKindImplicitSeparators01b");
        // Execute the negative test case via the TDML runner.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert that the expected trailingEmptyStrict processing error was raised.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(
            report.passed, 1,
            "Expected occursCountKindImplicitSeparators01b to pass"
        );
    }

    /// Category 4 Test: `schema_component_err` in `SchemaDefinitionErrors.tdml`.
    ///
    /// Framing properties (such as `dfdl:leadingSkip` and `dfdl:trailingSkip`) are required on
    /// elements with physical representation. A schema that defines format properties without
    /// specifying or inheriting `dfdl:leadingSkip` must trigger a Schema Definition Error (SDE)
    /// during schema compilation.
    ///
    /// # Verification
    /// Runs `schema_component_err` from `SchemaDefinitionErrors.tdml` and expects
    /// `passed == 1`, `failed == 0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §2.3 / Errors](https://daffodil.apache.org/docs/dfdl/#_Toc62570045)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    fn test_cat4_missing_leading_skip_sde() {
        // Locate SchemaDefinitionErrors.tdml across crate-local or workspace-root CWDs.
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
        // Read and parse the TDML suite XML.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read SchemaDefinitionErrors.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain only schema_component_err.
        suite
            .test_cases
            .retain(|tc| tc.name == "schema_component_err");
        // Execute the negative compilation test case.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert that the expected Schema Definition Error was raised and matched.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1, "Expected schema_component_err to pass");
    }

    /// Category 4 Test: `SeqGrp_02` in `SequenceGroupDelimiters.tdml`.
    ///
    /// When `dfdl:occursCountKind="parsed"`, occurrence count is determined by parsing
    /// occurrences until a processing error stops repetition, and it is a processing error if
    /// fewer than `minOccurs` occurrences are found. With the default `minOccurs="1"`, input
    /// `","` containing zero valid occurrences must trigger a processing error.
    ///
    /// # Verification
    /// Runs `SeqGrp_02` from `SequenceGroupDelimiters.tdml` and expects `passed == 1`, `failed == 0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    fn test_cat4_seq_grp_02_occurs_count_kind_parsed_min_occurs() {
        // Locate SequenceGroupDelimiters.tdml across crate-local or workspace-root CWDs.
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
        // Read and parse the TDML suite XML.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read SequenceGroupDelimiters.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain only SeqGrp_02.
        suite.test_cases.retain(|tc| tc.name == "SeqGrp_02");
        // Execute the negative test case.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert that the expected minOccurs processing error was raised.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1, "Expected SeqGrp_02 to pass");
    }

    /// Category 4 Test: `choiceBranch_e6` in `ChoiceBranches.tdml`.
    ///
    /// An array element cannot be defaultable as a choice branch. Choice branches with
    /// `maxOccurs > 1` or `maxOccurs="unbounded"` that also define a `default` value are
    /// prohibited/unsupported and must fail schema compilation with a diagnostic matching
    /// `"subset"`, `"default"`, or `"not implemented"`.
    ///
    /// # Verification
    /// Runs `choiceBranch_e6` from `ChoiceBranches.tdml` and expects `passed == 1`, `failed == 0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    fn test_cat4_choice_branch_e6_array_default_unsupported() {
        // Locate ChoiceBranches.tdml across crate-local or workspace-root layouts.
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
        // Read and parse the TDML suite XML.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read ChoiceBranches.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain only choiceBranch_e6.
        suite.test_cases.retain(|tc| tc.name == "choiceBranch_e6");
        // Execute the negative compilation test case.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert that the expected SDE/subset error was raised and matched.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1, "Expected choiceBranch_e6 to pass");
    }

    /// Category 4 Test: `regexLookaheadFail2` in `expressions.tdml`.
    ///
    /// The `<xs:pattern>` facet uses the XML Schema regular expression language (Appendix F),
    /// which forbids lookahead/lookbehind assertions. When `dfdl:checkConstraints(.)` evaluates
    /// an `<xs:pattern>` containing a lookahead, pattern evaluation fails and causes `dfdl:assert`
    /// to fail with a processing error.
    ///
    /// # Verification
    /// Runs `regexLookaheadFail2` from `expressions.tdml` and expects `passed == 1`, `failed == 0`.
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    #[test]
    fn test_cat4_regex_lookahead_check_constraints() {
        // Locate expressions.tdml across crate-local or workspace-root CWDs.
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
        // Read and parse the TDML suite XML.
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read expressions.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain only regexLookaheadFail2.
        suite
            .test_cases
            .retain(|tc| tc.name == "regexLookaheadFail2");
        // Execute the negative test case.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert that the expected constraint assertion failure occurred.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1, "Expected regexLookaheadFail2 to pass");
    }

    /// Category 5 Cluster 1 Test: `dfdl:outputValueCalc` (OVC) and qualified path step resolution.
    ///
    /// When unparsing, expressions inside `dfdl:outputValueCalc` may contain namespace-qualified
    /// step prefixes (such as `ex:xi`) whose resolution depends on the schema's in-scope XML
    /// namespaces. `UnparserEngine` must propagate `in_scope_namespaces` from compiled terms into
    /// `ExprContext` so relative and qualified path lookups resolve against the infoset.
    ///
    /// # Verification
    /// Runs `OutputValueCalc_01` through `OutputValueCalc_08` plus `arrayWithFollowingOVC` from
    /// `outputValueCalc.tdml`, asserting all 9 cases pass with `failed == 0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_cat5_ovc_and_qualified_path_step_resolution() {
        // Resolve path to outputValueCalc.tdml across crate-local or workspace-root CWDs.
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
        // Load and parse the outputValueCalc TDML test suite.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read outputValueCalc.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Filter test cases covering qualified OVC prefix resolution and array-following OVC suspension.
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
        // Retain only the 9 OVC target cases listed above.
        suite
            .test_cases
            .retain(|tc| target_tests.contains(&tc.name.as_str()));
        // Run all retained OVC unparse/roundtrip tests with base_dir set to the TDML parent directory.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Emit individual failure diagnostics to stderr before asserting to aid CI triage.
        for msg in &report.failure_messages {
            eprintln!("[FAILURE OVC] {}", msg);
        }
        // Assert all 9 target OVC test cases pass with zero errors.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, target_tests.len());
    }

    /// Category 5 Cluster 2 Test: separator suppression versus element padding on unparse.
    ///
    /// Per DFDL v1.0, if padding or filling is output for an element, that element does not have
    /// an empty representation. Consequently, elements with explicit length `> 0` and `textPadKind`
    /// or `fillByte` emit physical characters/bytes when unparsing and must not be treated as
    /// empty for separator suppression; also checks mid-unparse processing error handling.
    ///
    /// # Verification
    /// Runs three targeted unparse/roundtrip cases across three suites (`parsedOptArrayThenScalar02`,
    /// `impOptArrayThenScalar02`, and `roundTripErrorHalfwayThrough`), asserting each passes with
    /// `failed == 0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    fn test_cat5_separator_suppression_vs_element_padding() {
        // Resolve path to UnparseArrayParsedOptionalElem.tdml across crate or workspace CWDs.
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
        // Load and parse UnparseArrayParsedOptionalElem suite.
        let parsed_content = std::fs::read_to_string(parsed_path)
            .expect("Failed to read UnparseArrayParsedOptionalElem.tdml");
        let mut parsed_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&parsed_content).expect("Failed to parse TDML");
        // Retain parsedOptArrayThenScalar02 to verify padded empty-string elements still receive separators.
        parsed_suite
            .test_cases
            .retain(|tc| tc.name == "parsedOptArrayThenScalar02");
        // Execute the parsed-occurs optional element unparse case.
        let parsed_report = crate::tdml::TdmlRunner::run_suite_with_base_dir(
            &parsed_suite,
            "",
            parsed_path.parent(),
        );
        // Log any failure messages to stderr before asserting.
        for msg in &parsed_report.failure_messages {
            eprintln!("[FAILURE parsed] {}", msg);
        }
        // Assert parsedOptArrayThenScalar02 passed cleanly.
        assert_eq!(
            parsed_report.failed, 0,
            "Failures: {:?}",
            parsed_report.failure_messages
        );
        assert_eq!(parsed_report.passed, 1);

        // Resolve path to UnparseArrayImplicitOptionalElem.tdml across crate or workspace CWDs.
        let imp_path = if std::path::Path::new(
            "tests/daffodil/section16/array_optional_elem/UnparseArrayImplicitOptionalElem.tdml",
        )
        .exists()
        {
            std::path::Path::new("tests/daffodil/section16/array_optional_elem/UnparseArrayImplicitOptionalElem.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section16/array_optional_elem/UnparseArrayImplicitOptionalElem.tdml")
        };
        // Load and parse UnparseArrayImplicitOptionalElem suite.
        let imp_content = std::fs::read_to_string(imp_path)
            .expect("Failed to read UnparseArrayImplicitOptionalElem.tdml");
        let mut imp_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&imp_content).expect("Failed to parse TDML");
        // Retain impOptArrayThenScalar02 for implicit-occurs trailing separator suppression checks.
        imp_suite
            .test_cases
            .retain(|tc| tc.name == "impOptArrayThenScalar02");
        // Execute the implicit-occurs optional element unparse case.
        let imp_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&imp_suite, "", imp_path.parent());
        // Log any failure diagnostics before asserting.
        for msg in &imp_report.failure_messages {
            eprintln!("[FAILURE imp] {}", msg);
        }
        // Assert impOptArrayThenScalar02 passed cleanly.
        assert_eq!(
            imp_report.failed, 0,
            "Failures: {:?}",
            imp_report.failure_messages
        );
        assert_eq!(imp_report.passed, 1);

        // Resolve path to ProcessingErrorsUnparse.tdml across crate or workspace CWDs.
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
        // Load and parse ProcessingErrorsUnparse suite.
        let cb_content =
            std::fs::read_to_string(cb_path).expect("Failed to read ProcessingErrorsUnparse.tdml");
        let mut cb_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&cb_content).expect("Failed to parse TDML");
        // Filter roundTripErrorHalfwayThrough to check error propagation during two-pass roundtrip.
        cb_suite
            .test_cases
            .retain(|tc| tc.name == "roundTripErrorHalfwayThrough");
        // Execute the negative unparse roundtrip case.
        let cb_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&cb_suite, "", cb_path.parent());
        // Log any failure diagnostics before asserting.
        for msg in &cb_report.failure_messages {
            eprintln!("[FAILURE cb] {}", msg);
        }
        // Assert roundTripErrorHalfwayThrough matched its expected processing error.
        assert_eq!(
            cb_report.failed, 0,
            "Failures: {:?}",
            cb_report.failure_messages
        );
        assert_eq!(cb_report.passed, 1);
    }

    /// Category 5 Cluster 3 Test: explicit-length string padding and OVC content-length cycles on unparse.
    ///
    /// When unparsing simple text elements with `lengthKind="explicit"` whose serialized value
    /// is shorter than the target explicit length, the unparser pads up to the target length
    /// using `fillByte` (or the configured pad character) rather than failing when
    /// `textPadKind="none"`. Also exercises cyclic `dfdl:contentLength` evaluation with OVC.
    ///
    /// # Verification
    /// Runs `explicit_unparse_02` (`ChoiceLengthExplicit.tdml`) and `ovcContentLengthCycle2`
    /// (`OVCAndLengthTest.tdml`), asserting both pass with `failed == 0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
    /// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197)
    #[test]
    fn test_cat5_explicit_length_string_padding() {
        // Resolve path to ChoiceLengthExplicit.tdml across crate or workspace CWDs.
        let ch_path = if std::path::Path::new(
            "tests/daffodil/section15/choice_groups/ChoiceLengthExplicit.tdml",
        )
        .exists()
        {
            std::path::Path::new("tests/daffodil/section15/choice_groups/ChoiceLengthExplicit.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section15/choice_groups/ChoiceLengthExplicit.tdml")
        };
        // Load and parse ChoiceLengthExplicit suite.
        let ch_content =
            std::fs::read_to_string(ch_path).expect("Failed to read ChoiceLengthExplicit.tdml");
        let mut ch_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&ch_content).expect("Failed to parse TDML");
        // Filter explicit_unparse_02 covering explicit choiceLength unparse padding.
        ch_suite
            .test_cases
            .retain(|tc| tc.name == "explicit_unparse_02");
        // Execute the choice explicit-length unparse case.
        let ch_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&ch_suite, "", ch_path.parent());
        // Emit any failure messages before asserting.
        for msg in &ch_report.failure_messages {
            eprintln!("[FAILURE choice] {}", msg);
        }
        // Assert explicit_unparse_02 passed.
        assert_eq!(
            ch_report.failed, 0,
            "Failures: {:?}",
            ch_report.failure_messages
        );
        assert_eq!(ch_report.passed, 1);

        // Resolve path to OVCAndLengthTest.tdml across crate or workspace CWDs.
        let ovc_len_path = if std::path::Path::new("tests/daffodil/unparser/OVCAndLengthTest.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/unparser/OVCAndLengthTest.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/unparser/OVCAndLengthTest.tdml")
        };
        // Load and parse OVCAndLengthTest suite.
        let ovc_len_content =
            std::fs::read_to_string(ovc_len_path).expect("Failed to read OVCAndLengthTest.tdml");
        let mut ovc_len_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&ovc_len_content).expect("Failed to parse TDML");
        // Filter ovcContentLengthCycle2 to verify cycle detection between OVC and contentLength.
        ovc_len_suite
            .test_cases
            .retain(|tc| tc.name == "ovcContentLengthCycle2");
        // Execute the OVC content-length cycle test case.
        let ovc_len_report = crate::tdml::TdmlRunner::run_suite_with_base_dir(
            &ovc_len_suite,
            "",
            ovc_len_path.parent(),
        );
        // Emit any failure messages before asserting.
        for msg in &ovc_len_report.failure_messages {
            eprintln!("[FAILURE ovc_len] {}", msg);
        }
        // Assert ovcContentLengthCycle2 passed.
        assert_eq!(
            ovc_len_report.failed, 0,
            "Failures: {:?}",
            ovc_len_report.failure_messages
        );
        assert_eq!(ovc_len_report.passed, 1);
    }

    /// Category 5 Cluster 4 & 5 Test: delimiter Mandatory Text Alignment (MTA) and PUA remapping.
    ///
    /// Delimiters require Mandatory Text Alignment (MTA) before their encoded bit pattern is
    /// emitted on unparse; any sub-byte misalignment left by preceding bit-level fields must be
    /// padded with `fillByte` up to the encoding character boundary. Also validates Unicode Private
    /// Use Area (PUA) remapping for XML-illegal control characters in TDML infoset/document parts.
    ///
    /// # Verification
    /// Runs `separatorMTA_01` (`Aligned_Data.tdml`) and `puaInfosetChars_04_ffb`
    /// (`testUnparserFileBuffering.tdml`), asserting both pass with `failed == 0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147)
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
    #[test]
    fn test_cat5_delimiter_mta_and_pua_remapping() {
        // Resolve path to Aligned_Data.tdml across crate or workspace CWDs.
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
        // Load and parse Aligned_Data suite.
        let mta_content =
            std::fs::read_to_string(mta_path).expect("Failed to read Aligned_Data.tdml");
        let mut mta_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&mta_content).expect("Failed to parse TDML");
        // Filter separatorMTA_01 to verify sub-byte fill before separator emission.
        mta_suite
            .test_cases
            .retain(|tc| tc.name == "separatorMTA_01");
        // Execute the MTA alignment test case.
        let mta_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&mta_suite, "", mta_path.parent());
        // Emit any failure diagnostics before asserting.
        for msg in &mta_report.failure_messages {
            eprintln!("[FAILURE mta] {}", msg);
        }
        // Assert separatorMTA_01 passed cleanly.
        assert_eq!(
            mta_report.failed, 0,
            "Failures: {:?}",
            mta_report.failure_messages
        );
        assert_eq!(mta_report.passed, 1);

        // Resolve path to testUnparserFileBuffering.tdml across crate or workspace CWDs.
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
        // Load and parse testUnparserFileBuffering suite.
        let pua_content = std::fs::read_to_string(pua_path)
            .expect("Failed to read testUnparserFileBuffering.tdml");
        let mut pua_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&pua_content).expect("Failed to parse TDML");
        // Filter puaInfosetChars_04_ffb to verify PUA character roundtrip remapping.
        pua_suite
            .test_cases
            .retain(|tc| tc.name == "puaInfosetChars_04_ffb");
        // Execute the PUA unparse case.
        let pua_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&pua_suite, "", pua_path.parent());
        // Emit any failure diagnostics before asserting.
        for msg in &pua_report.failure_messages {
            eprintln!("[FAILURE pua] {}", msg);
        }
        // Assert puaInfosetChars_04_ffb passed cleanly.
        assert_eq!(
            pua_report.failed, 0,
            "Failures: {:?}",
            pua_report.failure_messages
        );
        assert_eq!(pua_report.passed, 1);
    }

    /// Conformance Unit Tests: Category 1 — overlapping properties, precedence, and chameleon
    /// `defineFormat` resolution across multi-file schemas.
    ///
    /// # Specification Conformance
    /// - **Overlapping Properties:** A property must not be specified in more than one location
    ///   among an element declaration/reference and a local simple type (including its restriction
    ///   chain). Default properties declared via `` `<dfdl:format>` `` at the schema document level
    ///   are fallback defaults and do *not* participate in overlapping collision checks.
    /// - **Effective Property Resolution & Precedence:**
    ///   1. Element declaration local properties.
    ///   2. Element referenced format (`dfdl:ref`).
    ///   3. Simple type local properties.
    ///   4. Simple type restriction chain local properties.
    ///   5. Element schema document default format.
    ///   6. Simple type schema document default format.
    /// - **W3C XML Schema 1.0 Chameleon Inclusion & Clark Notation:** When an included schema
    ///   has no target namespace, chameleon inclusion assigns the includer's target namespace
    ///   *only* to components lacking one. Definitions already carrying an explicit target
    ///   namespace (such as `{http://foo.com}GeneralFormat`) keep their original namespace.
    ///
    /// # Verification
    /// Runs 3 CheckDigit tests (`TestCheckDigit.tdml`), 8 namespace/facet tests
    /// (`namespaces.tdml`), and 2 `defineFormat` inheritance tests (`defineFormat.tdml`),
    /// asserting exact pass counts (`3`, `8`, `2`) and zero failures.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    #[test]
    fn test_cat1_overlapping_properties_and_chameleon_define_format() {
        // 1. CheckDigit layer test suite: verifies element local properties do not collide with simpleType defaults.
        let cd_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/daffodil/layers/TestCheckDigit.tdml");
        let cd_content = std::fs::read_to_string(&cd_path).expect("Read TestCheckDigit.tdml");
        let mut cd_suite = crate::tdml::TdmlTestSuite::parse_xml(&cd_content).expect("Parse TDML");
        // Retain the positive, negative-invalid, and unparse CheckDigit cases.
        cd_suite.test_cases.retain(|tc| {
            tc.name == "test_checkDigit_ok_01"
                || tc.name == "test_checkDigit_bad_invalid"
                || tc.name == "test_checkDigit_unparse_ok_01"
        });
        // Execute CheckDigit cases with base_dir set to tests/daffodil/layers.
        let cd_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&cd_suite, "", cd_path.parent());
        // Assert all 3 CheckDigit cases pass.
        assert_eq!(
            cd_report.failed, 0,
            "CheckDigit Category 1 failures: {:?}",
            cd_report.failure_messages
        );
        assert_eq!(cd_report.passed, 3);

        // 2. Namespaces multi-file facet & long-chain tests resolved via CARGO_MANIFEST_DIR.
        let ns_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/daffodil/section06/namespaces/namespaces.tdml");
        let ns_content = std::fs::read_to_string(&ns_path).expect("Read namespaces.tdml");
        let mut ns_suite = crate::tdml::TdmlTestSuite::parse_xml(&ns_content).expect("Parse TDML");
        // Retain the 8 multi-file facet restriction, long-chain, and chameleon namespace cases.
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
        // Execute namespace tests relative to section06/namespaces for multi-file imports.
        let ns_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&ns_suite, "", ns_path.parent());
        // Assert all 8 namespace/facet cases pass.
        assert_eq!(
            ns_report.failed, 0,
            "Namespaces Category 1 failures: {:?}",
            ns_report.failure_messages
        );
        assert_eq!(ns_report.passed, 8);

        // 3. DefineFormat inheritance tests (Lesson3_inherit_defineFormat and format_with_comment).
        let df_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/daffodil/section07/defineFormat/defineFormat.tdml");
        let df_content = std::fs::read_to_string(&df_path).expect("Read defineFormat.tdml");
        let mut df_suite = crate::tdml::TdmlTestSuite::parse_xml(&df_content).expect("Parse TDML");
        // Retain format inheritance and XML-comment tolerance tests.
        df_suite.test_cases.retain(|tc| {
            tc.name == "Lesson3_inherit_defineFormat" || tc.name == "format_with_comment"
        });
        // Execute defineFormat tests relative to section07/defineFormat.
        let df_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&df_suite, "", df_path.parent());
        // Assert both defineFormat cases pass.
        assert_eq!(
            df_report.failed, 0,
            "DefineFormat Category 1 failures: {:?}",
            df_report.failure_messages
        );
        assert_eq!(df_report.passed, 2);
    }

    /// Conformance regression tests for Clusters 1, 2, and 3.
    ///
    /// # Clusters Covered
    /// - **Cluster 1 (Delimiter & Content Encoding Compatibility):**
    ///   Two character set encodings are compatible for delimited elements when they are identical
    ///   or both are ASCII-compatible (for example, `US-ASCII`, `UTF-8`, `ISO-8859-1`,
    ///   `windows-1252`) and every character in the delimiter lies in `0x00..=0x7F`. Validates
    ///   `unparseRuntimeCalendarLanguageOVC` and `unparseRuntimeCalendarLanguageOVCCacheCheck`
    ///   from `RuntimeCalendarLanguage.tdml`, plus `lowercase_05` and `uppercase_05` from
    ///   `Functions_UTF8.tdml`.
    /// - **Cluster 2 (Sub-byte Bit-Inverted Reverse Packed Charsets):**
    ///   Tests `unparse_charsets` in `TestBitsCharsetDefinition.tdml` using
    ///   `X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE` to ensure bit-inverted unparsing
    ///   (`255 - code`) correctly encodes ASCII characters.
    /// - **Cluster 3 (Property Scoping & `ignoreCase` Non-Leakage):**
    ///   Verifies that `expCaseInsensitive` in `TextNumberProps.tdml` (which places
    ///   `dfdl:ignoreCase="yes"` directly on the simple element) passes strictly, while
    ///   `infnanCaseInsensitive` (which places `dfdl:ignoreCase="yes"` only on the enclosing
    ///   complex parent) fails as expected (`xfailed == 1`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
    #[test]
    fn test_clusters_1_2_3_conformance_fixes() {
        // 1. Cluster 1: RuntimeCalendarLanguage.tdml (1 pass + 1 xfail).
        let rcl_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/daffodil/section05/simple_types/RuntimeCalendarLanguage.tdml");
        let rcl_content =
            std::fs::read_to_string(&rcl_path).expect("Read RuntimeCalendarLanguage.tdml");
        let mut rcl_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&rcl_content).expect("Parse TDML");
        // Retain both runtime calendarLanguage OVC tests.
        rcl_suite.test_cases.retain(|tc| {
            tc.name == "unparseRuntimeCalendarLanguageOVC"
                || tc.name == "unparseRuntimeCalendarLanguageOVCCacheCheck"
        });
        // Execute the calendar language OVC tests.
        let rcl_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&rcl_suite, "", rcl_path.parent());
        // Assert zero unexpected failures and exact 1 passed / 1 xfailed breakdown.
        assert_eq!(
            rcl_report.failed, 0,
            "RuntimeCalendarLanguage Cluster 1 failures: {:?}",
            rcl_report.failure_messages
        );
        assert_eq!(rcl_report.passed, 1);
        assert_eq!(rcl_report.xfailed, 1);

        // 2. Cluster 1: Functions_UTF8.tdml (lowercase_05 and uppercase_05).
        let utf8_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/daffodil/section23/dfdl_functions/Functions_UTF8.tdml");
        let utf8_content = std::fs::read_to_string(&utf8_path).expect("Read Functions_UTF8.tdml");
        let mut utf8_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&utf8_content).expect("Parse TDML");
        // Retain the two UTF-8 case-conversion function tests.
        utf8_suite
            .test_cases
            .retain(|tc| tc.name == "lowercase_05" || tc.name == "uppercase_05");
        // Execute the UTF-8 case-conversion tests.
        let utf8_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&utf8_suite, "", utf8_path.parent());
        // Assert both UTF-8 case-conversion cases pass.
        assert_eq!(
            utf8_report.failed, 0,
            "Functions_UTF8 Cluster 1 failures: {:?}",
            utf8_report.failure_messages
        );
        assert_eq!(utf8_report.passed, 2);

        // 3. Cluster 2: TestBitsCharsetDefinition.tdml (unparse_charsets).
        let bcs_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/daffodil/charsets/TestBitsCharsetDefinition.tdml");
        let bcs_content =
            std::fs::read_to_string(&bcs_path).expect("Read TestBitsCharsetDefinition.tdml");
        let mut bcs_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&bcs_content).expect("Parse TDML");
        // Retain only unparse_charsets covering custom bit-inverted packed charsets.
        bcs_suite
            .test_cases
            .retain(|tc| tc.name == "unparse_charsets");
        // Execute the custom charset unparse test relative to tests/daffodil/charsets.
        let bcs_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&bcs_suite, "", bcs_path.parent());
        // Assert unparse_charsets passes cleanly.
        assert_eq!(
            bcs_report.failed, 0,
            "TestBitsCharsetDefinition Cluster 2 failures: {:?}",
            bcs_report.failure_messages
        );
        assert_eq!(bcs_report.passed, 1);

        // 4. Cluster 3: TextNumberProps.tdml (expCaseInsensitive pass + infnanCaseInsensitive xfail).
        let tnp_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/daffodil/section13/text_number_props/TextNumberProps.tdml");
        let tnp_content = std::fs::read_to_string(&tnp_path).expect("Read TextNumberProps.tdml");
        let mut exp_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tnp_content).expect("Parse TDML");
        // First run expCaseInsensitive where dfdl:ignoreCase="yes" is on the simple element itself.
        exp_suite
            .test_cases
            .retain(|tc| tc.name == "expCaseInsensitive");
        let exp_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&exp_suite, "", tnp_path.parent());
        // Assert expCaseInsensitive passes.
        assert_eq!(
            exp_report.failed, 0,
            "TextNumberProps Cluster 3 (expCaseInsensitive) failures: {:?}",
            exp_report.failure_messages
        );
        assert_eq!(exp_report.passed, 1);

        // Next run infnanCaseInsensitive where dfdl:ignoreCase="yes" is only on the enclosing parent.
        let mut tnp_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tnp_content).expect("Parse TDML");
        tnp_suite
            .test_cases
            .retain(|tc| tc.name == "infnanCaseInsensitive");
        let tnp_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&tnp_suite, "", tnp_path.parent());
        // Assert infnanCaseInsensitive reports zero unexpected failures and xfailed == 1 under §8.1 scoping.
        assert_eq!(
            tnp_report.failed, 0,
            "TextNumberProps Cluster 3 (infnanCaseInsensitive) failures: {:?}",
            tnp_report.failure_messages
        );
        assert_eq!(tnp_report.xfailed, 1);
    }

