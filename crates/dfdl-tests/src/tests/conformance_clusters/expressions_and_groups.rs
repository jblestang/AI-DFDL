//! Conformance regression tests for DFDL expressions, variables, groups, framing, and delimiters.
//!
//! # Architecture Role
//! This module lives under `conformance_clusters` and pins targeted subsets and full suites
//! from the upstream Apache Daffodil TDML conformance corpus. Each test validates parser,
//! unparser, schema-compilation, or expression-evaluation behavior across `dfdl-core` and
//! `dfdl-tests` during `cargo test`.
//!
//! # Key Invariants
//! - Every test resolves its `.tdml` fixture relative to either the crate root (`tests/daffodil/...`)
//!   or the workspace root (`crates/dfdl-tests/tests/daffodil/...`) so invocations work regardless
//!   of working directory.
//! - Suites are parsed via `TdmlTestSuite::parse_xml`, optionally filtered to targeted test case
//!   names, and executed with `TdmlRunner::run_suite_with_base_dir` using the `.tdml` parent
//!   directory so relative XSD `include`/`import` paths and external fixtures resolve accurately.
//! - Assertions verify zero unexpected failures (`report.failed == 0`) alongside exact expected
//!   `passed` and `xfailed` counts where applicable.
//!
//! # Normative References
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)

use super::*;

    /// Verifies resolution of schema compilation and property-inheritance rejections across
    /// schema inclusions and simple-type date representations.
    ///
    /// Specifically exercises:
    /// - `include01` and `include02` in `includeImport.tdml`: self-relative `<xs:include>` path
    ///   resolution and expected Schema Definition Error reporting when an included file is missing.
    /// - `dateTextNumberRep` in `SimpleTypes.tdml`: parsing an `xs:date` (`1987-04-30`) with
    ///   `dfdl:calendarPatternKind` and `dfdl:textNumberRep` settings without spurious schema rejection.
    ///
    /// # Verification
    /// Asserts `failed == 0` and exact `passed` counts (`2` for `includeImport.tdml`, `1` for
    /// `SimpleTypes.tdml`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    #[test]
    fn test_schema_rejection_fixes() {
        // Resolve includeImport.tdml relative to crate root or workspace root.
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
        // Read and parse the include/import TDML suite XML.
        let inc_content =
            std::fs::read_to_string(inc_path).expect("Failed to read includeImport.tdml");
        let mut inc_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&inc_content).expect("Failed to parse TDML");
        // Retain only the self-relative include positive and missing-file negative cases.
        inc_suite
            .test_cases
            .retain(|tc| tc.name == "include01" || tc.name == "include02");
        // Run with the TDML parent directory so relative schemaLocation paths resolve cleanly.
        let inc_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&inc_suite, "", inc_path.parent());
        // Emit any failure diagnostics before asserting counts.
        for msg in &inc_report.failure_messages {
            eprintln!("[FAILURE inc] {}", msg);
        }
        // Expect both include cases to succeed with zero failures.
        assert_eq!(
            inc_report.failed, 0,
            "Failures: {:?}",
            inc_report.failure_messages
        );
        assert_eq!(inc_report.passed, 2);

        // Resolve SimpleTypes.tdml relative to crate root or workspace root.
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
        // Read and parse SimpleTypes.tdml, filtering down to dateTextNumberRep.
        let date_content =
            std::fs::read_to_string(date_path).expect("Failed to read SimpleTypes.tdml");
        let mut date_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&date_content).expect("Failed to parse TDML");
        date_suite
            .test_cases
            .retain(|tc| tc.name == "dateTextNumberRep");
        // Execute the filtered suite and log any diagnostic messages on failure.
        let date_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&date_suite, "", date_path.parent());
        for msg in &date_report.failure_messages {
            eprintln!("[FAILURE date] {}", msg);
        }
        // Assert exact pass/fail outcome for dateTextNumberRep.
        assert_eq!(
            date_report.failed, 0,
            "Failures: {:?}",
            date_report.failure_messages
        );
        assert_eq!(date_report.passed, 1);
    }

    /// Verifies unparsing fixes for literal-character nils, binary blob payloads, and
    /// postfix-separated CSV matrices with nil elements.
    ///
    /// Specifically exercises:
    /// - `text_01` and `text_01a` in `literal-character-nils-unparse.tdml`: unparsing elements with
    ///   `dfdl:nilKind="literalCharacter"` and `dfdl:nilValueDelimiterPolicy="none"` across varying
    ///   explicit element lengths (emitting repeated nil characters such as `xxx` or `---`).
    /// - `blob_04` and `blob_06` in `Blobs.tdml`: unparsing `xs:anyURI` binary blob references
    ///   (`dfdlx:objectKind="bytes"`), including `dfdl:outputValueCalc="{ dfdl:valueLength(../ex:data, 'bytes') }"`.
    /// - `AB005_unparse` in `AB.tdml`: unparsing a CSV-style 2D matrix with `separatorPosition="postfix"`
    ///   and nillable entries.
    ///
    /// # Verification
    /// Asserts `failed == 0` and exact `passed` counts (`2`, `2`, and `1` respectively).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    #[test]
    fn test_unparse_blobs_and_literal_nils() {
        // 1. Locate literal-character-nils-unparse.tdml across candidate test roots.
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
        // Parse TDML and filter to literal-character nil unparse cases text_01 and text_01a.
        let nil_content = std::fs::read_to_string(nil_path)
            .expect("Failed to read literal-character-nils-unparse.tdml");
        let mut nil_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&nil_content).expect("Failed to parse TDML");
        nil_suite
            .test_cases
            .retain(|tc| tc.name == "text_01" || tc.name == "text_01a");
        // Run unparse checks and surface diagnostics on unexpected failures.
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

        // 2. Locate Blobs.tdml to verify xs:anyURI binary blob unparsing and length calculation.
        let blob_path =
            if std::path::Path::new("tests/daffodil/section05/simple_types/Blobs.tdml").exists() {
                std::path::Path::new("tests/daffodil/section05/simple_types/Blobs.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section05/simple_types/Blobs.tdml",
                )
            };
        // Parse Blobs.tdml and retain blob_04 and blob_06 unparser test cases.
        let blob_content = std::fs::read_to_string(blob_path).expect("Failed to read Blobs.tdml");
        let mut blob_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&blob_content).expect("Failed to parse TDML");
        blob_suite
            .test_cases
            .retain(|tc| tc.name == "blob_04" || tc.name == "blob_06");
        // Execute with Blobs.tdml parent directory so relative .bin fixture URIs resolve.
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

        // 3. Locate AB.tdml and run AB005_unparse for postfix separator matrix unparsing.
        let ab_path = if std::path::Path::new("tests/daffodil/section12/lengthKind/AB.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section12/lengthKind/AB.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section12/lengthKind/AB.tdml")
        };
        // Parse AB.tdml and retain only AB005_unparse.
        let ab_content = std::fs::read_to_string(ab_path).expect("Failed to read AB.tdml");
        let mut ab_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&ab_content).expect("Failed to parse TDML");
        ab_suite.test_cases.retain(|tc| tc.name == "AB005_unparse");
        // Run AB005_unparse and verify zero failures with 1 passed case.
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

    /// Verifies Daffodil bit-packed custom charset definitions (`TestBitsCharsetDefinition.tdml`).
    ///
    /// Exercises custom bit-width character encodings (`parse_charsets`, `parse_charsets2`,
    /// `unparse_charsets2`, `parse_charsets3`, `unparse_charsets3`, and `verify_error_message`),
    /// excluding `unparse_charsets`. Ensures `dfdl:encoding` lookup, bit-packed character
    /// decoding/encoding, and invalid-charset error diagnostics behave consistently.
    ///
    /// # Verification
    /// Asserts `failed == 0` and `passed == 6` for the six retained charset test cases.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    fn test_reptype_debug() {
        // Resolve TestBitsCharsetDefinition.tdml across candidate test roots.
        let path = if std::path::Path::new("tests/daffodil/charsets/TestBitsCharsetDefinition.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/charsets/TestBitsCharsetDefinition.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/charsets/TestBitsCharsetDefinition.tdml",
            )
        };
        // Read and parse the bit-charset TDML suite.
        let content =
            std::fs::read_to_string(path).expect("Failed to read TestBitsCharsetDefinition.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&content).expect("Failed to parse TDML");
        // Exclude `unparse_charsets`, retaining the remaining 6 parse/unparse/error cases.
        suite.test_cases.retain(|tc| tc.name != "unparse_charsets");
        // Execute suite and log summary/failure diagnostics.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        eprintln!(
            "TestBitsCharsetDefinition.tdml: passed={}, failed={}",
            report.passed, report.failed
        );
        for msg in &report.failure_messages {
            eprintln!("   Msg: {}", msg);
        }
        // Assert all 6 retained cases pass with zero failures.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 6);
    }

    /// Verifies DFDL variable scoping, resetting, directionality, and unparser suspension
    /// interactions in `variables.tdml`.
    ///
    /// Covers four targeted regression cases:
    /// - `varInstance_13`: unparser suspensions evaluated as a `dfdl:newVariableInstance` leaves scope.
    /// - `resetVar_01`: variable state properly restored after a read/backtrack across choice branches.
    /// - `varDirection_1`: `dfdl:defineVariable` direction constraints across parse/unparse execution.
    /// - `varInstance_08`: rejection when combining `newVariableInstance` default values with `setVariable`
    ///   while unparsing.
    ///
    /// # Verification
    /// Asserts `failed == 0` across all four retained variable test cases.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
    /// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091)
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092)
    /// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093)
    #[test]
    fn test_var_instance_13() {
        // Resolve variables.tdml relative to crate root or workspace root.
        let path =
            if std::path::Path::new("tests/daffodil/section07/variables/variables.tdml").exists() {
                std::path::Path::new("tests/daffodil/section07/variables/variables.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section07/variables/variables.tdml",
                )
            };
        // Parse variables.tdml and retain the 4 variable-scoping and direction test cases.
        let content = std::fs::read_to_string(path).expect("Failed to read variables.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| {
            tc.name == "varInstance_13"
                || tc.name == "resetVar_01"
                || tc.name == "varDirection_1"
                || tc.name == "varInstance_08"
        });
        // Run the filtered variable suite and report any failures.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        eprintln!(
            "variables.tdml subset: passed={}, failed={}",
            report.passed, report.failed
        );
        for msg in &report.failure_messages {
            eprintln!("   Msg: {}", msg);
        }
        // Expect zero failures across the retained variable tests.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
    }

    /// Verifies XML Schema enumeration facet validation and subset restriction checks in `Facets.tdml`.
    ///
    /// Covers three targeted cases:
    /// - `checkEnumeration_Fail_Subset`: runtime assertion failure when `dfdl:checkConstraints(.)`
    ///   rejects an input value (`MONDAY`) outside the restricted enumeration subset.
    /// - `facetEnum05`: validation/parse rejection when an element value (`Catfish`) violates the
    ///   simple-type `<xs:enumeration>` facet.
    /// - `facetEnum06`: compile-time Schema Definition Error when a local `<xs:enumeration>` facet
    ///   is not a valid subset of the base type's enumerations.
    ///
    /// # Verification
    /// Asserts `failed == 0` and `passed == 3`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_facet_enumeration_subset() {
        // Resolve Facets.tdml relative to crate root or workspace root.
        let path = if std::path::Path::new("tests/daffodil/section05/facets/Facets.tdml").exists() {
            std::path::Path::new("tests/daffodil/section05/facets/Facets.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section05/facets/Facets.tdml")
        };
        // Parse Facets.tdml and retain the 3 enumeration/subset cases.
        let content = std::fs::read_to_string(path).expect("Failed to read Facets.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| {
            tc.name == "checkEnumeration_Fail_Subset"
                || tc.name == "facetEnum05"
                || tc.name == "facetEnum06"
        });
        // Execute the filtered suite and surface any unexpected failures.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        eprintln!(
            "Facets.tdml subset: passed={}, failed={}",
            report.passed, report.failed
        );
        for msg in &report.failure_messages {
            eprintln!("   Msg: {}", msg);
        }
        // Assert all 3 enumeration cases pass as expected.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 3);
    }

    /// Verifies negative `dfdl:inputValueCalc` schema/evaluation diagnostics in `inputValueCalc.tdml`.
    ///
    /// Exercises:
    /// - `InputValueCalc_circular_ref`: detects circular references in `dfdl:inputValueCalc`
    ///   expressions rather than looping infinitely during schema compilation or parsing.
    /// - `InputValueCalc_global_elem`: checks `dfdl:inputValueCalc` rules on global `<xs:element>`
    ///   declarations (where one of the two upstream cases is tracked as `xfailed`).
    ///
    /// # Verification
    /// Asserts `failed == 0`, `passed == 1`, and `xfailed == 1`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    #[test]
    fn test_input_value_calc_negative() {
        // Resolve inputValueCalc.tdml relative to crate root or workspace root.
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
        // Parse inputValueCalc.tdml and filter to circular-ref and global-element negative cases.
        let content = std::fs::read_to_string(path).expect("Failed to read inputValueCalc.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| {
            tc.name == "InputValueCalc_circular_ref" || tc.name == "InputValueCalc_global_elem"
        });
        // Run the filtered suite and verify expected pass + xfail accounting.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        eprintln!(
            "inputValueCalc.tdml subset: passed={}, xfailed={}, failed={}",
            report.passed, report.xfailed, report.failed
        );
        for msg in &report.failure_messages {
            eprintln!("   Msg: {}", msg);
        }
        // Expect 0 unexpected failures, 1 passing case, and 1 tracked xfail.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1);
        assert_eq!(report.xfailed, 1);
    }

    /// Verifies negative DFDL expression compilation and path-resolution error cases in `expressions.tdml`.
    ///
    /// Exercises:
    /// - `asterisk_01`: rejects XPath wildcard (`*`) steps, which are disallowed in DFDL expressions.
    /// - `expressionRules06`: emits a Schema Definition Error for unterminated expression delimiters
    ///   (`{`, `{{`, `[`).
    /// - `expresion_bad_path_to_element`: rejects invalid element path expressions in `dfdl:occursCount`.
    ///
    /// # Verification
    /// Asserts `failed == 0` and `passed == 3`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_expressions_negative_cases() {
        // Resolve expressions.tdml relative to crate root or workspace root.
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
        // Parse expressions.tdml and retain the 3 expression/path negative test cases.
        let content = std::fs::read_to_string(path).expect("Failed to read expressions.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| {
            tc.name == "asterisk_01"
                || tc.name == "expressionRules06"
                || tc.name == "expresion_bad_path_to_element"
        });
        // Run the negative expression subset and check failure diagnostics.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        eprintln!(
            "expressions.tdml subset: passed={}, failed={}",
            report.passed, report.failed
        );
        for msg in &report.failure_messages {
            eprintln!("   Msg: {}", msg);
        }
        // Assert all 3 negative cases emit the expected errors and pass TDML verification.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 3);
    }

    /// Regression test for DFDL §12.1 mandatory text alignment with multi-byte encodings (UTF-16BE)
    /// and DFDL §6.3 `%NL;` line endings (matching LF, CR, CRLF, NEL U+0085, and LS U+2028).
    ///
    /// Ensures that:
    /// 1. Mandatory text alignment does not misalign UTF-16 text occurring at odd byte offsets
    ///    following single-byte separators.
    /// 2. `%NL;` delimiter matching recognizes Unicode Next Line (`0xC285`) and Line Separator (`0xE280A8`).
    ///
    /// # Verification
    /// Runs `text_entities_6_03b` from `Entities.tdml` and asserts `failed == 0` and `passed == 1`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[test]
    fn test_text_entities_utf16_and_nl_delimiters() {
        // Resolve Entities.tdml relative to crate root or workspace root.
        let path =
            if std::path::Path::new("tests/daffodil/section06/entities/Entities.tdml").exists() {
                std::path::Path::new("tests/daffodil/section06/entities/Entities.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section06/entities/Entities.tdml",
                )
            };
        // Parse Entities.tdml and retain only text_entities_6_03b (literal `%%` entity in UTF-16BE).
        let content = std::fs::read_to_string(path).expect("Failed to read Entities.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&content).expect("Failed to parse TDML");
        suite
            .test_cases
            .retain(|tc| tc.name == "text_entities_6_03b");
        // Execute the filtered test case and assert clean pass.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Expect zero failures and 1 passed UTF-16BE entity delimiter test.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1);
    }

    /// Regression test for DFDL §14.3 (hidden group references) and DFDL §16.1 (`occursCountKind="parsed"`).
    ///
    /// Validates that:
    /// 1. Scalar elements (`minOccurs=1`, `maxOccurs=1`) under `occursCountKind="parsed"` require at least
    ///    1 occurrence to succeed and do not prematurely succeed with 0 occurrences upon parse failure.
    /// 2. Choice branches containing scalar elements properly fail over to alternate branches when the
    ///    first branch fails to match input data.
    /// 3. Hidden and visible group references inside nested sequences correctly process infix separators.
    ///
    /// # Verification
    /// Executes all 39 test cases in `SequenceGroup.tdml` and asserts `failed == 0` and `passed == 39`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    #[test]
    fn test_sequence_groups_nested_group_refs() {
        // Resolve SequenceGroup.tdml relative to crate root or workspace root.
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
        // Read, parse, and execute all 39 sequence-group and hidden-group cases.
        let content = std::fs::read_to_string(path).expect("Failed to read SequenceGroup.tdml");
        let suite = crate::tdml::TdmlTestSuite::parse_xml(&content).expect("Failed to parse TDML");
        // Run with base_dir so external schemas such as NadaParser.dfdl.xsd resolve.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert all 39 sequence group cases pass with zero failures.
        assert_eq!(
            report.failed, 0,
            "Failures in SequenceGroup.tdml: {:?}",
            report.failure_messages
        );
        // Confirm exact full-suite pass count.
        assert_eq!(report.passed, 39);
    }

    /// Verifies standard-conforming fixes for Category 2.b (Unsupported Types/Formatters):
    /// 1. DFDL §13.7.1: Intra-digit whitespace rejection in numeric strings under lax and strict check policies.
    /// 2. XML Schema 1.0 §3.2.7 & DFDL §13.11.1: Rejection of prohibited `-00:00` and named timezone strings.
    /// 3. DFDL §5.2: Document-level `dfdl:format` default property inheritance for simple types across inclusions (`dfdlx:repType`).
    /// 4. DFDL §13.2.1 & DFDL Extensions: Bit-aligned representation types bypass mandatory text alignment.
    ///
    /// # Verification
    /// Runs 10 cases from `SimpleTypes.tdml`, 1 case from `repType.tdml`, and 1 case from `enums.tdml`,
    /// asserting `failed == 0` across all three sub-suites.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
    /// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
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
        // Parse SimpleTypes.tdml into an executable suite before filtering.
        let st_content = std::fs::read_to_string(st_path).expect("Failed to read SimpleTypes.tdml");
        let mut st_suite =
            TdmlTestSuite::parse_xml(&st_content).expect("Failed to parse SimpleTypes.tdml");
        // Target both intra-digit whitespace integer rejections and prohibited timezone formats.
        let target_st_tests = [
            // Signed and unsigned integer types rejecting intra-digit whitespace per DFDL §13.7.1.
            "whiteSpaceDuringValidInt",
            "whiteSpaceDuringValidShort",
            "whiteSpaceDuringValidByte",
            "whiteSpaceDuringValidLong",
            "whiteSpaceDuringValidUnsignedInt",
            "whiteSpaceDuringValidUnsignedShort",
            "whiteSpaceDuringValidUnsignedByte",
            "whiteSpaceDuringValidUnsignedLong",
            // Implicit dateTime pattern cases rejecting `-00:00` and named `GMT` timezone offsets.
            "dateTimeImplicitPatternFail2",
            "dateTimeImplicitPatternFail4",
        ];
        // Filter SimpleTypes.tdml down to the 10 target whitespace and implicit datetime fail cases.
        st_suite
            .test_cases
            .retain(|tc| target_st_tests.contains(&tc.name.as_str()));
        // Execute and assert all 10 cases pass (emitting expected Parse Errors).
        let st_report = TdmlRunner::run_suite_with_base_dir(&st_suite, "", st_path.parent());
        // Assert all 10 retained SimpleTypes cases pass with zero unexpected failures.
        assert_eq!(
            st_report.failed, 0,
            "Failures in SimpleTypes.tdml: {:?}",
            st_report.failure_messages
        );
        assert_eq!(st_report.passed, target_st_tests.len());

        // 2. Verify repType.tdml cross-namespace schema inclusion format inheritance.
        // Locate repType.tdml relative to crate root or workspace root.
        let rep_path = if Path::new("tests/daffodil/extensions/repType/repType.tdml").exists() {
            Path::new("tests/daffodil/extensions/repType/repType.tdml")
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/extensions/repType/repType.tdml")
        };
        // Parse repType.tdml and retain repType_different_namespaces_01.
        let rep_content = std::fs::read_to_string(rep_path).expect("Failed to read repType.tdml");
        let mut rep_suite =
            TdmlTestSuite::parse_xml(&rep_content).expect("Failed to parse repType.tdml");
        rep_suite
            .test_cases
            .retain(|tc| tc.name == "repType_different_namespaces_01");
        // Run with base_dir so cross-namespace included schema files resolve.
        let rep_report = TdmlRunner::run_suite_with_base_dir(&rep_suite, "", rep_path.parent());
        // Assert repType_different_namespaces_01 passes with zero failures.
        assert_eq!(
            rep_report.failed, 0,
            "Failures in repType.tdml: {:?}",
            rep_report.failure_messages
        );
        assert_eq!(rep_report.passed, 1);

        // 3. Verify enums.tdml bit-aligned representation types.
        // Locate enums.tdml relative to crate root or workspace root.
        let enum_path = if Path::new("tests/daffodil/extensions/enum/enums.tdml").exists() {
            Path::new("tests/daffodil/extensions/enum/enums.tdml")
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/extensions/enum/enums.tdml")
        };
        // Parse enums.tdml and retain repTypeAlignment (bit-aligned repType enumeration).
        let enum_content = std::fs::read_to_string(enum_path).expect("Failed to read enums.tdml");
        let mut enum_suite =
            TdmlTestSuite::parse_xml(&enum_content).expect("Failed to parse enums.tdml");
        enum_suite
            .test_cases
            .retain(|tc| tc.name == "repTypeAlignment");
        // Run and assert zero failures.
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
    /// Per DFDL v1.0 §12.1, `LeadingSkip` skips 1 bit first, then `AlignmentFill`
    /// pads 1 bit to reach the 2-bit boundary, consuming the 2-bit framing
    /// prefix before decoding the two 7-bit characters (total 16 bits, `LSBFirst`/`RTL`).
    ///
    /// # Verification
    /// Executes `alignmentPacked7BitASCII_04` from `ContentFramingProps.tdml` and asserts
    /// `failed == 0` and `passed == 1`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147)
    #[test]
    fn test_framing_leading_skip_and_alignment() {
        // Resolve ContentFramingProps.tdml relative to crate root or workspace root.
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
        // Read, parse, and filter ContentFramingProps.tdml to alignmentPacked7BitASCII_04.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read ContentFramingProps.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite
            .test_cases
            .retain(|tc| tc.name == "alignmentPacked7BitASCII_04");
        // Run the two-pass roundTrip test and verify 1 pass with 0 failures.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1);
    }

    /// Verify DFDL-2262 and all user-submitted regression cases in `UserSubmittedTests.tdml`.
    ///
    /// Per DFDL v1.0 §14.2.3 and §16.1, when `occursCountKind="expression"`, the number of
    /// occurrences is fixed by expression evaluation, so empty occurrences and their
    /// separators must never be suppressed as trailing. Also exercises the remaining 7 cases
    /// in `UserSubmittedTests.tdml` (`test_DFDL_782`, `test_prefix_separator_as_variable`,
    /// `test_DFDL_2399`, `textNumberPattern1`–`3`, and `test_DFDL_2586`).
    ///
    /// # Verification
    /// Executes all 8 test cases in `UserSubmittedTests.tdml` and asserts `failed == 0` and
    /// `passed == 8`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    fn test_dfdl_2262() {
        // Resolve UserSubmittedTests.tdml relative to crate root or workspace root.
        let path =
            if std::path::Path::new("tests/daffodil/usertests/UserSubmittedTests.tdml").exists() {
                std::path::Path::new("tests/daffodil/usertests/UserSubmittedTests.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/usertests/UserSubmittedTests.tdml",
                )
            };
        // Parse and run all 8 user-submitted test cases.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read UserSubmittedTests.tdml");
        let suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Emit any failure diagnostics before asserting all 8 pass.
        for msg in &report.failure_messages {
            eprintln!("[USER SUBMITTED FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 8);
    }

    /// Verify the `nadaParser` test case from `SequenceGroup.tdml`.
    ///
    /// Tests that an empty sequence inside an explicit-length complex element
    /// (`length=0`) parses cleanly without error into an empty infoset item, validating
    /// zero-length explicit framing and empty-sequence parser optimization.
    ///
    /// # Verification
    /// Asserts `failed == 0` and `passed == 1`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
    #[test]
    fn test_nada_parser() {
        // Resolve SequenceGroup.tdml relative to crate root or workspace root.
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
        // Parse SequenceGroup.tdml and filter to `nadaParser`.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read SequenceGroup.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| tc.name == "nadaParser");
        // Execute and assert clean parsing of the empty-sequence complex element.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[NADA PARSER FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1);
    }

    /// Verify the `SequenceGroupInitiatedContent.tdml` suite (10 cases) from DFDL Section 14.
    ///
    /// Validates that sequence groups with `dfdl:initiatedContent="yes"` discriminate
    /// zero-or-more (`occursCountKind="implicit"`) element occurrences once their initiator
    /// matches, while scalar, fixed-occurs, expression-occurs, and `minOccurs`-bound children
    /// do not establish a point of uncertainty or discriminate enclosing choices. Failed
    /// assertions or parse errors after discrimination fail without backtracking.
    ///
    /// # Verification
    /// Executes the full `SequenceGroupInitiatedContent.tdml` suite and asserts `failed == 0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
    #[test]
    fn test_sequence_group_initiated_content() {
        // Resolve SequenceGroupInitiatedContent.tdml across candidate test roots.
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
        // Read, parse, and execute all 10 initiated-content sequence tests.
        let tdml_content = std::fs::read_to_string(path)
            .expect("Failed to read SequenceGroupInitiatedContent.tdml");
        let suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Log any failures and total counts before asserting zero failures.
        for msg in &report.failure_messages {
            eprintln!("[SEQ DISC FAILURE] {}", msg);
        }
        eprintln!(
            "[SEQ DISC TOTAL] passed={}, failed={}",
            report.passed, report.failed
        );
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
    }

    /// Verify the `ChoiceGroupInitiatedContent.tdml` suite (23 cases) from DFDL Section 15.
    ///
    /// Validates that choice groups (`<xs:choice>`) with `dfdl:initiatedContent="yes"`
    /// discriminate the selected branch or choice-array occurrence as soon as its initiator
    /// matches, and that subsequent parse errors inside a discriminated branch do not
    /// backtrack to alternate choice branches.
    ///
    /// # Verification
    /// Executes the full `ChoiceGroupInitiatedContent.tdml` suite and asserts `failed == 0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
    #[test]
    fn test_choice_group_initiated_content() {
        // Resolve ChoiceGroupInitiatedContent.tdml across candidate test roots.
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
        // Read, parse, and execute all 23 initiated-content choice tests.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read ChoiceGroupInitiatedContent.tdml");
        let suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Log any failures and total counts before asserting zero failures.
        for msg in &report.failure_messages {
            eprintln!("[CHOICE INIT FAILURE] {}", msg);
        }
        eprintln!(
            "[CHOICE INIT TOTAL] passed={}, failed={}",
            report.passed, report.failed
        );
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
    }

    /// Verify `hexBinaryLengthKindPattern01` from `PatternTests.tdml`.
    ///
    /// Validates `dfdl:lengthKind="pattern"` on `xs:hexBinary` elements using regex patterns
    /// scanned over raw binary bytes interpreted under the element's character encoding
    /// (such as `ISO-8859-1`).
    ///
    /// # Verification
    /// Asserts `failed == 0` and `passed == 1`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155)
    #[test]
    fn test_hex_binary_length_kind_pattern_01() {
        // Resolve PatternTests.tdml relative to crate root or workspace root.
        let path = if std::path::Path::new("tests/daffodil/section12/lengthKind/PatternTests.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section12/lengthKind/PatternTests.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section12/lengthKind/PatternTests.tdml",
            )
        };
        // Parse PatternTests.tdml and retain only `hexBinaryLengthKindPattern01`.
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read PatternTests.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite
            .test_cases
            .retain(|tc| tc.name == "hexBinaryLengthKindPattern01");
        // Run and assert the hexBinary pattern case passes.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[HEX PATTERN FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1);
    }

    /// Verify `pl_text_string_txt_chars_padding` from `PrefixedTests.tdml`.
    ///
    /// Tests that `dfdl:lengthKind="prefixed"` elements whose `dfdl:prefixLengthType`
    /// specifies padded text numbers (for example `dfdl:textNumberPadCharacter="X"`) strip
    /// pad characters before decoding the numeric prefix length.
    ///
    /// # Verification
    /// Asserts `failed == 0` and `passed == 1`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
    /// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162)
    #[test]
    fn test_pl_text_string_txt_chars_padding() {
        // Resolve PrefixedTests.tdml relative to crate root or workspace root.
        let path = if std::path::Path::new("tests/daffodil/section12/lengthKind/PrefixedTests.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section12/lengthKind/PrefixedTests.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml",
            )
        };
        // Parse PrefixedTests.tdml and retain only `pl_text_string_txt_chars_padding`.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read PrefixedTests.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite
            .test_cases
            .retain(|tc| tc.name == "pl_text_string_txt_chars_padding");
        // Run and verify clean prefixed-length padding decode.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[PREFIX PADDING FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1);
    }

    /// Run the full `PrefixedTests.tdml` suite (143 cases) to verify all `dfdl:lengthKind="prefixed"` features.
    ///
    /// Covers text and binary prefix types, `bytes`/`bits`/`characters` length units,
    /// `dfdl:prefixIncludesPrefixLength="yes"|"no"`, padded prefixes, nilled elements, and
    /// unparser prefix-length computation.
    ///
    /// # Verification
    /// Executes all cases in `PrefixedTests.tdml` and asserts `failed == 0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
    #[test]
    fn test_prefixed_tests_suite() {
        // Resolve PrefixedTests.tdml relative to crate root or workspace root.
        let path = if std::path::Path::new("tests/daffodil/section12/lengthKind/PrefixedTests.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section12/lengthKind/PrefixedTests.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml",
            )
        };
        // Read, parse, and execute all 143 prefixed-length test cases.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read PrefixedTests.tdml");
        let suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Log any failures and summary totals before asserting zero failures.
        for msg in &report.failure_messages {
            eprintln!("[PREFIXED SUITE FAILURE] {}", msg);
        }
        eprintln!(
            "[PREFIXED SUITE TOTAL] passed={}, failed={}",
            report.passed, report.failed
        );
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
    }

    /// Verifies DFDL §16.1 conformance: when `dfdl:occursCountKind="parsed"`, the element
    /// is parsed dynamically until a processing error occurs.
    ///
    /// Consequently, the element behaves as a dynamic array regardless of whether XSD
    /// `maxOccurs` is `1` or `unbounded`, permitting 1-based indexing in DPath expressions
    /// such as `/ex:e1/ex:password[1]`, including references into hidden groups.
    ///
    /// # Verification
    /// Runs `hiddenDataExpression` and `hiddenDataExpression2` from `expressions.tdml`,
    /// asserting `failed == 0` and `passed == 2`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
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
        // Exactly 2 cases (`hiddenDataExpression`, `hiddenDataExpression2`) must pass.
        assert_eq!(report.passed, 2);
    }

    /// Verifies DFDL §3.2 / §7.1 conformance: `xs:appinfo` elements without a valid DFDL source
    /// attribute (`http://www.ogf.org/dfdl/` or `http://www.ogf.org/dfdl/dfdl-1.0/`) must NOT
    /// have their contents interpreted as DFDL annotations.
    ///
    /// When an `xs:appinfo` annotation has no `source` attribute (or a non-DFDL source URI such as
    /// Schematron), its inner elements (such as `dfdl:discriminator` or non-DFDL markers) are
    /// ignored by the DFDL processor, preventing unwarranted discriminator or parse failures.
    ///
    /// # Verification
    /// Executes `missing_appinfo_source` and `missing_appinfo_source_nondfdl` from
    /// `SchemaDefinitionErrors.tdml`, asserting `failed == 0` and `passed == 2`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048)
    /// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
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
        // Exactly 2 cases (`missing_appinfo_source`, `missing_appinfo_source_nondfdl`) must pass.
        assert_eq!(report.passed, 2);
    }

    /// Verifies case-insensitive delimiter matching (`dfdl:ignoreCase="yes"`) in `DelimiterProperties.tdml`.
    ///
    /// Executes `delims_ignorecase_02`, where mixed-case initiators (`iiXX`), separators (`ss`/`SS`),
    /// and terminators (`YYtt`) in the input payload (`iiXXaa1ssaa2SSaa3ssaa4YYtt`) must match
    /// case-insensitively without consuming payload data or failing delimiter termination.
    ///
    /// # Verification
    /// Asserts `failed == 0` for `delims_ignorecase_02`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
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
        // Execute suite with base directory and log any diagnostic messages on failure.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        println!("Failure messages: {:?}", report.failure_messages);
        // Assert case-insensitive delimiter matching passes with zero failures.
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
    }

