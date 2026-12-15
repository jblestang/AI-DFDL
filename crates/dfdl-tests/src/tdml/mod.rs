//! TDML (Test Data Markup Language) Test Suite Parser & Runner for DFDL Conformance Verification.
//!
//! Complies with OGF DFDL v1.0 Specification Appendix F (TDML Format).
//!
//! Normative reference: [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232), [Apache Daffodil TDML](https://daffodil.apache.org/tdml/).

use alloc::string::String;
use alloc::vec::Vec;


/// Individual TDML Test Case Type (Parser or Unparser).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TdmlTestCaseKind {
    /// Parser test case: inputs raw document bits/text, expects infoset XML or error.
    Parser,
    /// Unparser test case: inputs infoset XML, expects raw document bits/text or error.
    Unparser,
}

/// Parsed TDML Document Part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TdmlDocumentPart {
    /// Part type: "text", "byte", "hex", "bits".
    pub part_type: String,
    /// Content text payload.
    pub content: String,
    /// Bit order for bit-oriented document parts.
    pub bit_order: Option<String>,
    /// Byte order for bit-oriented document parts.
    pub byte_order: Option<String>,
    /// Character encoding for text document parts.
    pub encoding: Option<String>,
    /// Whether to replace DFDL character entities in content.
    pub replace_dfdl_entities: bool,
}

/// Schema cache key: `(schema XML, root element, allowSignedIntegerLength1Bit, maxOccursBounds,
/// (requireEncodingErrorPolicyProperty, requireTextBidiProperty, requireFloatingProperty,
///  escalateWarnings, allowExpressionResultCoercion, checkDelimiterEncoding),
/// unqualifiedPathStepPolicy, maxHexBinaryLengthInBytes, invalidRestrictionPolicy)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct SchemaCacheKey {
    pub(super) schema_xml: String,
    pub(super) inferred_root: Option<String>,
    pub(super) allow_signed_len1: bool,
    pub(super) max_occurs_bounds: Option<usize>,
    pub(super) require_encoding_error_policy: bool,
    pub(super) require_text_bidi: bool,
    pub(super) require_floating: bool,
    pub(super) warn_encoding_error_policy: bool,
    pub(super) warn_text_bidi: bool,
    pub(super) warn_floating: bool,
    pub(super) escalate_warnings: bool,
    pub(super) allow_expression_result_coercion: bool,
    pub(super) check_delimiter_encoding: bool,
    pub(super) suppressed_warnings: Vec<String>,
    pub(super) unqualified_path_step_policy: dfdl_core::types::UnqualifiedPathStepPolicy,
    pub(super) max_hex_binary_length_in_bytes: Option<usize>,
    pub(super) invalid_restriction_policy: dfdl_schema::InvalidRestrictionPolicy,
    pub(super) schema_source_name: Option<String>,
}

/// TDML error/warning matching mode (`match="all"` default vs `match="any"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TdmlMatchMode {
    /// Every expected substring must match (TDML specification default).
    #[default]
    All,
    /// At least one expected substring must match.
    Any,
}

/// Parsed TDML Test Case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TdmlTestCase {
    /// Test case name.
    pub name: String,
    /// Kind (Parser or Unparser).
    pub kind: TdmlTestCaseKind,
    /// Root element name.
    pub root: Option<String>,
    /// Expected root element namespace URI (`rootNS` attribute), if declared.
    pub root_ns: Option<String>,
    /// Model / schema reference.
    pub model: Option<String>,
    /// Document parts.
    pub document_parts: Vec<TdmlDocumentPart>,
    /// Expected infoset representation string.
    pub infoset_text: Option<String>,
    /// Whether the expected `<tdml:infoset>` / `<tdml:dfdlInfoset>` specified `type="file"`.
    pub infoset_is_file: bool,
    /// Expected error substrings.
    pub expected_errors: Vec<String>,
    /// Error matching mode (`all` by default per TDML spec, or `any`).
    pub errors_match: TdmlMatchMode,
    /// Expected validation error substrings.
    pub expected_validation_errors: Vec<String>,
    /// Validation error matching mode (`all` by default, or `any`).
    pub validation_errors_match: TdmlMatchMode,
    /// Expected warning substrings.
    pub expected_warnings: Vec<String>,
    /// Warning matching mode (`all` by default, or `any`).
    pub warnings_match: TdmlMatchMode,
    /// Whether expected diagnostic string matching ignores case (`ignoreCase="true"`).
    pub ignore_case: bool,
    /// Whether unexpected warnings should be ignored for this test case.
    pub ignore_unexpected_warnings: bool,
    /// Validation mode string.
    pub validation: Option<String>,
    /// Name of the referenced `tdml:defineConfig`, if any.
    pub config: Option<String>,
    /// Explicit bitOrder on the `document` element, if any.
    pub document_bit_order: Option<String>,
    /// Round-trip mode (`"true"`, `"false"`, `"onePass"`, `"twoPass"`, `"threePass"`).
    pub round_trip: Option<String>,
}

/// Parsed TDML Test Suite containing embedded schemas and test cases.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TdmlTestSuite {
    /// Test suite name.
    pub suite_name: String,
    /// Embedded schema XML strings mapped by schema name.
    pub embedded_schemas: Vec<(String, String)>,
    /// List of test cases in suite.
    pub test_cases: Vec<TdmlTestCase>,
    /// Tunables of each `defineConfig` block as `(config name, [(tunable name, value)])`.
    pub configs: Vec<(String, Vec<(String, String)>)>,
    /// External variable bindings of each `defineConfig` block as `(config name, [(var name, value)])`.
    pub external_variable_bindings: Vec<(String, Vec<(String, String)>)>,
    /// Namespace prefix bindings declared on `<tdml:testSuite>`.
    pub test_suite_namespaces: Vec<(String, String)>,
    /// Optional default configuration name specified on `<tdml:testSuite defaultConfig="...">`.
    pub default_config: Option<String>,
    /// Optional default round-trip mode specified on `<tdml:testSuite defaultRoundTrip="...">`.
    pub default_round_trip: Option<String>,
    /// Optional default validation mode specified on `<tdml:testSuite defaultValidation="...">`.
    pub default_validation: Option<String>,
    /// Whether suite defaults to ignoring unexpected warnings (`defaultIgnoreUnexpectedWarnings="true"`).
    pub default_ignore_unexpected_warnings: bool,
    /// Whether suite defaults to case-insensitive diagnostic matching (`defaultIgnoreCase="true"`).
    pub default_ignore_case: bool,
    /// Optional relative file path of the TDML suite (e.g., `org/apache/daffodil/section00/general/testElementFormDefault.tdml`).
    pub suite_path: Option<String>,
}

/// Result report of executing a TDML Test Suite.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TdmlReport {
    /// Suite name.
    pub suite_name: String,
    /// Total test cases executed.
    pub total: usize,
    /// Passed test cases count.
    pub passed: usize,
    /// Known upstream TDML suite defects accounted separately from genuine passes.
    pub xfailed: usize,
    /// Failed test cases count.
    pub failed: usize,
    /// Diagnostic failure logs.
    pub failure_messages: Vec<String>,
}

impl TdmlReport {
    /// Adds a failure diagnostic entry to the report with capped vector allocation to keep memory minimal.
    pub fn add_failure(&mut self, msg: String) {
        self.failed = self.failed.saturating_add(1);
        self.failure_messages.push(msg);
    }

    /// Records a test case accounted under a known upstream TDML suite defect.
    pub fn add_xfailed(&mut self) {
        self.xfailed = self.xfailed.saturating_add(1);
    }
}

/// Standard IBM GeneralPurposeFormat DFDL schema (DFDL v1.0 compatible).
///
/// Bundled by IBM DFDL tooling and Apache Daffodil as a classpath resource at
/// `/IBMdefined/GeneralPurposeFormat.xsd` with targetNamespace `http://www.ibm.com/dfdl/GeneralPurposeFormat`.
/// Provides default DFDL property configurations for IBM-compatible DFDL schemas.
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

mod document;
mod error_match;
mod infoset;
mod parser;
mod roundtrip;
mod runner;
mod schema_resolver;
mod udfs;
mod upstream_defects;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
mod tests;

/// TDML Test Case Execution Engine.
pub struct TdmlRunner;
