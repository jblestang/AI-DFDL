//! TDML (Test Data Markup Language) Test Suite Parser, Data Model, and Execution Engine.
//!
//! Provides the core types, embedded standard format schema, and module layout for parsing
//! XML TDML test suites and executing DFDL parser and unparser conformance tests.
//!
//! # Architecture
//!
//! The TDML subsystem is split into focused submodules under `tdml`:
//! - `parser`: streaming XML parser for `<tdml:testSuite>`, `<tdml:defineSchema>`,
//!   `<tdml:defineConfig>`, `<tdml:parserTestCase>`, and `<tdml:unparserTestCase>`.
//! - `document`: assembly of heterogeneous `<tdml:documentPart>` payloads (`text`, `byte`,
//!   `hex`, `bits`, `file`) into byte buffers and exact bit lengths.
//! - `infoset`: parsing and structural comparison of expected vs. actual DFDL infoset XML.
//! - `schema_resolver`: resolution of embedded/external schemas, `IBMdefined` imports,
//!   `defineConfig` tunables, and external variable bindings.
//! - `roundtrip`: one-pass, two-pass, and three-pass parse/unparse round-trip verification.
//! - `error_match`: diagnostic substring matching for expected errors, validation errors, and warnings.
//! - `udfs` & `upstream_defects`: test-suite user-defined function hooks and known-defect tracking.
//! - `runner`: orchestration of suite execution, schema compilation caching (`SchemaCacheKey`),
//!   and `TdmlReport` aggregation.
//!
//! # Key Invariants
//!
//! - Core model types (`TdmlTestSuite`, `TdmlTestCase`, `TdmlDocumentPart`, `TdmlReport`) use
//!   `alloc` primitives only; optional filesystem access (`base_dir`) is passed to runner entry points.
//! - Expected diagnostic lists default to `TdmlMatchMode::All` unless `match="any"` is declared.
//! - Compiled schemas are cached by `SchemaCacheKey`, capturing every compiler tunable, policy flag,
//!   inferred root element, and schema source name that affects compilation output.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
//! - [DFDL 1.0 Appendix F](https://daffodil.apache.org/docs/dfdl/#_Toc62570273)
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)

use alloc::string::String;
use alloc::vec::Vec;

/// Direction and execution kind of an individual TDML test case.
///
/// Corresponds to `<tdml:parserTestCase>` and `<tdml:unparserTestCase>` elements within a
/// `<tdml:testSuite>`. Positive test cases may additionally undergo round-trip verification
/// controlled by `round_trip` (`"onePass"`, `"twoPass"`, `"threePass"`).
///
/// # Normative References
///
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TdmlTestCaseKind {
    /// Parser test case (`<tdml:parserTestCase>`): feeds assembled document bits/bytes into the
    /// DFDL parser and asserts either an expected XML infoset or expected parse/validation diagnostics.
    Parser,
    /// Unparser test case (`<tdml:unparserTestCase>`): feeds an XML infoset into the DFDL unparser
    /// and asserts either expected raw output bits/bytes or expected unparse/validation diagnostics.
    Unparser,
}

/// Parsed representation of a single `<tdml:documentPart>` (or direct `<tdml:document>` body).
///
/// A TDML `<tdml:document>` may contain one or more parts whose payloads use different encodings
/// or bit/byte representations (`text`, `byte`, `hex`, `bits`, or `file`). `TdmlRunner`
/// concatenates these parts sequentially while tracking sub-byte bit offsets and bit/byte order.
///
/// # Normative References
///
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TdmlDocumentPart {
    /// Part representation kind: `"text"`, `"byte"`, `"hex"`, `"bits"`, or `"file"`.
    pub part_type: String,
    /// Raw text content of the part, or a relative file path when `part_type` is `"file"`.
    pub content: String,
    /// Bit order (`"mostSignificantBitFirst"` or `"leastSignificantBitFirst"`) for bit-level parts.
    ///
    /// Inherits the enclosing `<tdml:document bitOrder="...">` attribute when omitted on `<tdml:documentPart>`.
    pub bit_order: Option<String>,
    /// Byte order (`"bigEndian"` or `"littleEndian"`) applied when packing bit-oriented parts.
    pub byte_order: Option<String>,
    /// Character encoding (e.g., `"UTF-8"`, `"ISO-8859-1"`, `"UTF-16BE"`) for `"text"` document parts.
    ///
    /// Defaults to UTF-8 byte encoding when `None`.
    pub encoding: Option<String>,
    /// Whether `replaceDFDLEntities="true"` is enabled to expand DFDL entities (e.g., `%NL;`, `%SP;`, `%#r20;`).
    pub replace_dfdl_entities: bool,
}

/// Deterministic cache key for deduplicating compiled schemas across TDML test cases.
///
/// Multiple test cases in a suite frequently reference the same embedded or external schema.
/// Because compiler tunables, warning policies, and inferred root elements alter the resulting
/// `SemanticSchema` or emitted compile diagnostics, every configuration input that affects
/// compilation is included in this ordered key for `BTreeMap` lookup.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct SchemaCacheKey {
    /// Resolved schema XML source text (from `<tdml:defineSchema>` or an external `.dfdl.xsd` file).
    pub(super) schema_xml: String,
    /// Optional root element local name inferred from the test case `root` attribute or infoset.
    pub(super) inferred_root: Option<String>,
    /// Tunable allowing 1-bit signed integers (`xs:byte`/`xs:short`/`xs:int` with `dfdl:length="1"`).
    pub(super) allow_signed_len1: bool,
    /// Optional upper bound on `xs:element/@maxOccurs` enforced during schema compilation.
    pub(super) max_occurs_bounds: Option<usize>,
    /// Whether omitting `dfdl:encodingErrorPolicy` triggers a schema definition error (SDE).
    pub(super) require_encoding_error_policy: bool,
    /// Whether omitting `dfdl:textBidi` triggers a schema definition error (SDE).
    pub(super) require_text_bidi: bool,
    /// Whether omitting `dfdl:floating` triggers a schema definition error (SDE).
    pub(super) require_floating: bool,
    /// Whether omitting `dfdl:encodingErrorPolicy` emits a schema definition warning (SDW).
    pub(super) warn_encoding_error_policy: bool,
    /// Whether omitting `dfdl:textBidi` emits a schema definition warning (SDW).
    pub(super) warn_text_bidi: bool,
    /// Whether omitting `dfdl:floating` emits a schema definition warning (SDW).
    pub(super) warn_floating: bool,
    /// Whether schema definition warnings are escalated into fatal compilation errors.
    pub(super) escalate_warnings: bool,
    /// Tunable permitting implicit XPath expression result coercion in DFDL expressions.
    pub(super) allow_expression_result_coercion: bool,
    /// Tunable truncating parsed `xs:dateTime` fractional seconds to milliseconds.
    pub(super) truncate_datetime_to_millis: bool,
    /// Tunable enabling strict compile-time delimiter encoding validation.
    pub(super) check_delimiter_encoding: bool,
    /// List of schema definition warning IDs suppressed via `suppressSchemaDefinitionWarnings`.
    pub(super) suppressed_warnings: Vec<String>,
    /// Policy governing resolution of unqualified XPath path steps against namespaced schemas.
    pub(super) unqualified_path_step_policy: dfdl_core::types::UnqualifiedPathStepPolicy,
    /// Optional maximum byte length allowed for `xs:hexBinary` fields.
    pub(super) max_hex_binary_length_in_bytes: Option<usize>,
    /// Policy governing how invalid XSD simpleType restriction facets are handled (`Error` vs. relaxed).
    pub(super) invalid_restriction_policy: dfdl_schema::InvalidRestrictionPolicy,
    /// Policy governing enforcement of missing DFDL representation properties (§10).
    pub(super) missing_property_policy: dfdl_schema::MissingPropertyPolicy,
    /// Optional schema filename or embedded schema identifier used in diagnostic messages.
    pub(super) schema_source_name: Option<String>,
}

/// Matching mode applied to expected diagnostic lists (`<tdml:errors>`, `<tdml:validationErrors>`,
/// and `<tdml:warnings>`).
///
/// Controlled by the `match` attribute (`"all"` or `"any"`) on the expectation container element.
///
/// # Normative References
///
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TdmlMatchMode {
    /// Every expected diagnostic substring must match the emitted diagnostic output (TDML default).
    #[default]
    All,
    /// At least one expected diagnostic substring must match (`match="any"`).
    Any,
}

/// Parsed representation of a single TDML test case (`<tdml:parserTestCase>` or `<tdml:unparserTestCase>`).
///
/// Captures the test's input data (`document_parts` or `infoset_text`), target schema reference
/// (`model`, `root`, `root_ns`), expected diagnostics, and execution flags inherited from the
/// enclosing `<tdml:testSuite>` when not overridden on the test case element.
///
/// # Normative References
///
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TdmlTestCase {
    /// Unique test case name from the `name` attribute (defaults to `"unnamed"` if absent).
    pub name: String,
    /// Execution direction (`Parser` or `Unparser`).
    pub kind: TdmlTestCaseKind,
    /// Optional root element local name from the `root` attribute.
    pub root: Option<String>,
    /// Expected root element namespace URI (`rootNS` attribute), if declared on the test case.
    pub root_ns: Option<String>,
    /// Schema reference (`model` attribute), naming an embedded `<tdml:defineSchema>` or external file path.
    pub model: Option<String>,
    /// Ordered sequence of `<tdml:documentPart>` entries forming the test document bitstream.
    pub document_parts: Vec<TdmlDocumentPart>,
    /// Expected XML infoset text (for parser tests) or input XML infoset text (for unparser tests),
    /// or a relative file path when `infoset_is_file` is `true`.
    pub infoset_text: Option<String>,
    /// Whether the `<tdml:infoset>` / `<tdml:dfdlInfoset>` element specified `type="file"`.
    pub infoset_is_file: bool,
    /// Expected error message fragments from `<tdml:errors>/<tdml:error>`.
    pub expected_errors: Vec<String>,
    /// Matching mode for `expected_errors` (`All` by default per TDML spec, or `Any`).
    pub errors_match: TdmlMatchMode,
    /// Expected validation error fragments from `<tdml:validationErrors>/<tdml:error>`.
    pub expected_validation_errors: Vec<String>,
    /// Matching mode for `expected_validation_errors` (`All` by default, or `Any`).
    pub validation_errors_match: TdmlMatchMode,
    /// Expected warning fragments from `<tdml:warnings>/<tdml:warning>`.
    pub expected_warnings: Vec<String>,
    /// Matching mode for `expected_warnings` (`All` by default, or `Any`).
    pub warnings_match: TdmlMatchMode,
    /// Whether diagnostic substring matching ignores ASCII case (`ignoreCase="true"` or `"1"`).
    pub ignore_case: bool,
    /// Whether unexpected warnings emitted during execution are ignored (`ignoreUnexpectedWarnings="true"`).
    pub ignore_unexpected_warnings: bool,
    /// Validation mode string (`"off"`, `"limited"`, or `"full"`), inherited from `defaultValidation` if omitted.
    pub validation: Option<String>,
    /// Name of the referenced `<tdml:defineConfig>` block (or external config path), if specified.
    pub config: Option<String>,
    /// Explicit `bitOrder` attribute declared on the enclosing `<tdml:document>` element, if any.
    pub document_bit_order: Option<String>,
    /// Round-trip verification mode (`"true"`, `"false"`, `"onePass"`, `"twoPass"`, or `"threePass"`).
    pub round_trip: Option<String>,
}

/// Parsed TDML Test Suite containing embedded schemas, configurations, and test cases.
///
/// Produced by `TdmlTestSuite::parse_xml` from a `.tdml` XML document and passed to
/// `TdmlRunner::run_suite` or `TdmlRunner::run_suite_with_base_dir`.
///
/// # Normative References
///
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TdmlTestSuite {
    /// Suite identifier from `<tdml:testSuite suiteName="...">`.
    pub suite_name: String,
    /// Embedded schema XML strings keyed by `(schema_name, schema_xml)` from `<tdml:defineSchema>`.
    pub embedded_schemas: Vec<(String, String)>,
    /// Ordered list of parsed parser and unparser test cases eligible for execution.
    pub test_cases: Vec<TdmlTestCase>,
    /// Tunable settings per `<tdml:defineConfig>` as `(config_name, Vec<(tunable_name, value)>)`.
    pub configs: Vec<(String, Vec<(String, String)>)>,
    /// External DFDL variable bindings per `<tdml:defineConfig>` as `(config_name, Vec<(var_name, value)>)`.
    pub external_variable_bindings: Vec<(String, Vec<(String, String)>)>,
    /// In-scope namespace `(prefix, uri)` bindings declared on `<tdml:testSuite>`.
    pub test_suite_namespaces: Vec<(String, String)>,
    /// Optional default configuration name from `<tdml:testSuite defaultConfig="...">`.
    pub default_config: Option<String>,
    /// Optional default round-trip mode from `<tdml:testSuite defaultRoundTrip="...">`.
    pub default_round_trip: Option<String>,
    /// Optional default validation mode from `<tdml:testSuite defaultValidation="...">`.
    pub default_validation: Option<String>,
    /// Whether the suite defaults to ignoring unexpected warnings (`defaultIgnoreUnexpectedWarnings="true"`).
    pub default_ignore_unexpected_warnings: bool,
    /// Whether the suite defaults to case-insensitive diagnostic matching (`defaultIgnoreCase="true"`).
    pub default_ignore_case: bool,
    /// Optional relative file path of the TDML suite (e.g., `org/apache/daffodil/section00/general/testElementFormDefault.tdml`).
    pub suite_path: Option<String>,
}

/// Aggregated execution report for a `TdmlTestSuite` run.
///
/// Tracks the total test case count alongside outcome tallies (`passed`, `xfailed`, `failed`)
/// and human-readable diagnostic messages for every failed test case.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TdmlReport {
    /// Name of the executed test suite (`TdmlTestSuite::suite_name`).
    pub suite_name: String,
    /// Total number of test cases scheduled in the executed suite.
    pub total: usize,
    /// Count of test cases that satisfied all positive or negative assertions.
    pub passed: usize,
    /// Count of test cases matching known upstream TDML suite defects, tracked separately from `passed` and `failed`.
    pub xfailed: usize,
    /// Count of test cases that failed to meet expected infoset, output bytes, or diagnostic assertions.
    pub failed: usize,
    /// Ordered diagnostic failure descriptions for each failing test case.
    pub failure_messages: Vec<String>,
    /// Failed cases recorded as `(case_name, failure_message)` in this suite run.
    pub failed_cases: Vec<(String, String)>,
}

impl TdmlReport {
    /// Records a test case failure and appends its diagnostic message to `failure_messages`.
    ///
    /// # Arguments
    ///
    /// * `msg` - Formatted diagnostic description including test case name and mismatch details.
    pub fn add_failure(&mut self, msg: String) {
        // Use saturating arithmetic to uphold no-overflow invariants on report counters.
        self.failed = self.failed.saturating_add(1);
        self.failure_messages.push(msg);
    }

    /// Records a test case accounted under a known upstream TDML suite defect (`xfailed`).
    pub fn add_xfailed(&mut self) {
        // Increment expected-failure count without overflowing `usize`.
        self.xfailed = self.xfailed.saturating_add(1);
    }
}

/// Standard IBM `GeneralPurposeFormat` DFDL schema (DFDL v1.0 compatible).
///
/// Bundled by IBM DFDL tooling and Apache Daffodil as a classpath resource at
/// `/IBMdefined/GeneralPurposeFormat.xsd` with target namespace
/// `http://www.ibm.com/dfdl/GeneralPurposeFormat`.
///
/// Defines the `GeneralPurposeFormat` `<dfdl:defineFormat>` preset with default DFDL v1.0
/// properties (`UTF-8`, `bigEndian`, `mostSignificantBitFirst`, `lengthKind="delimited"`,
/// `lengthUnits="characters"`, `representation="text"`, `encodingErrorPolicy="replace"`, etc.).
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
pub const IBM_GENERAL_PURPOSE_FORMAT_XSD: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
  xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
  targetNamespace="http://www.ibm.com/dfdl/GeneralPurposeFormat"
  xmlns:tns="http://www.ibm.com/dfdl/GeneralPurposeFormat">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:defineFormat name="GeneralPurposeFormat">
        <dfdl:format
          alignment="1"
          alignmentUnits="bytes"
          binaryFloatRep="ieee"
          binaryNumberCheckPolicy="lax"
          binaryNumberRep="binary"
          binaryCalendarEpoch="1970-01-01T00:00:00"
          bitOrder="mostSignificantBitFirst"
          byteOrder="bigEndian"
          calendarCenturyStart="53"
          calendarCheckPolicy="lax"
          calendarDaysInFirstWeek="4"
          calendarFirstDayOfWeek="Sunday"
          calendarLanguage="en"
          calendarObserveDST="yes"
          calendarPatternKind="implicit"
          calendarTimeZone="UTC"
          choiceLengthKind="implicit"
          decimalSigned="yes"
          documentFinalTerminatorCanBeMissing="yes"
          emptyValueDelimiterPolicy="both"
          encodingErrorPolicy="replace"
          encoding="UTF-8"
          escapeSchemeRef=""
          fillByte="%#r20;"
          floating="no"
          ignoreCase="no"
          initiatedContent="no"
          initiator=""
          leadingSkip="0"
          lengthKind="delimited"
          lengthUnits="characters"
          occursCountKind="implicit"
          outputNewLine="%CR;%LF;"
          representation="text"
          separator=""
          separatorPosition="infix"
          separatorSuppressionPolicy="trailingEmpty"
          sequenceKind="ordered"
          terminator=""
          textBidi="no"
          textBooleanFalseRep="false"
          textBooleanPadCharacter="%SP;"
          textBooleanTrueRep="true"
          textCalendarJustification="left"
          textCalendarPadCharacter="%SP;"
          textNumberCheckPolicy="lax"
          textNumberJustification="right"
          textNumberPadCharacter="%SP;"
          textNumberPattern="#,##0.###;-#,##0.###"
          textNumberRep="standard"
          textNumberRounding="explicit"
          textNumberRoundingIncrement="0"
          textNumberRoundingMode="roundHalfEven"
          textOutputMinLength="0"
          textPadKind="none"
          textStandardBase="10"
          textStandardDecimalSeparator="."
          textStandardExponentRep="E"
          textStandardGroupingSeparator=","
          textStandardInfinityRep="Inf"
          textStandardNaNRep="NaN"
          textStandardZeroRep="0"
          textStringJustification="left"
          textStringPadCharacter="%SP;"
          textTrimKind="none"
          textZonedSignStyle="asciiStandard"
          trailingSkip="0"
          truncateSpecifiedLengthString="no"
          utf16Width="fixed"
        />
      </dfdl:defineFormat>
    </xs:appinfo>
  </xs:annotation>
</xs:schema>"##;

/// Document part entity expansion and bitstream assembly helpers.
mod document;
/// Expected error, validation error, and warning matching logic.
mod error_match;
/// Expected and actual XML infoset parsing and deep comparison.
mod infoset;
/// Streaming XML parser for `.tdml` suite files.
mod parser;
/// One-pass, two-pass, and three-pass round-trip verification logic.
mod roundtrip;
/// Suite execution loop, schema compilation cache, and case dispatch.
mod runner;
/// External schema/import resolution and `defineConfig` tunable extraction.
mod schema_resolver;
/// TDML test-suite user-defined function (UDF) registration hooks.
mod udfs;
/// Known upstream Apache Daffodil TDML suite defect allowlist and matchers.
mod upstream_defects;

/// Unit tests covering TDML parsing, document assembly, infoset comparison, and runner execution.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
mod tests;

/// Stateless TDML Test Case Execution Engine.
///
/// Exposes associated functions across submodules for assembling TDML documents
/// (`assemble_document_bytes`, `assemble_document_bytes_and_bits_with_base_dir`), parsing and
/// comparing infosets (`parse_infoset_xml`, `verify_infoset`, `verify_infoset_with_schema`),
/// matching diagnostics, and executing suites (`run_suite`, `run_suite_with_base_dir`).
pub struct TdmlRunner;
