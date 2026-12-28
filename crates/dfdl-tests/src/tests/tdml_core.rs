//! Core TDML conformance and full Apache Daffodil official TDML suite tests.
//!
//! # Architecture Role
//!
//! Executes both focused regression TDML suites and the full Apache Daffodil
//! official TDML conformance corpus via `TdmlRunner` and `TdmlTestSuite`.
//! Smaller unit-style TDML tests validate specific DFDL 1.0 subsystems
//! (`dfdl:valueLength` on delimited `xs:hexBinary`, section 17 calculated-value
//! properties, delimiter handling, optional elements with separators, regular
//! expressions, and invalid top-level annotations), while
//! `run_apache_daffodil_official_tdml_suite_impl` walks the entire Daffodil
//! section tree, aggregates failure-cluster diagnostics, and enforces strict
//! pass/xfail accounting gates.
//!
//! # Key Invariants
//!
//! - Every suite invocation supplies a fallback `<xs:schema>` with a baseline
//!   `<dfdl:format>` (`bigEndian`, `mostSignificantBitFirst`, `alignment="1"`,
//!   `representation="text"`, `encoding="UTF-8"`) for TDML cases that reference
//!   default schema definitions.
//! - Relative schema imports and external document parts resolve relative to the
//!   `.tdml` file's parent directory when invoked via
//!   `TdmlRunner::run_suite_with_base_dir`.
//! - Known malformed upstream fixtures (`section00/general/hasDocType.tdml` and
//!   `section07/escapeScheme/escapeScheme.tdml`) are tracked explicitly and
//!   counted as skipped rather than failing XML parsing.
//! - Full unfiltered runs and the `multiFile.tdml` smoke run require zero
//!   unexpected failures across every diagnostic category and enforce
//!   `total_passed + total_xfailed == total_cases`.
//!
//! # Corpus Runner Pipeline
//!
//! ```text
//! tests/daffodil/**/*.tdml
//!   │
//!   ├─► collect_tdml_files (excludes conformance_reporter_test.tdml)
//!   ├─► override_file_filter / TDML_FILE_FILTER
//!   ├─► TdmlTestSuite::parse_xml
//!   │     ├─ Err in KNOWN_MALFORMED_UPSTREAM_TDML_FILES ─► known_malformed_skipped += 1
//!   │     └─ Err (unexpected) ────────────────────────────► xml_parse_errors
//!   ├─► TDML_FILTER (retains matching tc.name)
//!   ├─► TdmlRunner::run_suite_with_base_dir(suite, default_schema, parent_dir)
//!   └─► Failure Classifier (7 top-level categories, 7 parse sub-clusters)
//!         └─► Summary + Top-N Clusters to stderr ─► Strict Gate Assertions
//! ```
//!
//! # Fallback Schema Convention
//!
//! Several standalone TDML fixtures rely on the runner supplying a default
//! `<xs:schema>` for cases that omit inline schemas or test runner defaults.
//! Each test defines a UTF-8, big-endian, MSB-first, 1-byte-aligned fallback
//! schema (most including a comma-separated `Record` with 2-character `Tag`
//! and `Val` `xs:int` fields) matching the legacy harness convention.
//!
//! # Diagnostic Clustering Taxonomy
//!
//! The corpus runner partitions every `TdmlReport::failure_messages` entry into
//! mutually exclusive top-level categories:
//! 1. Schema compilation rejections (`failed schema compilation`).
//! 2. Unexpected parse execution failures (`unexpectedly failed parse`), further
//!    subdivided into unsupported expressions/functions, unsupported
//!    types/formatters, delimiter mismatches, bitstream EOF/underflow, choice
//!    branch failures, array bounds/occurs failures, and other parse errors.
//! 3. Expected error not raised (`expected parse/unparse error but succeeded`).
//! 4. Infoset verification mismatches (`infoset mismatch`).
//! 5. Unparse execution or byte-comparison failures (`unparse failed` /
//!    `unparse output bytes mismatch`).
//! 6. Diagnostic or validation substring mismatches (`error message mismatch` /
//!    `validation error mismatch`).
//! 7. Uncategorized failures not matched by the rules above.
//!
//! # Suite Inventory
//!
//! | Test / Helper | Target Fixture | DFDL 1.0 Focus |
//! |---|---|---|
//! | `test_valuelength_delimited_hexbinary_tdml` | `section23/dfdl_expressions/valueLength.tdml` | `dfdl:valueLength` on delimited `xs:hexBinary` |
//! | `test_aq000_tdml` | `section17/calc_value_properties/AQ.tdml` | Calculated value properties (`AQ000`) |
//! | `test_computed_length_prefixed_tdml` | `section17/calc_value_properties/computedLengthFields.tdml` | Prefixed / computed field lengths |
//! | `test_official_tdml_conformance_suite` | `tests/official_conformance.tdml` | Embedded baseline TDML conformance suite |
//! | `test_delimiters_conformance_tdml_suite` | `tests/delimiters/delimiters_conformance.tdml` | Delimiter scanning and `base_dir` resolution |
//! | `test_apache_daffodil_official_tdml_suite` | `tests/daffodil/**/*.tdml` | Full Apache Daffodil TDML corpus (`>= 4600` pass gate) |
//! | `test_apache_daffodil_official_tdml_suite_smoke` | `section06/namespaces/multiFile.tdml` | Fast multi-file namespace smoke check |
//! | `test_apache_daffodil_official_tdml_suite_reporter_coverage` | `conformance_reporter_test.tdml` | Diagnostic clustering and report formatting coverage |
//! | `test_optional_with_separators_case` | `section16/array_optional_elem/ArrayOptionalElem.tdml` | Optional elements and implicit-occurs separators |
//! | `test_regular_expressions_requested_cases` | `section24/regular_expressions/RegularExpressions.tdml` | Regex patterns and `dfdl:assert` patterns |
//! | `test_toplevel_annotation_invalid_02_case` | `section06/namespaces/namespaces.tdml` | Invalid top-level annotations and namespace errors |
//!
//! # Environment Controls
//!
//! - `TDML_FILE_FILTER`: Substring filter on `.tdml` paths during corpus runs
//!   (overridden by `override_file_filter` when `Some(...)`).
//! - `TDML_FILTER`: Substring filter on `TdmlTestCase::name`. Setting this
//!   disables the strict unfiltered corpus gate.
//! - `TDML_DEBUG`: When set to any value, logs every visited `.tdml` path and
//!   every raw failure message to `stderr` as suites execute.
//!
//! # Accounting & XFail Policy
//!
//! `TdmlRunner` partitions every executed test case into one of three disjoint
//! outcomes (`passed`, `xfailed`, or `failed`), where `xfailed` reflects curated
//! upstream Daffodil TDML suite defects tracked in `crate::tdml`. Targeted
//! regression tests in this module assert `report.xfailed == 0` and
//! `report.failed == 0` so regressions cannot hide behind xfail rules, while the
//! full Apache Daffodil corpus asserts `total_failed == 0`, lossless accounting
//! (`total_passed + total_xfailed == total_cases`), and `total_passed >= 4600`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Namespaces and DFDL annotation syntax).
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL annotations, assertions, and diagnostics).
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Properties for delimiters).
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length kinds and `dfdl:length`).
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups and separators).
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and optional elements).
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated value properties).
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Conformance).
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (DFDL expression language and `dfdl:valueLength`).
//! - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Regular expressions).
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (TDML test suite format and runner semantics).
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (XML syntax and DOCTYPE constraints).
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Schema structure and top-level annotation placement).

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
use dfdl_core::spec::{ConformanceLevel, FeatureProfile, DFDL_1_0_BASELINE};
use dfdl_core::types::{BitOffset, ByteOffset, InfosetPath, QName, SourceLocation};
use dfdl_core::util::{
    checked_add_usize, checked_div_usize, checked_mul_usize, get_checked, get_slice_checked,
};
use dfdl_sir::types::NodeId;
use dfdl_xml::limits::XmlReaderLimits;
use dfdl_xml::{XmlEvent, XmlReader};

/// Verifies `dfdl:valueLength` evaluation on delimited `xs:hexBinary` elements.
///
/// Parses the embedded Apache Daffodil `valueLength.tdml` suite, retains the
/// `valueLengthDelimitedHexBinary2` and `valueLengthDelimitedHexBinary3`
/// test cases, and executes them via `TdmlRunner::run_suite`. These cases
/// exercise byte-length reporting for binary hex payloads framed by
/// delimiters rather than explicit byte counts.
///
/// # Method & Scope
///
/// Loads `tests/daffodil/section23/dfdl_expressions/valueLength.tdml` at
/// compile time via `include_str!`, filters `suite.test_cases` to the two
/// delimited hexBinary cases, and runs them with `TdmlRunner::run_suite`.
/// Passing this test guarantees `dfdl:valueLength(..., 'bytes')` accounts
/// accurately for raw hex-encoded octets up to the enclosing delimiter.
///
/// # Assertions
///
/// - Confirms the retained filter selects exactly 2 test cases (`report.total == 2`).
/// - Asserts zero failures (`report.failed == 0`) and 2 passes (`report.passed == 2`).
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple types including `xs:hexBinary`).
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Delimited length kind).
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (`dfdl:valueLength` expression function).
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (TDML test suite execution).
#[test]
fn test_valuelength_delimited_hexbinary_tdml() {
    use crate::tdml::{TdmlRunner, TdmlTestSuite};

    // Fallback schema supplied to the TDML runner for suites without an inline schema override.
    // Uses big-endian, MSB-first, 1-byte alignment, and UTF-8 text encoding defaults.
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

    // Arrange: load and parse the embedded Daffodil section 23 valueLength TDML fixture.
    let tdml_content =
        include_str!("../../tests/daffodil/section23/dfdl_expressions/valueLength.tdml");
    // Panic immediately with parser diagnostics if the static TDML fixture fails to parse.
    let mut suite = match TdmlTestSuite::parse_xml(tdml_content) {
        Ok(s) => s,
        Err(e) => panic!("Failed to parse valueLength.tdml: {:?}", e),
    };
    // Filter down to the two delimited hexBinary valueLength regression cases.
    suite.test_cases.retain(|tc| {
        tc.name == "valueLengthDelimitedHexBinary2" || tc.name == "valueLengthDelimitedHexBinary3"
    });
    // Act: execute the retained cases using the fallback schema.
    let report = TdmlRunner::run_suite(&suite, default_schema);
    // Assert: verify exact case count, zero failures, and 100% pass rate (no xfails).
    assert_eq!(report.total, 2, "Expected 2 retained test cases");
    // Verify zero failures with detailed failure messages on regression.
    assert_eq!(
        report.failed, 0,
        "valueLengthDelimitedHexBinary tests failed: {:?}",
        report.failure_messages
    );
    // Confirm both retained cases passed directly without xfail fallback.
    assert_eq!(report.passed, 2);
}

/// Executes the `AQ000` regression test from Apache Daffodil section 17 `AQ.tdml`.
///
/// Parses the embedded `AQ.tdml` suite, retains the `AQ000` test case, and
/// validates calculated-value property behavior under `TdmlRunner::run_suite`.
///
/// # Scope
///
/// Isolates `AQ000` from `section17/calc_value_properties/AQ.tdml` so
/// section 17 calculated-value regressions can be diagnosed independently
/// of the full corpus run.
///
/// # Assertions
///
/// - Asserts `report.failed == 0` with empty failure diagnostics.
/// - Asserts `report.passed == 1`.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated value properties).
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (DFDL expressions in calculated fields).
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (TDML test execution).
#[test]
fn test_aq000_tdml() {
    use crate::tdml::{TdmlRunner, TdmlTestSuite};

    // Fallback schema supplied to the TDML runner for cases relying on external defaults.
    // Defines a 2-field comma-delimited Record element (`Tag`, `Val`).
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

    // Arrange: parse section 17 AQ.tdml and isolate the `AQ000` test case.
    let tdml_content = include_str!("../../tests/daffodil/section17/calc_value_properties/AQ.tdml");
    // Fail fast if the embedded XML fixture cannot be decoded into a `TdmlTestSuite`.
    let mut suite = match TdmlTestSuite::parse_xml(tdml_content) {
        Ok(s) => s,
        Err(e) => panic!("Failed to parse AQ.tdml: {:?}", e),
    };
    // Retain only the targeted `AQ000` case before invoking the runner.
    suite.test_cases.retain(|tc| tc.name == "AQ000");
    // Act: run the single retained test case.
    let report = TdmlRunner::run_suite(&suite, default_schema);
    // Assert: `AQ000` passes without failures or xfail fallbacks.
    assert_eq!(
        report.failed, 0,
        "AQ000 failed in report: {:?}",
        report.failure_messages
    );
    // Confirm the single retained case passed directly.
    assert_eq!(report.passed, 1);
}

/// Runs the full `computedLengthFields.tdml` suite from Apache Daffodil section 17.
///
/// Exercises computed length expressions and calculated value properties
/// across all test cases defined in `computedLengthFields.tdml`, verifying
/// both parsing and unparsing behavior where specified by the suite.
///
/// # Scope
///
/// Covers every test case in `section17/calc_value_properties/computedLengthFields.tdml`
/// without filtering, ensuring prefixed/computed length fields round-trip
/// cleanly without any `xfailed` workarounds.
///
/// # Assertions
///
/// - Asserts `report.failed == 0`.
/// - Asserts `report.passed == suite.test_cases.len()` (every case passes without xfail).
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (Prefixed length kind).
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated value properties).
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Expression evaluation for computed lengths).
#[test]
fn test_computed_length_prefixed_tdml() {
    use crate::tdml::{TdmlRunner, TdmlTestSuite};

    // Fallback schema supplied to the TDML runner for cases without an explicit embedded schema.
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

    // Arrange: load and parse the embedded computed-length TDML suite.
    let tdml_content = include_str!(
        "../../tests/daffodil/section17/calc_value_properties/computedLengthFields.tdml"
    );
    // Decode the TDML XML document into structured test cases.
    let suite = match TdmlTestSuite::parse_xml(tdml_content) {
        Ok(s) => s,
        Err(e) => panic!("Failed to parse computedLengthFields.tdml: {:?}", e),
    };
    // Act: execute every test case in the suite.
    let report = TdmlRunner::run_suite(&suite, default_schema);
    // Assert: all cases pass with zero failures and zero xfails.
    assert_eq!(
        report.failed, 0,
        "computedLengthFields.tdml failed in report: {:?}",
        report.failure_messages
    );
    // Verify every parsed test case in `computedLengthFields.tdml` passed directly.
    assert_eq!(report.passed, suite.test_cases.len());
}

/// Executes the curated `official_conformance.tdml` test suite.
///
/// Parses the embedded `official_conformance.tdml` suite and runs all cases
/// against a fallback comma-separated `Record(Tag, Val)` schema configured
/// with `lengthKind="delimited"` and UTF-8 text representation.
///
/// # Assertions
///
/// - Prints any failure messages to `stderr` for immediate CI diagnostics.
/// - Asserts `report.failed == 0` and `report.passed > 0`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Delimited and explicit lengths).
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups with `dfdl:separator`).
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (DFDL conformance).
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (TDML test execution).
#[test]
fn test_official_tdml_conformance_suite() {
    use crate::tdml::{TdmlRunner, TdmlTestSuite};

    // Arrange: parse the embedded official conformance TDML XML.
    let tdml_content = include_str!("../../tests/official_conformance.tdml");
    // Fail fast if the static conformance suite XML is malformed.
    let suite = match TdmlTestSuite::parse_xml(tdml_content) {
        Ok(s) => s,
        Err(e) => panic!("Failed to parse official TDML test suite XML: {:?}", e),
    };

    // Fallback schema defining a comma-separated two-field Record with delimited default lengthKind.
    // The sequence sets explicit `dfdl:representation="text"` alongside `dfdl:separator=","`.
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

    // Act: run all test cases in `official_conformance.tdml`.
    let report = TdmlRunner::run_suite(&suite, default_schema);

    // Emit failure details before asserting so test logs capture every failing case.
    for failure in &report.failure_messages {
        eprintln!("[TDML Failure] {}", failure);
    }

    // Assert: zero failures and non-zero passing test cases.
    assert_eq!(
        report.failed, 0,
        "TDML Conformance Suite failed {} / {} test cases",
        report.failed, report.total
    );
    // Guard against vacuously passing on an empty suite.
    assert!(
        report.passed > 0,
        "TDML Conformance Suite ran zero test cases"
    );
}

/// Executes the delimiter conformance TDML suite under `tests/delimiters/`.
///
/// Parses `delimiters_conformance.tdml` and invokes
/// `TdmlRunner::run_suite_with_base_dir` with `path.parent()` so any external
/// schema or document-part references resolve relative to `tests/delimiters/`.
///
/// # Assertions
///
/// - Prints any failure diagnostics to `stderr`.
/// - Asserts `report.failed == 0` and `report.passed > 0`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Properties for delimiters: initiator, terminator, separator).
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence separators).
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (TDML `base_dir` resolution).
#[test]
fn test_delimiters_conformance_tdml_suite() {
    use crate::tdml::{TdmlRunner, TdmlTestSuite};

    // Arrange: parse the embedded delimiter conformance TDML XML.
    let tdml_content = include_str!("../../tests/delimiters/delimiters_conformance.tdml");
    // Panic immediately if the delimiter TDML suite fails XML decoding.
    let suite = match TdmlTestSuite::parse_xml(tdml_content) {
        Ok(s) => s,
        Err(e) => panic!("Failed to parse Delimiters TDML test suite XML: {:?}", e),
    };

    // Minimal fallback schema establishing default text/UTF-8/delimited formatting.
    // Suites in `delimiters_conformance.tdml` supply their own elements via embedded or external schemas.
    let default_schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8" lengthKind="delimited"/>
</xs:schema>"#;

    // Act: pass `tests/delimiters` as `base_dir` for relative resource lookup.
    let path = std::path::Path::new("tests/delimiters/delimiters_conformance.tdml");
    let report = TdmlRunner::run_suite_with_base_dir(&suite, default_schema, path.parent());

    // Log any unexpected failures to stderr prior to asserting.
    for failure in &report.failure_messages {
        eprintln!("[Delimiters TDML Failure] {}", failure);
    }

    // Assert: all delimiter conformance cases pass without failure.
    assert_eq!(
        report.failed, 0,
        "Delimiters TDML Conformance Suite failed {} / {} test cases: {:?}",
        report.failed, report.total, report.failure_messages
    );
    // Ensure at least one test case executed and passed.
    assert!(
        report.passed > 0,
        "Delimiters TDML Conformance Suite ran zero test cases"
    );
}

/// Discovers, runs, classifies failures, and validates the Apache Daffodil TDML corpus.
///
/// Serves as the shared implementation for the full corpus test, the fast
/// multi-file namespace smoke test, and the reporter-coverage test.
///
/// # Arguments
///
/// * `override_file_filter` - Optional `.tdml` path relative to the Daffodil
///   fixtures root (`tests/daffodil` or `crates/dfdl-tests/tests/daffodil`).
///   - When `Some(rel)` points to an existing file, only that single suite
///     is queued directly; otherwise, recursive discovery runs and
///     `TDML_FILE_FILTER` / `override_file_filter` substring matching applies.
///   - When `None`, `TDML_FILE_FILTER` (if set) filters discovered suites,
///     and `TDML_FILTER` (if set) filters individual test case names.
///
/// # Environment Variables
///
/// * `TDML_FILTER` - Substring filter applied to `tc.name` within each suite.
/// * `TDML_FILE_FILTER` - Substring filter applied to `.tdml` paths when
///   `override_file_filter` is `None`.
/// * `TDML_DEBUG` - When present, prints each executed suite path and every
///   raw failure message to `stderr`.
///
/// # Failure Classification & Reporting
///
/// Classifies every reported failure string into 7 top-level categories
/// (schema compilation, unexpected parse error, infoset mismatch, expected
/// error not raised, unparse failure, error message diff, and other), with
/// parse errors further partitioned into 7 sub-clusters (unsupported
/// expressions/functions, unsupported types/formatters, delimiter
/// mismatches, bitstream EOF/underflow, choice failures, array bounds, and
/// other parse errors). Prints summary totals, percentages, top-N cluster
/// frequency tables, and bounded diagnostic sample lists to `stderr`.
///
/// # Cluster Normalization Rules
///
/// - Schema compilation, expression, type, delimiter, other-parse, and
///   unparse errors strip runner prefixes up to `"DFDLError {"` when
///   present so identical engine errors group regardless of test name.
/// - `"Insufficient text data for explicit length scalar"` and
///   `"Insufficient binary data for primitive scalar"` retain the quoted
///   test name (`msg.split('\'').nth(1)`) in `[...]` to distinguish fields.
/// - Bitstream EOF/underflow errors group by `<section>/<suite.tdml>` to
///   reveal which corpus section lacks fixture coverage or framing support.
/// - `"Left over data remaining"` parse errors are routed to a dedicated
///   `leftover_sample_tests` buffer separate from `other_parse_sample_tests`.
/// - Infoset mismatches group by `<suite.tdml>` filename.
/// - Expected-error-not-raised samples skip `TestLayers` suites to keep
///   non-layer diagnostic regressions visible within the 120-entry cap.
///
/// # Panics
///
/// Panics if zero suites execute, zero total cases run, or zero cases pass.
/// When running unfiltered (`override_file_filter.is_none() && test_filter.is_none()`)
/// or in smoke mode (`override_file_filter == Some("section06/namespaces/multiFile.tdml")`),
/// additionally panics on any I/O read error, unexpected XML parse error,
/// non-zero failure count in any category, accounting mismatch
/// (`passed + xfailed != total`), or when unfiltered `total_passed < 4600`.
///
/// # Normative References
///
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Conformance).
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (TDML test suite schema and semantics).
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (DTD/DOCTYPE rejection in malformed fixtures).
fn run_apache_daffodil_official_tdml_suite_impl(override_file_filter: Option<&str>) {
    use crate::tdml::{TdmlRunner, TdmlTestSuite};
    use std::fs;
    use std::path::Path;

    // Baseline schema passed to `TdmlRunner::run_suite_with_base_dir` for suites lacking inline schema defaults.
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

    /// Recursively collects `.tdml` fixture paths under `dir`, excluding the
    /// synthetic `conformance_reporter_test.tdml` fixture.
    ///
    /// # Behavior
    ///
    /// Walks `dir` depth-first via `std::fs::read_dir`. Unreadable entries
    /// or directories are skipped silently so partial directory permissions
    /// do not panic before the suite-level `suites_executed > 0` assertion.
    ///
    /// # Exclusions
    ///
    /// Skips `conformance_reporter_test.tdml` because that fixture injects
    /// synthetic failure cases to test the diagnostic clustering reporter
    /// (`test_apache_daffodil_official_tdml_suite_reporter_coverage`).
    ///
    /// # Arguments
    ///
    /// * `dir` - Directory currently being traversed.
    /// * `files` - Accumulator populated with discovered `.tdml` file paths.
    fn collect_tdml_files(dir: &Path, files: &mut Vec<std::path::PathBuf>) {
        // Silently ignore unreadable subdirectories; suite-level assertions catch empty discovery.
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    // Recurse into nested section/topic directories.
                    collect_tdml_files(&path, files);
                } else if path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|name| {
                        name != "conformance_reporter_test.tdml"
                            && (name.ends_with(".tdml") || name.ends_with(".tdml.xml"))
                    })
                {
                    // Discover both `.tdml` and `.tdml.xml` suites while excluding the
                    // synthetic failure-reporter fixture from normal corpus discovery (`AUD-H09`).
                    files.push(path);
                }
            }
        }
    }

    // Resolve the Daffodil TDML root whether invoked from crate root (`crates/dfdl-tests`) or workspace root.
    // Defaults to `"tests/daffodil"` if neither probe succeeds so downstream assertions report the expected path.
    let base_dir = if Path::new("tests/daffodil").exists() {
        Path::new("tests/daffodil")
    } else if Path::new("crates/dfdl-tests/tests/daffodil").exists() {
        Path::new("crates/dfdl-tests/tests/daffodil")
    } else {
        Path::new("tests/daffodil")
    };

    // Queue either the explicitly requested file (if it exists directly) or the full discovered tree.
    let mut tdml_files = Vec::new();
    if let Some(ff) = override_file_filter {
        let specific = base_dir.join(ff);
        if specific.exists() {
            // Fast-path single-file execution (also allows running `conformance_reporter_test.tdml` directly).
            tdml_files.push(specific);
        } else {
            // Fall back to full discovery so substring filtering below can match partial paths.
            collect_tdml_files(base_dir, &mut tdml_files);
        }
    } else {
        // Unfiltered mode: discover all `.tdml` suites across every section directory.
        collect_tdml_files(base_dir, &mut tdml_files);
    }

    // Upstream Daffodil TDML fixtures that are intentionally non-well-formed XML (e.g. DOCTYPE declarations).
    // `hasDocType.tdml` tests DTD/DOCTYPE rejection per XML 1.0 + DFDL security policy;
    // `escapeScheme.tdml` carries upstream malformed XML in the imported corpus snapshot.
    const KNOWN_MALFORMED_UPSTREAM_TDML_FILES: &[&str] = &[
        "section00/general/hasDocType.tdml",
        "section07/escapeScheme/escapeScheme.tdml",
    ];

    // Global execution counters across all queued TDML suites:
    // - `total_passed`: cases meeting expected infoset, output bytes, or error criteria directly.
    // - `total_xfailed`: cases covered by curated upstream-defect entries in `tdml::upstream_defects`.
    // - `total_failed`: unexpected failures across all executed cases.
    // - `total_cases`: sum of `report.total` across executed suites.
    // - `suites_executed`: count of suites with >= 1 retained test case.
    // - `known_malformed_skipped`: count of allowlisted malformed XML files skipped during parsing.
    // - `io_read_errors` / `xml_parse_errors`: unexpected file-read or XML-parse failures.
    let mut total_passed = 0usize;
    let mut total_xfailed = 0usize;
    let mut total_failed = 0usize;
    let mut actual_failed_map: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    let mut total_cases = 0usize;
    let mut suites_executed = 0usize;
    let mut known_malformed_skipped = 0usize;
    let mut io_read_errors: Vec<String> = Vec::new();
    let mut xml_parse_errors: Vec<String> = Vec::new();

    // Top-level failure category counters and parse-error sub-category counters.
    // Every failure message increments exactly one `cat_*` counter, and every
    // `cat_parse_unexpected_error` increments exactly one `parse_sub_*` counter.
    // Category 1: schema compilation rejection count.
    let mut cat_schema_compilation = 0usize;
    // Category 2: unexpected runtime parse failure count (sum of `parse_sub_*`).
    let mut cat_parse_unexpected_error = 0usize;
    // Sub-cluster 2a: unsupported DFDL/XPath expression or function failures.
    let mut parse_sub_unsupported_fn = 0usize;
    // Sub-cluster 2b: unsupported simple type or formatter failures.
    let mut parse_sub_unsupported_type = 0usize;
    // Sub-cluster 2c: delimiter/separator/initiator/terminator mismatches.
    let mut parse_sub_delimiter_mismatch = 0usize;
    // Sub-cluster 2d: bitstream EOF or underflow errors.
    let mut parse_sub_eof = 0usize;
    // Sub-cluster 2e: `xs:choice` branch resolution failures.
    let mut parse_sub_choice_failed = 0usize;
    // Sub-cluster 2f: array occurrence (`minOccurs`/`maxOccurs`) bound failures.
    let mut parse_sub_array_bounds = 0usize;
    // Sub-cluster 2g: all remaining parse errors (insufficient data, leftover bytes, etc.).
    let mut parse_sub_other = 0usize;

    // Remaining top-level failure category counters (categories 3–7 in the report).
    // Category 4: negative test expected a parse/unparse error that was not raised.
    let mut cat_expected_error_succeeded = 0usize;
    // Category 3: parsed infoset tree or typed values mismatched the TDML expectation.
    let mut cat_infoset_mismatch = 0usize;
    // Category 5: unparse execution failed or emitted bytes differing from reference data.
    let mut cat_unparse_failure = 0usize;
    // Category 6: expected error/validation substring did not match emitted diagnostic.
    let mut cat_error_msg_mismatch = 0usize;
    // Category 7: uncategorized failures not matched by categories 1–6.
    let mut cat_other = 0usize;

    // Deterministic `BTreeMap` frequency tables and bounded sample vectors for diagnostic reporting.
    // `BTreeMap` guarantees deterministic sort ties across runs; sample vectors are bounded
    // (25 to 200 entries) so large failure runs remain readable without flooding CI logs.
    let mut sample_messages: Vec<String> = Vec::new();
    // Counts bitstream EOF/underflow failures keyed by `<section>/<suite.tdml>`.
    let mut eof_clusters: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    // Counts uncategorized parse errors keyed by normalized error string (plus `[case]` for insufficient data).
    let mut other_parse_clusters: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    // Counts unsupported expression/function errors keyed by normalized `DFDLError` string.
    let mut expr_unsupported_clusters: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    // Counts schema compilation failures keyed by normalized `DFDLError` string.
    let mut schema_compilation_clusters: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    // Counts missed negative-test errors keyed by expected error description.
    let mut expected_error_clusters: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    // Counts delimiter/separator/initiator/terminator failures keyed by normalized error string.
    let mut delim_clusters: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    // Up to 40 raw delimiter failure messages for triage.
    let mut delim_sample_tests: Vec<String> = Vec::new();
    // Counts unsupported simple-type/formatter failures keyed by normalized error string.
    let mut unsupported_type_clusters: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    // Up to 80 raw unsupported-type failure messages annotated with suite filename.
    let mut unsupported_type_sample_tests: Vec<String> = Vec::new();
    // Up to 50 trailing-unconsumed-data parse failure messages.
    let mut leftover_sample_tests: Vec<String> = Vec::new();
    // Up to 50 miscellaneous parse failure messages (excluding leftover data).
    let mut other_parse_sample_tests: Vec<String> = Vec::new();
    // Up to 200 schema compilation failure messages annotated with suite filename.
    let mut schema_sample_tests: Vec<String> = Vec::new();
    // Up to 120 missed-expected-error failure messages (excluding `TestLayers`).
    let mut expected_sample_tests: Vec<String> = Vec::new();
    // Counts unparse errors and byte-mismatch failures keyed by normalized error or literal label.
    let mut unparse_failure_clusters: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    // Up to 120 unparse failure messages annotated with suite filename.
    let mut unparse_sample_tests: Vec<String> = Vec::new();
    // Counts infoset mismatches grouped by `.tdml` filename.
    let mut infoset_clusters: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    // Up to 30 raw infoset-mismatch failure messages.
    let mut infoset_sample_tests: Vec<String> = Vec::new();
    // Up to 200 error-message or validation-message substring mismatch samples.
    let mut error_msg_sample_tests: Vec<String> = Vec::new();
    // Up to 50 uncategorized fallback failure samples.
    let mut other_sample_tests: Vec<String> = Vec::new();

    // Read optional test-case and file-path filters; explicit argument overrides `TDML_FILE_FILTER`.
    let test_filter = std::env::var("TDML_FILTER").ok();
    let file_filter = override_file_filter
        .map(String::from)
        .or_else(|| std::env::var("TDML_FILE_FILTER").ok());
    for path in &tdml_files {
        // Skip suites whose path does not match the active file filter substring.
        if let Some(ref ff) = file_filter {
            if !path.to_string_lossy().contains(ff) {
                continue;
            }
        }
        // Use the `.tdml` file's directory as `base_dir` for relative imports and fixtures.
        let parent_dir = path.parent().unwrap_or(base_dir);
        // Emit suite start trace when `TDML_DEBUG` is enabled in the environment.
        if std::env::var("TDML_DEBUG").is_ok() {
            eprintln!("Running TDML suite: {}", path.display());
        }
        // Normalize relative path with forward slashes for portable allowlist matching and suite tagging.
        let rel_path = path
            .strip_prefix(base_dir)
            .unwrap_or(path.as_path())
            .to_string_lossy()
            .replace('\\', "/");
        // Read the TDML XML source, recording any I/O error without aborting remaining suites.
        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) => {
                io_read_errors.push(format!("{}: {}", rel_path, e));
                continue;
            }
        };
        // Parse the TDML XML and attach the canonical Apache Daffodil suite path for xfail matching.
        // `TdmlRunner` matches `suite_path` against `upstream_defects` rules using `org/apache/daffodil/...`.
        let mut suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(mut s) => {
                s.suite_path = Some(format!("org/apache/daffodil/{}", rel_path));
                s
            }
            Err(e) => {
                if KNOWN_MALFORMED_UPSTREAM_TDML_FILES.contains(&rel_path.as_str()) {
                    // Track known malformed upstream fixtures separately from unexpected parser regressions.
                    known_malformed_skipped = known_malformed_skipped.saturating_add(1);
                } else {
                    xml_parse_errors.push(format!("{}: {:?}", rel_path, e));
                }
                continue;
            }
        };
        // Apply optional case-name substring filter before running the suite.
        if let Some(ref filter) = test_filter {
            suite.test_cases.retain(|tc| tc.name.contains(filter));
        }
        if !suite.test_cases.is_empty() {
            // Execute the suite using `parent_dir` so relative schema imports and data files resolve.
            // Opt-in `TDML_STRICT_PROPS=1` measures DFDL 1.0 §10 strict missing-property conformance.
            let strict_props = std::env::var("TDML_STRICT_PROPS").as_deref() == Ok("1");
            let report = if strict_props {
                TdmlRunner::run_suite_with_base_dir_strict(&suite, default_schema, Some(parent_dir))
            } else {
                TdmlRunner::run_suite_with_base_dir(&suite, default_schema, Some(parent_dir))
            };
            // Accumulate saturating suite totals to prevent overflow on large aggregates.
            total_passed = total_passed.saturating_add(report.passed);
            total_xfailed = total_xfailed.saturating_add(report.xfailed);
            total_failed = total_failed.saturating_add(report.failed);
            for (case_name, fmsg) in &report.failed_cases {
                actual_failed_map.insert(
                    format!("{}::{}", rel_path, case_name),
                    String::from(classify_tdml_failure_category(fmsg)),
                );
            }
            total_cases = total_cases.saturating_add(report.total);
            suites_executed = suites_executed.saturating_add(1);

            // Classify every failure diagnostic from this suite into its primary failure cluster.
            for msg in &report.failure_messages {
                // Extract the suite filename (without directory) for concise sample annotations.
                let p_str = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if std::env::var("TDML_DEBUG").is_ok() {
                    eprintln!("[TDML_DEBUG FAIL] {}", msg);
                }
                if msg.contains("failed schema compilation") {
                    // Category 1: schema compiler rejected the DFDL schema before parsing/unparsing.
                    cat_schema_compilation = cat_schema_compilation.saturating_add(1);
                    // Record up to 200 raw compilation failures with suite filename context.
                    if schema_sample_tests.len() < 200 {
                        schema_sample_tests.push(format!(
                            "{} in {}",
                            msg,
                            path.file_name().and_then(|n| n.to_str()).unwrap_or("")
                        ));
                    }
                    // Strip per-test prefix and keep from `DFDLError {` onward for cluster deduplication.
                    let err_str = msg
                        .split("failed schema compilation: ")
                        .nth(1)
                        .unwrap_or(msg.as_str());
                    // Collapse case-specific preamble when structured `DFDLError` formatting is present.
                    let sanitized_err = if let Some(idx) = err_str.find("DFDLError {") {
                        &err_str[idx..]
                    } else {
                        err_str
                    };
                    // Increment occurrence count for this normalized schema compilation cluster.
                    *schema_compilation_clusters
                        .entry(sanitized_err.to_string())
                        .or_insert(0usize) += 1;
                } else if msg.contains("unexpectedly failed parse") {
                    // Category 2: runtime parse failure on a positive test case.
                    cat_parse_unexpected_error = cat_parse_unexpected_error.saturating_add(1);

                    // Retain up to 25 raw parse failure samples for quick triage.
                    if sample_messages.len() < 25 {
                        sample_messages.push(msg.clone());
                    }

                    // Isolate the underlying engine error string after the runner prefix.
                    let err_str = msg
                        .split("unexpectedly failed parse: ")
                        .nth(1)
                        .unwrap_or("");
                    // Sub-cluster 2a: unsupported DFDL/XPath expressions or functions.
                    // Matches expression evaluator diagnostics, `fn:`/`dfdl:` QNames, and `Unsupported` markers.
                    if err_str.contains("Expression")
                        || err_str.contains("fn:")
                        || err_str.contains("dfdl:")
                        || err_str.contains("eval")
                        || err_str.contains("Function")
                        || err_str.contains("UnknownFunction")
                        || err_str.contains("Unsupported")
                    {
                        parse_sub_unsupported_fn = parse_sub_unsupported_fn.saturating_add(1);
                        // Normalize cluster key to start at `DFDLError {` when present.
                        let sanitized_err = if let Some(idx) = err_str.find("DFDLError {") {
                            &err_str[idx..]
                        } else {
                            err_str
                        };
                        // Tally normalized unsupported expression/function failures.
                        *expr_unsupported_clusters
                            .entry(sanitized_err.to_string())
                            .or_insert(0usize) += 1;
                    // Sub-cluster 2b: unsupported simple types or text/binary formatters.
                    // Covers calendar (`dateTime`/`date`), `decimal`, `float`, `hexBinary`, and `UnsupportedType`.
                    } else if err_str.contains("dateTime")
                        || err_str.contains("date")
                        || err_str.contains("decimal")
                        || err_str.contains("float")
                        || err_str.contains("hexBinary")
                        || err_str.contains("UnsupportedType")
                    {
                        parse_sub_unsupported_type = parse_sub_unsupported_type.saturating_add(1);
                        // Normalize cluster key to group identical `DFDLError` payloads.
                        let sanitized_err = if let Some(idx) = err_str.find("DFDLError {") {
                            &err_str[idx..]
                        } else {
                            err_str
                        };
                        // Tally normalized unsupported-type failures.
                        *unsupported_type_clusters
                            .entry(sanitized_err.to_string())
                            .or_insert(0usize) += 1;
                        // Capture up to 80 sample diagnostics with originating suite filename.
                        if unsupported_type_sample_tests.len() < 80 {
                            unsupported_type_sample_tests.push(format!(
                                "{} in {}",
                                msg,
                                path.file_name().and_then(|n| n.to_str()).unwrap_or("")
                            ));
                        }
                    // Sub-cluster 2c: initiator, terminator, or separator matching failures.
                    } else if err_str.contains("separator")
                        || err_str.contains("delimiter")
                        || err_str.contains("initiator")
                        || err_str.contains("terminator")
                        || err_str.contains("Delimiter mismatch")
                    {
                        parse_sub_delimiter_mismatch =
                            parse_sub_delimiter_mismatch.saturating_add(1);
                        // Normalize cluster key to deduplicate delimiter errors across test cases.
                        let sanitized_err = if let Some(idx) = err_str.find("DFDLError {") {
                            &err_str[idx..]
                        } else {
                            err_str
                        };
                        // Tally normalized delimiter mismatch failures.
                        *delim_clusters
                            .entry(sanitized_err.to_string())
                            .or_insert(0usize) += 1;
                        // Retain up to 40 raw delimiter mismatch diagnostics.
                        if delim_sample_tests.len() < 40 {
                            delim_sample_tests.push(msg.clone());
                        }
                    // Sub-cluster 2d: bitstream EOF or underflow errors, grouped by `<section>/<suite>`.
                    } else if err_str.contains("EOF")
                        || err_str.contains("underflow")
                        || msg.contains("bitstream")
                        || err_str.contains("End of input")
                        || err_str.contains("Unexpected end of data")
                    {
                        parse_sub_eof = parse_sub_eof.saturating_add(1);
                        // Aggregate EOF/underflow hits by `<parent_section>/<file.tdml>` to pinpoint hot suites.
                        let suite_name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("unknown");
                        let section = path
                            .parent()
                            .and_then(|p| p.file_name())
                            .and_then(|n| n.to_str())
                            .unwrap_or("unknown");
                        // Record EOF/underflow cluster count for this section/suite pair.
                        *eof_clusters
                            .entry(format!("{}/{}", section, suite_name))
                            .or_insert(0usize) += 1;
                    // Sub-cluster 2e: `xs:choice` branch resolution failures.
                    } else if err_str.contains("choice")
                        || err_str.contains("Choice")
                        || err_str.contains("branch")
                    {
                        // Increment choice-branch failure counter (no separate sample buffer needed).
                        parse_sub_choice_failed = parse_sub_choice_failed.saturating_add(1);
                    // Sub-cluster 2f: array occurrence (`minOccurs`/`maxOccurs`) bound failures.
                    } else if err_str.contains("minOccurs")
                        || err_str.contains("maxOccurs")
                        || err_str.contains("array")
                    {
                        // Increment array-bounds failure counter.
                        parse_sub_array_bounds = parse_sub_array_bounds.saturating_add(1);
                    // Sub-cluster 2g: remaining parse errors (including insufficient data and leftover bytes).
                    } else {
                        parse_sub_other = parse_sub_other.saturating_add(1);
                        // Strip test-case preamble up to `DFDLError {` for uniform grouping.
                        let sanitized_err = if let Some(idx) = err_str.find("DFDLError {") {
                            &err_str[idx..]
                        } else {
                            err_str
                        };
                        // Preserve the failing test case name in brackets for insufficient-data clusters
                        // (`msg.split('\'').nth(1)` extracts the single-quoted test case name).
                        let key = if sanitized_err
                            .contains("Insufficient text data for explicit length scalar")
                            || sanitized_err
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
                        // Tally this normalized uncategorized parse failure cluster.
                        *other_parse_clusters.entry(key).or_insert(0usize) += 1;

                        // Separate leftover-data diagnostics from general uncategorized parse samples.
                        if sanitized_err.contains("Left over data remaining") {
                            // Cap leftover-data samples at 50 entries.
                            if leftover_sample_tests.len() < 50 {
                                leftover_sample_tests.push(format!(
                                    "{} in {}",
                                    msg,
                                    path.file_name().and_then(|n| n.to_str()).unwrap_or("")
                                ));
                            }
                        // Cap remaining miscellaneous parse samples at 50 entries.
                        } else if other_parse_sample_tests.len() < 50 {
                            other_parse_sample_tests.push(format!(
                                "{} in {}",
                                msg,
                                path.file_name().and_then(|n| n.to_str()).unwrap_or("")
                            ));
                        }
                    }
                // Category 4: negative test expected a parse/unparse error, but execution succeeded.
                } else if msg.contains("expected parse error but succeeded")
                    || msg.contains("expected unparse error but succeeded")
                {
                    cat_expected_error_succeeded = cat_expected_error_succeeded.saturating_add(1);
                    // Extract expected error substring specification after `"Expected: "` for clustering.
                    let exp_str = msg.split("Expected: ").nth(1).unwrap_or(msg.as_str());
                    // Increment cluster tally for this expected-error spec.
                    *expected_error_clusters
                        .entry(exp_str.to_string())
                        .or_insert(0usize) += 1;
                    // Skip noisy `TestLayers` fixtures when sampling missed-error diagnostics.
                    if !p_str.contains("TestLayers") && expected_sample_tests.len() < 120 {
                        expected_sample_tests.push(format!("{} in {}", msg, p_str));
                    }
                // Category 3: parsed infoset tree/values did not match the TDML expected infoset.
                } else if msg.contains("infoset mismatch") {
                    cat_infoset_mismatch = cat_infoset_mismatch.saturating_add(1);
                    // Group infoset mismatches by suite filename to highlight affected sections.
                    let file_name = std::path::Path::new(&p_str)
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| p_str.to_string());
                    // Tally infoset mismatch count per TDML file.
                    *infoset_clusters.entry(file_name).or_insert(0usize) += 1;
                    // Cap infoset mismatch samples at 30 entries because XML diffs can be verbose.
                    if infoset_sample_tests.len() < 30 {
                        infoset_sample_tests.push(format!("{} in {}", msg, p_str));
                    }
                // Category 5: unparse errored or produced output bytes differing from the reference document.
                } else if msg.contains("unparse failed")
                    || msg.contains("unparse output bytes mismatch")
                {
                    cat_unparse_failure = cat_unparse_failure.saturating_add(1);
                    // Group runtime unparse errors by `DFDLError` payload; lump all byte diffs together.
                    let cluster_key = if let Some(err_part) = msg.split("unparse failed: ").nth(1) {
                        if let Some(idx) = err_part.find("DFDLError {") {
                            &err_part[idx..]
                        } else {
                            err_part
                        }
                    } else {
                        "unparse output bytes mismatch"
                    };
                    // Increment cluster tally for this unparse failure mode.
                    *unparse_failure_clusters
                        .entry(cluster_key.to_string())
                        .or_insert(0usize) += 1;
                    // Retain up to 120 unparse failure samples.
                    if unparse_sample_tests.len() < 120 {
                        unparse_sample_tests.push(format!("{} in {}", msg, p_str));
                    }
                // Category 6: diagnostic/validation error was raised, but required substrings did not match.
                } else if msg.contains("error message mismatch")
                    || msg.contains("validation error mismatch")
                {
                    cat_error_msg_mismatch = cat_error_msg_mismatch.saturating_add(1);
                    // Retain up to 200 error-message/validation-message mismatch samples.
                    if error_msg_sample_tests.len() < 200 {
                        error_msg_sample_tests.push(format!("{} in {}", msg, p_str));
                    }
                // Category 7: fallback bucket for any failure string not matched above.
                } else {
                    cat_other = cat_other.saturating_add(1);
                    // Retain up to 50 uncategorized failure messages for investigation.
                    if other_sample_tests.len() < 50 {
                        other_sample_tests.push(format!("{} in {}", msg, p_str));
                    }
                }
            }
        }
    }

    // Emit the consolidated conformance summary and failure-cluster percentages to `stderr`.
    // Guard every denominator (`total_cases`, `total_failed`, `cat_parse_unexpected_error`)
    // against zero before dividing so zero-failure or empty runs print `0.0%` cleanly.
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
        // Share of total executed cases that passed directly.
        if total_cases > 0 {
            (total_passed as f64 / total_cases as f64) * 100.0
        } else {
            0.0
        },
        total_xfailed,
        // Share of total executed cases absorbed by curated upstream-defect xfail rules.
        if total_cases > 0 {
            (total_xfailed as f64 / total_cases as f64) * 100.0
        } else {
            0.0
        },
        total_failed,
        // Share of total executed cases that failed unexpectedly.
        if total_cases > 0 {
            (total_failed as f64 / total_cases as f64) * 100.0
        } else {
            0.0
        },
        cat_schema_compilation,
        // Category 1 share of total failures.
        if total_failed > 0 {
            (cat_schema_compilation as f64 / total_failed as f64) * 100.0
        } else {
            0.0
        },
        cat_parse_unexpected_error,
        // Category 2 share of total failures.
        if total_failed > 0 {
            (cat_parse_unexpected_error as f64 / total_failed as f64) * 100.0
        } else {
            0.0
        },
        parse_sub_unsupported_fn,
        // Sub-cluster 2a share of unexpected parse failures.
        if cat_parse_unexpected_error > 0 {
            (parse_sub_unsupported_fn as f64 / cat_parse_unexpected_error as f64) * 100.0
        } else {
            0.0
        },
        parse_sub_unsupported_type,
        // Sub-cluster 2b share of unexpected parse failures.
        if cat_parse_unexpected_error > 0 {
            (parse_sub_unsupported_type as f64 / cat_parse_unexpected_error as f64) * 100.0
        } else {
            0.0
        },
        parse_sub_delimiter_mismatch,
        // Sub-cluster 2c share of unexpected parse failures.
        if cat_parse_unexpected_error > 0 {
            (parse_sub_delimiter_mismatch as f64 / cat_parse_unexpected_error as f64) * 100.0
        } else {
            0.0
        },
        parse_sub_eof,
        // Sub-cluster 2d share of unexpected parse failures.
        if cat_parse_unexpected_error > 0 {
            (parse_sub_eof as f64 / cat_parse_unexpected_error as f64) * 100.0
        } else {
            0.0
        },
        parse_sub_choice_failed,
        // Sub-cluster 2e share of unexpected parse failures.
        if cat_parse_unexpected_error > 0 {
            (parse_sub_choice_failed as f64 / cat_parse_unexpected_error as f64) * 100.0
        } else {
            0.0
        },
        parse_sub_array_bounds,
        // Sub-cluster 2f share of unexpected parse failures.
        if cat_parse_unexpected_error > 0 {
            (parse_sub_array_bounds as f64 / cat_parse_unexpected_error as f64) * 100.0
        } else {
            0.0
        },
        parse_sub_other,
        // Sub-cluster 2g share of unexpected parse failures.
        if cat_parse_unexpected_error > 0 {
            (parse_sub_other as f64 / cat_parse_unexpected_error as f64) * 100.0
        } else {
            0.0
        },
        cat_infoset_mismatch,
        // Category 3 share of total failures.
        if total_failed > 0 {
            (cat_infoset_mismatch as f64 / total_failed as f64) * 100.0
        } else {
            0.0
        },
        cat_expected_error_succeeded,
        // Category 4 share of total failures.
        if total_failed > 0 {
            (cat_expected_error_succeeded as f64 / total_failed as f64) * 100.0
        } else {
            0.0
        },
        cat_unparse_failure,
        // Category 5 share of total failures.
        if total_failed > 0 {
            (cat_unparse_failure as f64 / total_failed as f64) * 100.0
        } else {
            0.0
        },
        cat_error_msg_mismatch,
        // Category 6 share of total failures.
        if total_failed > 0 {
            (cat_error_msg_mismatch as f64 / total_failed as f64) * 100.0
        } else {
            0.0
        },
        cat_other,
        // Category 7 share of total failures.
        if total_failed > 0 {
            (cat_other as f64 / total_failed as f64) * 100.0
        } else {
            0.0
        },
    );

    // Sort and display all schema-compilation clusters by descending frequency, plus sampled cases.
    // Prints all unique schema compilation errors because compiler gaps typically affect broad suites.
    eprintln!("\n--- TOP SCHEMA COMPILATION REJECTION CLUSTERS ---");
    let mut sorted_schema: Vec<_> = schema_compilation_clusters.into_iter().collect();
    // Sort descending by test-case count (`Reverse` keeps highest-impact compiler gaps first).
    sorted_schema.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (err, count) in sorted_schema.iter() {
        // Left-pad error label to 65 columns for aligned frequency table output.
        eprintln!("{:65} : {} test cases", err, count);
    }
    // Emit 1-indexed schema-compilation diagnostic samples.
    eprintln!("\n--- SCHEMA COMPILATION SAMPLE TESTS ---");
    for (idx, sample) in schema_sample_tests.iter().enumerate() {
        // Print 1-based sample index alongside raw failure text and suite filename.
        eprintln!("[SchemaComp Sample {}] {}", idx + 1, sample);
    }

    // Display the top 30 unsupported expression/function clusters by descending frequency.
    eprintln!("\n--- TOP UNSUPPORTED EXPRESSIONS / FUNCTIONS CLUSTERS ---");
    let mut sorted_expr: Vec<_> = expr_unsupported_clusters.into_iter().collect();
    // Order descending by frequency and cap output at the top 30 entries.
    sorted_expr.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (err, count) in sorted_expr.iter().take(30) {
        // Print aligned error key and occurrence count.
        eprintln!("{:65} : {} test cases", err, count);
    }

    // Display the top 30 unsupported type/formatter clusters and their sampled failure strings.
    eprintln!("\n--- TOP UNSUPPORTED TYPES / FORMATTERS CLUSTERS ---");
    let mut sorted_types: Vec<_> = unsupported_type_clusters.into_iter().collect();
    // Order descending by frequency and print the top 30 unsupported type diagnostics.
    sorted_types.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (err, count) in sorted_types.iter().take(30) {
        // Print aligned unsupported-type error label and count.
        eprintln!("{:65} : {} test cases", err, count);
    }
    // Emit 1-indexed unsupported-type sample lines with their originating suite filenames.
    eprintln!("\n--- UNSUPPORTED TYPES / FORMATTERS SAMPLE TESTS ---");
    for (idx, sample) in unsupported_type_sample_tests.iter().enumerate() {
        // Print 1-based sample number and diagnostic payload.
        eprintln!("[UnsupportedType Sample {}] {}", idx + 1, sample);
    }

    // Display the top 30 delimiter/separator mismatch clusters and collected samples.
    eprintln!("\n--- TOP DELIMITER / SEPARATOR MISMATCH CLUSTERS ---");
    let mut sorted_delim: Vec<_> = delim_clusters.into_iter().collect();
    // Order descending by frequency and print up to 30 delimiter clusters.
    sorted_delim.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (err, count) in sorted_delim.iter().take(30) {
        // Print aligned delimiter error key and count.
        eprintln!("{:65} : {} test cases", err, count);
    }
    // Emit 1-indexed delimiter mismatch samples.
    eprintln!("\n--- DELIMITER / SEPARATOR MISMATCH SAMPLE TESTS ---");
    for (idx, sample) in delim_sample_tests.iter().enumerate() {
        // Print 1-based sample number and delimiter diagnostic.
        eprintln!("[Delim Sample {}] {}", idx + 1, sample);
    }

    // Display the top 30 suites hitting bitstream EOF or underflow errors.
    eprintln!("\n--- TOP BITSTREAM EOF / UNDERFLOW FAILURE CLUSTERS ---");
    let mut sorted_eof: Vec<_> = eof_clusters.into_iter().collect();
    // Order descending by frequency to surface suites with systemic framing/bitstream underflows.
    sorted_eof.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (cluster, count) in sorted_eof.iter().take(30) {
        // Print `<section>/<suite>` cluster padded to 55 columns.
        eprintln!("{:55} : {} test cases", cluster, count);
    }

    // Display the top 30 other parse-error clusters and highlight insufficient-binary-data entries.
    eprintln!("\n--- TOP OTHER PARSE ERROR CLUSTERS ---");
    let mut sorted_other: Vec<_> = other_parse_clusters.into_iter().collect();
    // Order descending by frequency across all fallback parse-error clusters.
    sorted_other.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (err, count) in sorted_other.iter().take(30) {
        // Print aligned miscellaneous parse error key and count.
        eprintln!("{:65} : {} test cases", err, count);
    }
    // Extract and print up to 20 insufficient-binary-data clusters for binary framing triage.
    // Preserves descending frequency order inherited from `sorted_other`.
    let binary_insufficient: Vec<_> = sorted_other
        .iter()
        .filter(|(k, _)| k.contains("Insufficient binary data"))
        .collect();
    eprintln!(
        "\n--- INSUFFICIENT BINARY DATA SAMPLE TESTS ({} total) ---",
        binary_insufficient.len()
    );
    for (err, count) in binary_insufficient.iter().take(20) {
        // Print insufficient-binary-data cluster with its bracketed test-case suffix.
        eprintln!("{:65} : {} test cases", err, count);
    }

    // Print sampled leftover-data failures (trailing unconsumed bytes after root element parse).
    eprintln!(
        "\n--- LEFT OVER DATA SAMPLE TESTS ({} collected) ---",
        leftover_sample_tests.len()
    );
    for (idx, sample) in leftover_sample_tests.iter().enumerate() {
        // Print 1-based sample index for each unconsumed-tail diagnostic.
        eprintln!("[LeftOver Sample {}] {}", idx + 1, sample);
    }

    // Print remaining uncategorized parse-error samples.
    eprintln!(
        "\n--- OTHER PARSE ERROR SAMPLE TESTS ({} collected) ---",
        other_parse_sample_tests.len()
    );
    for (idx, sample) in other_parse_sample_tests.iter().enumerate() {
        // Print 1-based sample index for each miscellaneous parse diagnostic.
        eprintln!("[OtherParse Sample {}] {}", idx + 1, sample);
    }

    // Display top 50 missed negative-test expectations and their sampled messages.
    eprintln!("\n--- TOP EXPECTED ERROR NOT RAISED CLUSTERS ---");
    let mut sorted_expected: Vec<_> = expected_error_clusters.into_iter().collect();
    // Order descending by frequency and cap at 50 expected-error specifications.
    sorted_expected.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (err, count) in sorted_expected.iter().take(50) {
        // Print aligned expected-error substring spec and count.
        eprintln!("{:65} : {} test cases", err, count);
    }
    // Emit 1-indexed missed-expected-error samples.
    eprintln!(
        "\n--- EXPECTED ERROR NOT RAISED SAMPLE TESTS ({} collected) ---",
        expected_sample_tests.len()
    );
    for (idx, sample) in expected_sample_tests.iter().enumerate() {
        // Print 1-based sample number and missed-error message.
        eprintln!("[ExpectedError Sample {}] {}", idx + 1, sample);
    }

    // Display top 50 unparse failure clusters and sampled failures.
    eprintln!("\n--- TOP UNPARSE EXECUTION FAILURE CLUSTERS ---");
    let mut sorted_unparse: Vec<_> = unparse_failure_clusters.into_iter().collect();
    // Order descending by frequency and cap at 50 unparse failure clusters.
    sorted_unparse.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (err, count) in sorted_unparse.iter().take(50) {
        // Print aligned unparse failure key and occurrence count.
        eprintln!("{:65} : {} test cases", err, count);
    }
    // Emit 1-indexed unparse failure samples.
    eprintln!(
        "\n--- UNPARSE EXECUTION FAILURE SAMPLE TESTS ({} collected) ---",
        unparse_sample_tests.len()
    );
    for (idx, sample) in unparse_sample_tests.iter().enumerate() {
        // Print 1-based sample number and unparse failure diagnostic.
        eprintln!("[Unparse Sample {}] {}", idx + 1, sample);
    }

    // Display error/validation substring mismatch samples.
    eprintln!(
        "\n--- ERROR MESSAGE MISMATCH SAMPLE TESTS ({} collected) ---",
        error_msg_sample_tests.len()
    );
    for (idx, sample) in error_msg_sample_tests.iter().enumerate() {
        // Print 1-based sample index for each diagnostic substring mismatch.
        eprintln!("[ErrorMsg Sample {}] {}", idx + 1, sample);
    }

    // Display any uncategorized failure samples that fell outside categories 1–6.
    eprintln!(
        "\n--- OTHER UNCATEGORIZED SAMPLE TESTS ({} collected) ---",
        other_sample_tests.len()
    );
    for (idx, sample) in other_sample_tests.iter().enumerate() {
        // Print 1-based sample index for each fallback uncategorized failure.
        eprintln!("[Other Sample {}] {}", idx + 1, sample);
    }

    // Display infoset mismatch counts grouped by `.tdml` filename, followed by raw parse samples.
    eprintln!("\n--- TOP INFOSET MISMATCH CLUSTERS (BY TDML FILE) ---");
    let mut sorted_infoset: Vec<_> = infoset_clusters.into_iter().collect();
    // Order descending by count across all suites reporting infoset mismatches.
    sorted_infoset.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (file, count) in sorted_infoset.iter() {
        // Print `.tdml` filename and its infoset-mismatch count.
        eprintln!("{:65} : {} test cases", file, count);
    }
    // Emit 1-indexed infoset mismatch samples using `saturating_add(1)`.
    eprintln!(
        "\n--- INFOSET MISMATCH SAMPLE TESTS ({} collected) ---",
        infoset_sample_tests.len()
    );
    for (idx, sample) in infoset_sample_tests.iter().enumerate() {
        // Print 1-based sample number and infoset diff summary.
        eprintln!(
            "[InfosetMismatch Sample {}] {}",
            idx.saturating_add(1),
            sample
        );
    }

    // Emit up to 25 raw parse-failure diagnostics collected across all suites.
    eprintln!("\n--- SAMPLE PARSE FAILURE DIAGNOSTICS ---");
    for (idx, sample) in sample_messages.iter().enumerate() {
        // Print 1-based sample number and raw parse failure diagnostic.
        eprintln!("[Sample {}] {}", idx.saturating_add(1), sample);
    }

    // Baseline liveness checks: ensure suites were actually discovered, executed, and had passes.
    // These hold even under ad-hoc `TDML_FILTER` / `TDML_FILE_FILTER` or reporter-coverage runs.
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
    // Refuse baseline regeneration under ANY active case or file filter.
    let strict_props = std::env::var("TDML_STRICT_PROPS").as_deref() == Ok("1");
    let update_baseline = std::env::var("TDML_STRICT_UPDATE_BASELINE").as_deref() == Ok("1");
    if update_baseline {
        assert!(
            strict_props && file_filter.is_none() && test_filter.is_none(),
            "Refusing TDML_STRICT_UPDATE_BASELINE=1 without TDML_STRICT_PROPS=1 or under an active TDML_FILTER/TDML_FILE_FILTER"
        );
    }
    // Enforce strict zero-failure and accounting gates on unfiltered runs and the `multiFile.tdml` smoke run.
    // Reporter-coverage runs (`conformance_reporter_test.tdml`) and ad-hoc filtered runs skip these gates.
    if (file_filter.is_none() && test_filter.is_none())
        || override_file_filter == Some("section06/namespaces/multiFile.tdml")
    {
        // Every TDML file must be readable and valid XML (except the allowlisted malformed fixtures).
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
        // Strict-property TDML gate: enforce nominative + category baseline (`strict_tdml_baseline.txt`)
        // plus optional `TDML_STRICT_MAX_FAILURES` ceiling when `TDML_STRICT_PROPS=1`.
        if strict_props && file_filter.is_none() && test_filter.is_none() {
            let baseline_path =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("strict_tdml_baseline.txt");
            if update_baseline {
                let mut content = String::from(
                    "# Strict-property TDML nominative baseline (sorted <rel_path>::<case_name>\\t<category>)\n",
                );
                for (id, cat) in &actual_failed_map {
                    content.push_str(id);
                    content.push('\t');
                    content.push_str(cat);
                    content.push('\n');
                }
                std::fs::write(&baseline_path, content)
                    .expect("failed to write strict_tdml_baseline.txt");
                eprintln!(
                    "Updated {} with {} strict-TDML failure entries.",
                    baseline_path.display(),
                    actual_failed_map.len()
                );
            } else {
                let raw = std::fs::read_to_string(&baseline_path)
                    .expect("failed to read strict_tdml_baseline.txt");
                match verify_strict_tdml_baseline(&actual_failed_map, &raw, total_cases, 4680) {
                    Ok(newly_passing) => {
                        if !newly_passing.is_empty() {
                            eprintln!(
                                "Strict TDML: {} baseline case(s) no longer fail (consider tightening baseline): {:?}",
                                newly_passing.len(),
                                newly_passing.iter().take(10).collect::<Vec<_>>()
                            );
                        }
                    }
                    Err(err_msg) => panic!("{}", err_msg),
                }
            }
            if let Some(max_failures) = std::env::var("TDML_STRICT_MAX_FAILURES")
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
            {
                assert!(
                    total_failed <= max_failures,
                    "Strict TDML failures ({}) exceeded regression ceiling ({})",
                    total_failed,
                    max_failures
                );
            }
            return;
        }
        let strict_max_failures = strict_props
            .then(|| {
                std::env::var("TDML_STRICT_MAX_FAILURES")
                    .ok()
                    .and_then(|s| s.parse::<usize>().ok())
            })
            .flatten();
        if let Some(max_failures) = strict_max_failures {
            assert!(
                total_failed <= max_failures,
                "Strict TDML failures ({}) exceeded regression ceiling ({})",
                total_failed,
                max_failures
            );
            return;
        }
        // Zero failures allowed globally and across each individual failure category.
        assert_eq!(total_failed, 0, "Total TDML failures must be zero");
        // Category 1 gate: no unexpected schema compiler rejections.
        assert_eq!(
            cat_schema_compilation, 0,
            "No schema compilation failures allowed"
        );
        // Category 2 gate: no unexpected parse errors.
        assert_eq!(
            cat_parse_unexpected_error, 0,
            "No unexpected parse failures allowed"
        );
        // Category 3 gate: no infoset tree/value mismatches.
        assert_eq!(cat_infoset_mismatch, 0, "No infoset mismatches allowed");
        // Category 4 gate: no negative test cases that unexpectedly succeeded.
        assert_eq!(cat_expected_error_succeeded, 0, "No missed errors allowed");
        // Category 5 gate: no unparse errors or output byte diffs.
        assert_eq!(cat_unparse_failure, 0, "No unparse failures allowed");
        // Category 6 gate: no error/validation substring mismatches.
        assert_eq!(
            cat_error_msg_mismatch, 0,
            "No error message mismatches allowed"
        );
        // Category 7 gate: no uncategorized failures.
        assert_eq!(cat_other, 0, "No other failures allowed");
        // Verify lossless partitioning of every executed test case into passed + xfailed (since failed == 0).
        assert_eq!(
            total_passed.saturating_add(total_xfailed),
            total_cases,
            "Accounting mismatch: passed ({}) + xfailed ({}) != total ({})",
            total_passed,
            total_xfailed,
            total_cases
        );
        // Guard against silent corpus shrinkage or accidental discovery skips on full unfiltered runs.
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

/// Executes the entire official Apache Daffodil TDML conformance corpus.
///
/// Delegates to `run_apache_daffodil_official_tdml_suite_impl(None)` so all
/// non-excluded `.tdml` suites under `tests/daffodil` run and must achieve
/// zero unexpected failures with at least 4,600 passing test cases (unless
/// filtered via `TDML_FILTER` or `TDML_FILE_FILTER`).
///
/// # Environment Overrides
///
/// - Set `TDML_FILE_FILTER=<substr>` to restrict execution to matching `.tdml` files.
/// - Set `TDML_FILTER=<substr>` to restrict execution to matching test case names.
/// - Set `TDML_DEBUG=1` to log each suite path and failure message to `stderr`.
///
/// # Normative References
///
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (DFDL conformance).
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (Official TDML test corpus).
#[test]
fn test_apache_daffodil_official_tdml_suite() {
    // Run full corpus discovery and strict conformance gates without an override filter.
    run_apache_daffodil_official_tdml_suite_impl(None);
}

/// Fast smoke test executing Apache Daffodil's `multiFile.tdml` namespace suite.
///
/// Runs `run_apache_daffodil_official_tdml_suite_impl` scoped to
/// `section06/namespaces/multiFile.tdml`, preserving the strict zero-failure
/// and exact accounting assertions to catch multi-file import/namespace
/// regressions quickly.
///
/// # Assertions
///
/// Because `override_file_filter` matches `section06/namespaces/multiFile.tdml`,
/// the strict zero-failure and `passed + xfailed == total` assertions remain
/// active even though only one suite executes.
///
/// # Normative References
///
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Namespaces and multi-file DFDL schemas).
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:import` and `xs:include` resolution).
#[test]
fn test_apache_daffodil_official_tdml_suite_smoke() {
    // Run only `multiFile.tdml` while keeping strict zero-failure gates enabled.
    run_apache_daffodil_official_tdml_suite_impl(Some("section06/namespaces/multiFile.tdml"));
}

/// Exercises the failure-clustering and diagnostic reporting paths in
/// `run_apache_daffodil_official_tdml_suite_impl`.
///
/// Targets `conformance_reporter_test.tdml` directly (which is excluded from
/// full-corpus discovery) so every failure category, sub-cluster, and report
/// formatting branch is covered without triggering the unfiltered zero-failure
/// assertion gate.
///
/// # Coverage Details
///
/// Verifies that the diagnostic reporter runs to completion with
/// `suites_executed > 0`, `total_cases > 0`, and `total_passed > 0`, while
/// exercising failure classification, sorting, and `stderr` formatting.
///
/// # Normative References
///
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (TDML test suite structure).
#[test]
fn test_apache_daffodil_official_tdml_suite_reporter_coverage() {
    // Invoke the reporter fixture directly; excluded from full corpus runs by `collect_tdml_files`.
    run_apache_daffodil_official_tdml_suite_impl(Some("conformance_reporter_test.tdml"));
}

/// Regression test for optional elements and ambiguous separators in section 16.
///
/// Parses `section16/array_optional_elem/ArrayOptionalElem.tdml` and retains
/// 7 separator-disambiguation and `occursCountKind="implicit"` cases:
/// `optionalWithSeparators`, `ambigSep1`, `ambigSep2`, and
/// `occursCountKindImplicitSeparators01a` through `03`.
///
/// # Retained Cases
///
/// - `optionalWithSeparators`: optional element presence with sequence separators.
/// - `ambigSep1` / `ambigSep2`: disambiguation when inner and outer separators match or overlap.
/// - `occursCountKindImplicitSeparators01a`, `01b`, `02`, `03`: implicit occurrence bounds under separator scanning.
///
/// # Assertions
///
/// - Verifies `report.total == 7`, `report.xfailed == 0`, and `report.failed == 0`.
/// - Confirms `report.passed == report.total`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence separators and delimiter scanning).
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Optional elements, arrays, and `dfdl:occursCountKind`).
#[test]
fn test_optional_with_separators_case() {
    use crate::tdml::{TdmlRunner, TdmlTestSuite};
    use std::fs;
    use std::path::Path;

    // Fallback schema supplied to the TDML runner for suites referencing baseline defaults.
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

    // Arrange: locate `ArrayOptionalElem.tdml` from crate root or workspace root.
    // Supports running `cargo test` from either `crates/dfdl-tests` or the repository root.
    let path_buf = if Path::new(
        "tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml",
    )
    .exists()
    {
        Path::new("tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml")
            .to_path_buf()
    } else {
        Path::new(
            "crates/dfdl-tests/tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml",
        )
        .to_path_buf()
    };
    // Read and parse the section 16 TDML suite XML from disk.
    let path = path_buf.as_path();
    let tdml_content = fs::read_to_string(path).expect("read ArrayOptionalElem.tdml");
    let mut suite = TdmlTestSuite::parse_xml(&tdml_content).expect("parse ArrayOptionalElem.tdml");
    // Retain only the 7 targeted optional/implicit-occurs separator regression cases.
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
    // Act: run retained cases with the suite's parent directory as `base_dir`.
    let report = TdmlRunner::run_suite_with_base_dir(&suite, default_schema, path.parent());
    // Emit failure diagnostics before asserting so failing case names are visible in test output.
    for msg in &report.failure_messages {
        eprintln!("[FAILURE] {}", msg);
    }
    // Assert: all 7 cases pass with zero xfails and zero failures.
    assert_eq!(
        report.total, 7,
        "Unexpected case count in optionalWithSeparators"
    );
    // Disallow upstream-defect xfail fallbacks for these targeted regressions.
    assert_eq!(
        report.xfailed, 0,
        "Unexpected xfailed count in optionalWithSeparators"
    );
    // Ensure zero failures across all 7 retained cases.
    assert_eq!(
        report.failed, 0,
        "optionalWithSeparators failed: {:?}",
        report.failure_messages
    );
    // Confirm every executed case passed directly.
    assert_eq!(report.passed, report.total);
}

/// Regression test for DFDL regular-expression assertions and `lengthKind="pattern"`.
///
/// Loads `section24/regular_expressions/RegularExpressions.tdml`, retains 7
/// targeted cases (`testDFDL_922`, `testDFDL_922_2`,
/// `testAssertWithPattern1`, and `testRegEx_04` through `testRegEx_07`),
/// and verifies all 7 pass under `TdmlRunner::run_suite_with_base_dir`.
///
/// # Retained Cases
///
/// - `testDFDL_922`, `testDFDL_922_2`: DFDL-922 regex pattern length/matching edge cases.
/// - `testAssertWithPattern1`: `dfdl:assert` using `testKind="pattern"`.
/// - `testRegEx_04`..`testRegEx_07`: DFDL regex syntax and character-class semantics.
///
/// # Assertions
///
/// - Verifies `report.total == 7`, `report.xfailed == 0`, and `report.failed == 0`.
/// - Confirms `report.passed == report.total`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert` with `testKind="pattern"`).
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (Pattern length kind).
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (DFDL regular expressions).
#[test]
fn test_regular_expressions_requested_cases() {
    use crate::tdml::{TdmlRunner, TdmlTestSuite};
    use std::fs;
    use std::path::Path;

    // Fallback schema supplied to the TDML runner for suites relying on baseline defaults.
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

    // Arrange: resolve `RegularExpressions.tdml` relative to crate or workspace root.
    let rel = "section24/regular_expressions/RegularExpressions.tdml";
    let path_buf = if Path::new("tests/daffodil").join(rel).exists() {
        Path::new("tests/daffodil").join(rel)
    } else {
        Path::new("crates/dfdl-tests/tests/daffodil").join(rel)
    };
    // Read and parse the section 24 TDML suite XML.
    let tdml_content = fs::read_to_string(&path_buf).expect("read RegularExpressions.tdml");
    let mut suite = TdmlTestSuite::parse_xml(&tdml_content).expect("parse RegularExpressions.tdml");
    // Retain the 7 requested regex / pattern-assertion cases.
    let targets = [
        "testDFDL_922",
        "testDFDL_922_2",
        "testAssertWithPattern1",
        "testRegEx_04",
        "testRegEx_05",
        "testRegEx_06",
        "testRegEx_07",
    ];
    // Filter suite test cases down to the explicit allowlist above.
    suite
        .test_cases
        .retain(|tc| targets.contains(&tc.name.as_str()));
    // Act: run retained cases with `base_dir` set to the fixture directory.
    let report = TdmlRunner::run_suite_with_base_dir(&suite, default_schema, path_buf.parent());
    // Log any failures to stderr before evaluating assertions.
    for msg in &report.failure_messages {
        eprintln!("[FAILURE] {}", msg);
    }
    // Assert: all 7 cases pass with zero xfails and zero failures.
    assert_eq!(
        report.total, 7,
        "Unexpected case count in RegularExpressions"
    );
    // Disallow upstream-defect xfail fallbacks for these targeted regex cases.
    assert_eq!(
        report.xfailed, 0,
        "Unexpected xfailed count in RegularExpressions"
    );
    // Ensure zero failures across all 7 retained cases.
    assert_eq!(
        report.failed, 0,
        "RegularExpressions requested tests failed: {:?}",
        report.failure_messages
    );
    // Confirm every executed case passed directly.
    assert_eq!(report.passed, report.total);
}

/// Regression test for invalid top-level DFDL annotations and namespace diagnostics.
///
/// Loads `section06/namespaces/namespaces.tdml`, retains 4 negative/diagnostic
/// test cases (`toplevel_annotation_invalid_02`, `junkAnnotation01`,
/// `error_messages_01`, and `namespace_scope_01`), and ensures schema
/// compilation rejects invalid annotations with the expected diagnostics.
///
/// # Retained Cases
///
/// - `toplevel_annotation_invalid_02`: rejects DFDL annotations placed invalidly at top level.
/// - `junkAnnotation01`: rejects unrecognized annotation elements inside `xs:appinfo`.
/// - `error_messages_01`: verifies required schema diagnostic error substrings.
/// - `namespace_scope_01`: validates XML namespace prefix resolution in DFDL schemas.
///
/// # Assertions
///
/// - Verifies `report.total == 4`, `report.xfailed == 0`, and `report.failed == 0`.
/// - Confirms `report.passed == report.total`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Namespaces and schema structure).
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Valid placement of DFDL annotations).
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:annotation` / `xs:appinfo` validation).
#[test]
fn test_toplevel_annotation_invalid_02_case() {
    use crate::tdml::{TdmlRunner, TdmlTestSuite};
    use std::fs;
    use std::path::Path;

    // Fallback schema supplied to the TDML runner for baseline format defaults.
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

    // Arrange: resolve `namespaces.tdml` relative to crate or workspace root.
    let rel = "section06/namespaces/namespaces.tdml";
    let path_buf = if Path::new("tests/daffodil").join(rel).exists() {
        Path::new("tests/daffodil").join(rel)
    } else {
        Path::new("crates/dfdl-tests/tests/daffodil").join(rel)
    };
    // Read and parse `namespaces.tdml` from disk.
    let tdml_content = fs::read_to_string(&path_buf).expect("read namespaces.tdml");
    let mut suite = TdmlTestSuite::parse_xml(&tdml_content).expect("parse namespaces.tdml");
    // Retain the 4 targeted annotation/namespace diagnostic cases.
    suite.test_cases.retain(|tc| {
        tc.name == "toplevel_annotation_invalid_02"
            || tc.name == "junkAnnotation01"
            || tc.name == "error_messages_01"
            || tc.name == "namespace_scope_01"
    });
    // Act: run retained cases with `base_dir` set to `section06/namespaces/`.
    let report = TdmlRunner::run_suite_with_base_dir(&suite, default_schema, path_buf.parent());
    // Log any unexpected failures before running assertions.
    for msg in &report.failure_messages {
        eprintln!("[FAILURE] {}", msg);
    }
    // Assert: all 4 cases pass (expected schema errors matched) with zero xfails/failures.
    assert_eq!(
        report.total, 4,
        "Unexpected case count in toplevel_annotation_invalid_02"
    );
    // Disallow upstream-defect xfail fallbacks for these targeted annotation cases.
    assert_eq!(
        report.xfailed, 0,
        "Unexpected xfailed count in toplevel_annotation_invalid_02"
    );
    // Ensure zero failures across all 4 retained cases.
    assert_eq!(
        report.failed, 0,
        "Annotation invalid tests failed: {:?}",
        report.failure_messages
    );
    // Confirm every executed case passed directly.
    assert_eq!(report.passed, report.total);
}

/// Classifies a TDML failure message into its canonical baseline category label.
fn classify_tdml_failure_category(msg: &str) -> &'static str {
    if msg.contains("failed schema compilation") {
        "schema_compile"
    } else if msg.contains("unexpectedly failed parse") {
        "parse_error"
    } else if msg.contains("expected parse error but succeeded")
        || msg.contains("expected unparse error but succeeded")
    {
        "expected_error_not_raised"
    } else if msg.contains("infoset mismatch") {
        "infoset_mismatch"
    } else if msg.contains("unparse failed") || msg.contains("unparse output bytes mismatch") {
        "unparse_failure"
    } else if msg.contains("error message mismatch") || msg.contains("validation error mismatch") {
        "error_msg_mismatch"
    } else {
        "other"
    }
}

/// Verifies strict-TDML failures against a sorted `<id>\t<category>` nominative baseline.
///
/// Rejects corpus shrinkage (`executed_cases < min_cases`), any new failure ID absent from
/// `baseline_raw`, and any failure whose category shifted relative to the baseline.
/// Returns the list of baseline IDs that no longer fail.
fn verify_strict_tdml_baseline(
    actual: &std::collections::BTreeMap<String, String>,
    baseline_raw: &str,
    executed_cases: usize,
    min_cases: usize,
) -> Result<Vec<String>, String> {
    if executed_cases < min_cases {
        return Err(format!(
            "Strict TDML corpus shrinkage detected: executed {} cases (< minimum {})",
            executed_cases, min_cases
        ));
    }
    let mut baseline: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    for line in baseline_raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let (id, cat) = line.split_once('\t').unwrap_or((line, ""));
        baseline.insert(String::from(id), String::from(cat));
    }
    let unexpected_new: Vec<&String> = actual
        .keys()
        .filter(|id| !baseline.contains_key(*id))
        .collect();
    if !unexpected_new.is_empty() {
        return Err(format!(
            "Unexpected NEW strict-TDML failure(s) not in strict_tdml_baseline.txt ({}): {:?}",
            unexpected_new.len(),
            unexpected_new
        ));
    }
    let category_changed: Vec<String> = actual
        .iter()
        .filter_map(|(id, actual_cat)| {
            let base_cat = baseline.get(id)?;
            (base_cat != actual_cat)
                .then(|| format!("{id}: baseline '{base_cat}' -> actual '{actual_cat}'"))
        })
        .collect();
    if !category_changed.is_empty() {
        return Err(format!(
            "Strict-TDML failure category change(s) detected ({}): {:?}",
            category_changed.len(),
            category_changed
        ));
    }
    Ok(baseline
        .keys()
        .filter(|id| !actual.contains_key(*id))
        .cloned()
        .collect())
}

/// `T4`: Nominative + category strict-TDML verifier rejects substitutions, category shifts,
/// and corpus shrinkage while reporting healed baseline entries.
#[test]
fn test_strict_tdml_baseline_verifier_rejects_substitution_category_change_and_shrinkage() {
    use std::collections::BTreeMap;

    let baseline = "\
# Strict-property TDML nominative baseline
suiteA.tdml::case1\tschema_compile
suiteA.tdml::case2\terror_msg_mismatch
";
    // 1. Exact match -> Ok(empty).
    let mut exact = BTreeMap::new();
    exact.insert(
        String::from("suiteA.tdml::case1"),
        String::from("schema_compile"),
    );
    exact.insert(
        String::from("suiteA.tdml::case2"),
        String::from("error_msg_mismatch"),
    );
    assert_eq!(
        verify_strict_tdml_baseline(&exact, baseline, 4689, 4680),
        Ok(Vec::new())
    );

    // 2. Substitution of case2 -> case3 (same total count 2) must fail.
    let mut substituted = BTreeMap::new();
    substituted.insert(
        String::from("suiteA.tdml::case1"),
        String::from("schema_compile"),
    );
    substituted.insert(
        String::from("suiteA.tdml::case3"),
        String::from("error_msg_mismatch"),
    );
    let sub_err = verify_strict_tdml_baseline(&substituted, baseline, 4689, 4680).unwrap_err();
    assert!(sub_err.contains("Unexpected NEW strict-TDML failure"));

    // 3. Category change on existing case1 must fail.
    let mut cat_shift = exact.clone();
    cat_shift.insert(
        String::from("suiteA.tdml::case1"),
        String::from("parse_error"),
    );
    let cat_err = verify_strict_tdml_baseline(&cat_shift, baseline, 4689, 4680).unwrap_err();
    assert!(cat_err.contains("category change"));

    // 4. Corpus shrinkage (executed < minimum) must fail.
    let shrink_err = verify_strict_tdml_baseline(&exact, baseline, 100, 4680).unwrap_err();
    assert!(shrink_err.contains("corpus shrinkage"));

    // 5. Healed case returns its ID in Ok(...).
    let mut healed = BTreeMap::new();
    healed.insert(
        String::from("suiteA.tdml::case1"),
        String::from("schema_compile"),
    );
    assert_eq!(
        verify_strict_tdml_baseline(&healed, baseline, 4689, 4680),
        Ok(vec![String::from("suiteA.tdml::case2")])
    );
}
