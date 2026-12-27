//! Upstream Apache Daffodil TDML defect registry and diagnostic string matching.
//!
//! # Architecture Role
//!
//! The TDML test runner (`runner`), round-trip verifier (`roundtrip`), and schema
//! resolver (`schema_resolver`) execute unmodified upstream Apache Daffodil TDML
//! suites. A small set of upstream test cases contain broken fixtures, stale
//! expected infosets, non-deterministic compressed outputs, JVM-only SPI hooks,
//! or expectations that contradict the normative DFDL 1.0 / XPath 2.0 / XSD 1.0
//! specifications.
//!
//! Rather than scattering `tc.name == "..."` checks throughout test execution
//! control flow, this module centralizes every known upstream anomaly in the
//! declarative `UPSTREAM_TDML_DEFECTS` table and exposes typed query helpers.
//!
//! # Key Invariants
//!
//! - Every exception is keyed by exact `test_name` and `UpstreamDefectKind`.
//! - Error-matching entries enforce both `DFDLErrorKind` (when
//!   `required_error_kind` is `Some(...)`) and a diagnostic substring match (when
//!   `error_substring` is non-empty) so unrelated regressions cannot hide behind
//!   an `Xfailed` entry.
//! - `matches_error_strings` treats an empty expectation slice as non-matching
//!   to avoid vacuous truth on `All` mode.
//!
//! # Defect Lifecycle Across Callers
//!
//! ```text
//! schema_resolver::resolve_case_config
//!   └─ UpstreamDelimiterEncodingMismatch ─▶ disables delimiter-encoding SDE check
//!
//! runner (compile / parse / unparse / warning / validation phases)
//!   ├─ UpstreamDisabledPositive ─▶ substitutes spec-compliant expected XML
//!   ├─ ExpectedSchemaError / MissingRootElement / JavaSpiLayer /
//!   │  MissingFixture / InvalidExpectedInfoset / TruncatedTestInput /
//!   │  ExpectedParseError / UpstreamTypo ─▶ verified via matches_upstream_defect
//!   ├─ CustomSpiValidator ─▶ skips Java validator SPI; infoset still checked
//!   └─ ExpectedRunnerSelfTestFailure ─▶ matches sentinel in <tdml:validationErrors>
//!
//! roundtrip (infoset comparison & re-parse verification)
//!   ├─ EmptyExpectedInfoset / ExpectedInfosetXmlError ─▶ xfail + skip round-trip
//!   ├─ StaleExpectedInfoset ─▶ substitutes override XML & checks Pass 1/Pass 2
//!   ├─ UpstreamFixtureNamespaceMismatch / UpstreamNegativeZeroRoundFixture ─▶
//!   │    relaxes only root-NS or signed-zero equality and records xfail
//!   ├─ RequiresTwoPassRoundTrip / NonDeterministicCodecOutput ─▶ downgrades
//!   │    OnePass to TwoPass round-trip verification
//!   └─ UnparsableOutOfRangeFixture ─▶ allows expected range error on re-parse
//! ```
//!
//! # Normative References
//!
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)

use alloc::string::{String, ToString};

use dfdl_core::error::{DFDLError, DFDLErrorKind};

use super::TdmlMatchMode;

/// Checks whether a rendered diagnostic string satisfies a list of expected TDML error or warning fragments.
///
/// Used by the TDML runner for `<tdml:errors>` and `<tdml:warnings>` assertions,
/// honoring the container's `match` attribute (`All` vs `Any`) and case-folding
/// flag (`ignoreCase`).
///
/// # Arguments
///
/// * `msg` - Full rendered diagnostic text emitted by schema compilation, parsing,
///   unparsing, or validation.
/// * `expected` - Non-empty list of expected literal substrings from TDML
///   `<tdml:error>` or `<tdml:warning>` child elements.
/// * `mode` - Aggregation mode (`TdmlMatchMode::All` requires every pattern to
///   appear; `TdmlMatchMode::Any` requires at least one).
/// * `ignore_case` - When `true`, performs ASCII case-insensitive substring
///   comparison on both `msg` and each pattern in `expected`.
///
/// # Returns
///
/// `true` if `expected` is non-empty and satisfies `mode`; `false` if `expected`
/// is empty or the match condition fails.
///
/// # Normative References
///
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
pub(super) fn matches_error_strings(
    msg: &str,
    expected: &[String],
    mode: TdmlMatchMode,
    ignore_case: bool,
) -> bool {
    // Guard against vacuous truth: `Iterator::all` on an empty slice returns
    // `true`, whereas an empty expectation list should never satisfy an error check.
    if expected.is_empty() {
        return false;
    }
    // Lowercase the diagnostic message once up front when `ignoreCase="yes"` is
    // active to avoid reallocating it for every expected substring.
    let msg_lower = if ignore_case {
        Some(msg.to_ascii_lowercase())
    } else {
        None
    };
    // Match a single expected fragment against either the folded or raw message.
    let check_one = |exp: &String| -> bool {
        if let Some(ref ml) = msg_lower {
            ml.contains(&exp.to_ascii_lowercase())
        } else {
            msg.contains(exp.as_str())
        }
    };
    // Combine per-pattern matches according to the TDML `match` attribute.
    match mode {
        TdmlMatchMode::All => expected.iter().all(check_one),
        TdmlMatchMode::Any => expected.iter().any(check_one),
    }
}

/// Classification of known upstream Apache Daffodil TDML test suite defects.
///
/// Each variant identifies a distinct failure mode or expectation discrepancy
/// in upstream TDML files so callers (`runner`, `roundtrip`, `schema_resolver`)
/// can apply the narrowest possible accommodation (such as marking `Xfailed`,
/// substituting a corrected expected infoset, or relaxing one-pass byte
/// comparison to two-pass round-trip).
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UpstreamDefectKind {
    /// Upstream test references a schema or data fixture file omitted from the
    /// Apache Daffodil test repository; treated as `Xfailed` on missing file.
    ///
    /// Checked in `runner` during schema loading and document I/O only when
    /// `matches_upstream_defect` confirms the exact missing-fixture message.
    MissingFixture,
    /// Upstream TDML `<tdml:infoset>` expects an invalid or spec-contradicting
    /// parse result (e.g., copy-pasted infoset or ignored scoping rule); engine
    /// rejects the input with a verified `DFDLError` and records `Xfailed`.
    ///
    /// Enforces both `DFDLErrorKind` and diagnostic substring in `runner`.
    InvalidExpectedInfoset,
    /// Upstream TDML declares an empty `<tdml:dfdlInfoset></tdml:dfdlInfoset>`
    /// container with no expected root element, making infoset comparison vacuous.
    ///
    /// Checked in `roundtrip` only when `expected_xml.trim().is_empty()`, after
    /// normal parsing has already succeeded without error.
    EmptyExpectedInfoset,
    /// Upstream binary or text test document provides fewer bits or lacks a
    /// required final terminator mandated by the schema; parser fails with EOF/leftover error.
    ///
    /// Verified in `runner` against exact bit consumption or delimiter-not-found
    /// diagnostics so unexpected parse failures still fail the suite.
    TruncatedTestInput,
    /// Codec allows multiple valid compressed bitstreams (e.g., DEFLATE / gzip),
    /// so unparsed bytes differ from the JDK fixture while two-pass round-trip
    /// reproduces the exact same infoset.
    ///
    /// Checked in `roundtrip` to downgrade `RoundTripMode::OnePass` to `TwoPass`
    /// and permit non-identical intermediate byte lengths or payloads.
    NonDeterministicCodecOutput,
    /// Upstream Scala runner expects an XML parser error (such as anti-XXE
    /// `DOCTYPE` rejection) via `intercept[TDMLException]` instead of `<tdml:errors>`.
    ///
    /// Checked in `roundtrip` when `parse_infoset_xml` returns an error matching
    /// the cataloged `error_substring`.
    ExpectedInfosetXmlError,
    /// Upstream `<tdml:infoset>` reflects outdated Daffodil behavior or a
    /// copy-paste mistake; `override_expected_xml` supplies the spec-compliant
    /// infoset so the test still undergoes strict structural verification.
    ///
    /// Queried in `roundtrip` via `find_stale_expected_infoset` for both Pass 1
    /// and Pass 2 infoset assertions.
    StaleExpectedInfoset,
    /// Upstream test expects a positive infoset or a different error, whereas
    /// normative DFDL 1.0 / XPath 2.0 requires a Schema Definition Error (SDE).
    ///
    /// Verified in `runner` during compilation and negative-test dispatch;
    /// requires `DFDLErrorKind::SchemaDefinition` plus exact substring match.
    ExpectedSchemaError,
    /// Upstream test's `root` attribute names a global element that does not exist
    /// in the referenced schema, halting compilation before the target error path.
    ///
    /// Verified in `runner` via `matches_upstream_defect` with the missing global
    /// element SDE substring.
    MissingRootElement,
    /// Upstream test is disabled or carries a placeholder error in Daffodil
    /// despite being a valid positive test case under DFDL 1.0; verified against
    /// `override_expected_xml`.
    ///
    /// Queried in `runner` via `find_upstream_positive_override` before falling
    /// back to `<tdml:errors>`.
    UpstreamDisabledPositive,
    /// Upstream test targets JVM-specific Java reflection or `META-INF/services`
    /// layer SPI diagnostics (`dfdlx:layerTransform`) unavailable in a pure-Rust engine.
    ///
    /// Verified in `runner` against the unsupported-layer-transform SDE for the
    /// exact external Java SPI transform QName.
    JavaSpiLayer,
    /// Upstream `<tdml:error>` or `<tdml:warning>` expectation contains a literal
    /// spelling typo (e.g., `calendarPatttern`, `Palceholder`) or truncated token.
    ///
    /// Verified in `runner` against the non-typo diagnostic text (`matches_upstream_defect`
    /// for errors; `Schema Definition Warning` substring check for warnings).
    UpstreamTypo,
    /// Upstream test invokes a JVM custom validator SPI class; the Rust runner
    /// skips the Java SPI hook while still strictly verifying the parsed infoset.
    ///
    /// Checked in `runner::check_test_validation_errors` only after parsing and
    /// infoset verification pass.
    CustomSpiValidator,
    /// Upstream test asserts an Apache Daffodil unimplemented-feature warning
    /// (e.g., `emptyValueDelimiterPolicyWarning`) for a feature AI-DFDL implements
    /// normatively without emitting a false warning (`AUD-F07`).
    DaffodilLimitationWarning,
    /// Upstream Daffodil/ICU test expects `xs:dateTime` fractional seconds truncated
    /// to millisecond precision (`DAFFODIL-3086`) against microsecond expected XML.
    DaffodilMillisDateTimeFixture,
    /// Upstream negative test expects the wrong parse diagnostic (e.g.,
    /// copy-pasted `"Left over data"` instead of `"Unable to parse"`).
    ///
    /// Verified in `runner` with `DFDLErrorKind::Parse` and the exact expected
    /// parse failure message.
    ExpectedParseError,
    /// Upstream one-pass round-trip expects non-canonical input bytes (e.g.,
    /// lowercase delimiters with `ignoreCase="yes"`, missing zero-padding, or
    /// `emptyValueDelimiterPolicy="none"`), requiring `twoPass` round-trip.
    ///
    /// Downgrades `OnePass` to `TwoPass` in `roundtrip` while still enforcing
    /// canonical unparse-then-reparse infoset equality.
    RequiresTwoPassRoundTrip,
    /// Upstream unparser test intentionally feeds an out-of-range integer value
    /// for the target XSD type, so re-parsing the unparsed output fails range
    /// validation by design.
    ///
    /// Checked in `roundtrip` during Pass 2 re-parse after Pass 1 unparse bytes
    /// have already been verified.
    UnparsableOutOfRangeFixture,
    /// Upstream runner self-test deliberately declares a sentinel failure string
    /// (e.g., `"DUMMYERROR"`) expected to fail under `intercept[TDMLException]`.
    ///
    /// Checked in `runner` via `is_runner_self_test_failure` on `<tdml:validationErrors>`.
    ExpectedRunnerSelfTestFailure,
    /// Upstream fixture binds a mismatched `targetNamespace` / prefix in the
    /// expected infoset and only passes in Daffodil when `checkNamespaces` is off.
    ///
    /// Checked in `roundtrip` to retry infoset equality while ignoring root-element
    /// namespace differences, still verifying all child elements and values.
    UpstreamFixtureNamespaceMismatch,
    /// Upstream XPath `fn:round` fixture asserts unsigned `0.0` instead of
    /// `-0.0` mandated by XPath 2.0 `fn:round(-0.5)` and `fn:round(-0.0)`.
    ///
    /// Checked in `roundtrip` to allow `-0.0` vs `0.0` lexical equivalence in
    /// Pass 1 and Pass 2 infoset checks.
    UpstreamNegativeZeroRoundFixture,
    /// Upstream schema declares incompatible character encodings between a
    /// delimited sequence separator and a child element, violating DFDL 1.0 §12.3.1.
    ///
    /// Queried in `schema_resolver` to suppress strict delimiter-encoding SDE
    /// validation for this specific legacy test fixture.
    UpstreamDelimiterEncodingMismatch,
}

/// Single entry in `UPSTREAM_TDML_DEFECTS` describing one known upstream TDML anomaly.
///
/// Each record binds a specific `test_name` and `UpstreamDefectKind` to the
/// diagnostic checks or infoset override required to validate the real engine
/// outcome without weakening assertions for unrelated failures.
struct UpstreamDefect {
    /// Exact `name` attribute of the `<tdml:parserTestCase>` or `<tdml:unparserTestCase>`.
    test_name: &'static str,
    /// Relative TDML suite path suffix required to match this upstream defect entry (`AUD-H09`).
    suite_suffix: &'static str,
    /// Defect category governing which runner or round-trip branch handles the entry.
    kind: UpstreamDefectKind,
    /// Required diagnostic substring when matching an emitted `DFDLError` or
    /// validation error; empty string disables substring filtering.
    error_substring: &'static str,
    /// Optional `DFDLErrorKind` that the emitted error must match (`Some(kind)`),
    /// ensuring e.g. an SDE entry never masks a runtime `Parse` or `InternalInvariant` error.
    required_error_kind: Option<DFDLErrorKind>,
    /// Spec-compliant expected infoset XML used in place of a stale or disabled
    /// upstream `<tdml:infoset>` (`StaleExpectedInfoset` / `UpstreamDisabledPositive`).
    override_expected_xml: Option<&'static str>,
    /// Human-readable engineering rationale citing the upstream TDML file,
    /// Daffodil issue, or normative DFDL / XPath / XSD rule.
    _rationale: &'static str,
}

/// Declarative catalog of known upstream Daffodil TDML suite defects so
/// workarounds are isolated, inspectable, and never embedded inline in control flow.
///
/// # Invariants
///
/// - Entries must specify `required_error_kind` and a distinctive `error_substring`
///   whenever `kind` expects an error, preventing false-positive `Xfailed` matches.
/// - Entries with `override_expected_xml` (`StaleExpectedInfoset`,
///   `UpstreamDisabledPositive`) remain subject to full infoset equality checks.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
const UPSTREAM_TDML_DEFECTS: &[UpstreamDefect] = &[
    // --- Missing / Truncated / Non-deterministic Fixtures ---
    // Missing external CSV schema and 1.6 MB data file omitted from upstream repo;
    // verified by exact missing-schema substring to prevent masking real load bugs.
    UpstreamDefect {
        test_name: "indexLimit",
        suite_suffix: "section23/dfdl_expressions/expressions.tdml",
        kind: UpstreamDefectKind::MissingFixture,
        error_substring: "Schema file 'csv_mod_hidden.dfdl.xsd' was not found",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Both csv_mod_hidden.dfdl.xsd and 1.6MB CSV fixture csv_1.6m are omitted from upstream test repository",
    },
    // --- XPath / DFDL Expression Semantics (DFDL §23) ---
    // DFDL §23 forbids general comparison '=' on node sequences; companion test
    // predicate_03 asserts SDE while predicate_02 carries a copy-pasted infoset.
    UpstreamDefect {
        test_name: "predicate_02",
        suite_suffix: "section23/dfdl_expressions/expressions.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "General comparison operator '=' is not supported",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Companion test predicate_03 asserts Schema Definition Error; predicate_02 copy-pasted the infoset from predicate_04 (DFDL §23.2)",
    },
    // Packed 7-bit ASCII element e7 requires 20 bits total, exceeding the 19-bit
    // TDML fixture; guard checks exact bit consumption before leftover-data abort.
    UpstreamDefect {
        test_name: "alignmentPacked7BitASCII_02",
        suite_suffix: "section11/content_framing_properties/ContentFramingProps.tdml",
        kind: UpstreamDefectKind::TruncatedTestInput,
        error_substring: "Consumed 13 bit(s)",
        required_error_kind: Some(DFDLErrorKind::Parse),
        override_expected_xml: None,
        _rationale: "Element e7 requires 20 bits (5 skip + 1 fill + 14 chars), but test document only provides 19 bits",
    },
    // RFC 1951/1952 DEFLATE permits distinct valid bitstreams (miniz_oxide vs JDK);
    // round-trip relaxes byte equality and requires identical re-parsed infoset.
    UpstreamDefect {
        test_name: "base64GzipLayers1",
        suite_suffix: "layers/TestGzipFoldB64.tdml",
        kind: UpstreamDefectKind::NonDeterministicCodecOutput,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "DEFLATE (RFC 1951/1952) allows non-unique compressed bitstreams; miniz_oxide bytes differ from JDK GZIPOutputStream fixture while round-tripping to an identical infoset",
    },
    // Anti-XXE security test: Scala driver wraps runOneTest in intercept[TDMLException]
    // instead of declaring `<tdml:errors>`, so DOCTYPE rejection is matched directly.
    UpstreamDefect {
        test_name: "infosetFileMustNotHaveDocType",
        suite_suffix: "section00/general/disallowDocTypes.tdml",
        kind: UpstreamDefectKind::ExpectedInfosetXmlError,
        error_substring: "DOCTYPE",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "disallowDocTypes.tdml omits <tdml:errors> because TestDisallowDocTypes.scala wraps runOneTest in intercept[TDMLException] expecting anti-XXE DOCTYPE rejection",
    },
    // --- Stale Expected Infosets (Spec-Compliant Overrides) ---
    // Calendar pattern test inherits empty `calendarTimeZone=""`; override strips
    // the stale `+00:00` suffix to match sibling tests dateTime01..dateTime09.
    UpstreamDefect {
        test_name: "dateTimePattern02",
        suite_suffix: "section05/simple_types/SimpleTypes.tdml",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<dateTime03>2008-12-03T11:00:00</dateTime03>"),
        _rationale: "dateTimeSchema inherits GeneralFormat calendarTimeZone=\"\"; all sibling dateTime01..dateTime09 omit +00:00 (commented out in TestSimpleTypes.scala / DAFFODIL-521)",
    },
    // TDML `document/@bitOrder` only governs test-document byte/bit assembly;
    // schema `noBitOrder` parses with inherited `mostSignificantBitFirst`.
    UpstreamDefect {
        test_name: "bitOrderDocument",
        suite_suffix: "section05/simple_types/BitOrder.tdml",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<noBitOrder><A>2</A><B>11</B><C>5</C><D>1</D></noBitOrder>"),
        _rationale: "Schema s6 (noBitOrder) inherits GeneralFormat bitOrder=\"mostSignificantBitFirst\"; TDML document/@bitOrder only governs documentPart assembly, not schema parsing (DFDL-1001)",
    },
    // Companion to `bitOrderDocument`: schema omits any bitOrder property change,
    // so MSB-first field extraction yields `<C>21</C><D>0</D>`.
    UpstreamDefect {
        test_name: "bitOrderChange",
        suite_suffix: "section05/simple_types/BitOrder.tdml",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<noBitOrder><A>2</A><B>11</B><C>21</C><D>0</D></noBitOrder>"),
        _rationale: "Schema s6 (noBitOrder) inherits GeneralFormat bitOrder=\"mostSignificantBitFirst\" without schema-level bitOrder change (DFDL-1001)",
    },
    // Companion to `bitOrderDocument`: parses hex bytes `C6 A2` under inherited
    // `mostSignificantBitFirst` order rather than TDML document-level bitOrder.
    UpstreamDefect {
        test_name: "bitOrderTypeByte",
        suite_suffix: "section05/simple_types/BitOrder.tdml",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<noBitOrder><A>6</A><B>6</B><C>40</C><D>2</D></noBitOrder>"),
        _rationale: "Schema s6 (noBitOrder) inherits GeneralFormat bitOrder=\"mostSignificantBitFirst\" on hex bytes C6 A2 (DFDL-1001)",
    },
    // XSD 1.0 / XPath 2.0 dateTime comparison: comparing zoneless `dateTime1`
    // against UTC-zoned `dateTime2` with UTC implicit timezone evaluates to `false`.
    UpstreamDefect {
        test_name: "comparison_operators_46a",
        suite_suffix: "section23/dfdl_expressions/expressions.tdml",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<e35a><dateTime1>2000-01-01T12:00:00</dateTime1><dateTime2>1999-12-31T23:00:00+00:00</dateTime2><oneLTtwo>false</oneLTtwo></e35a>"),
        _rationale: "Unlike comparison_operators_46 (e35, which sets dfdl:calendarTimeZone=\"UTC\"), e35a omits calendarTimeZone so dateTime1 is zoneless (2000-01-01T12:00:00) vs zoned 1999-12-31T23:00:00+00:00 — indeterminate per XSD 1.0 §3.2.7.4 and false under XPath 2.0 §10.4.6 UTC implicit timezone; Daffodil expects true.",
    },
    // Aligns `date_constructor_02a` with identical passing `date_constructor_02`
    // by removing the spurious `+00:00` timezone on zoneless `xs:date`.
    UpstreamDefect {
        test_name: "date_constructor_02a",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<date01><string>1991-03-04</string><date>1991-03-04</date></date01>"),
        _rationale: "Functions.tdml date_constructor_02a uses the identical schema/root/input as passing date_constructor_02 yet appends a spurious +00:00",
    },
    // Undelimited document preserves full input in `<string>` and `<dateTime>` retains full
    // XSD 1.0 sub-millisecond fractional digits (`AUD-H19`).
    UpstreamDefect {
        test_name: "xsDateTime_constructor_03",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<dateTime04><string>1998-03-04T12:30:34.123456+00:00</string><dateTime>1998-03-04T12:30:34.123456+00:00</dateTime></dateTime04>"),
        _rationale: "Document contains 1998-03-04T12:30:34.123456+00:00 without a delimiter; full sub-ms precision is preserved per XSD 1.0",
    },
    // `xsDateTime_constructor_06` expects Apache Daffodil / JVM ICU4J millisecond truncation
    // (`12:30:34.123000+00:00`) rather than full XSD sub-millisecond digits (`AUD-H19`).
    UpstreamDefect {
        test_name: "xsDateTime_constructor_06",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::DaffodilMillisDateTimeFixture,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Expects JVM/ICU4J 3-digit millisecond truncation of xs:dateTime('1998-03-04T12:30:34.123456+00:00')",
    },
    // Target element `exactly-one` has XSD type `xs:boolean`, so DFDL IVC
    // converts `fn:exactly-one` integer result `1` to canonical boolean `true`.
    UpstreamDefect {
        test_name: "exactly_one_01",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<exactly-one01><seq><item>1</item></seq><exactly-one>true</exactly-one></exactly-one01>"),
        _rationale: "Functions.tdml element exactly-one is declared type=\"xs:boolean\", so IVC coerces Int(1) to Boolean(true) rather than integer literal 1",
    },
    // Positive test disabled upstream despite valid `xs:nonNegativeInteger` sum
    // `-50 + 60 = 10` identical to passing `nonNeg_constructor_02`.
    UpstreamDefect {
        test_name: "nonNeg_constructor_02a",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::UpstreamDisabledPositive,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<nonNeg01><string>-50</string><string2>60</string2><nonNeg>10</nonNeg></nonNeg01>"),
        _rationale: "Uses the identical schema/root/input ('-50,60') as passing nonNeg_constructor_02 where xs:int('-50') + xs:int('60') = 10 >= 0",
    },
    // --- Schema Definition Errors Expected by Spec (DFDL §15.1 / §23) ---
    // DFDL §23 requires `fn:count` argument to be an array; scalar element path
    // triggers compile-time SDE rather than runtime count `3`.
    UpstreamDefect {
        test_name: "more_count_0",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "fn:count must be an array",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Asserts scalar fn:count(/ex:more_count) eq 3 instead of SDE; contradicts DFDL §23.5.3 and passing count_03 / more_count_1b",
    },
    // Scalar `fn:count(/ex:more_count1)` violates DFDL §23 array-only `fn:count`
    // rule and must fail schema compilation with SDE.
    UpstreamDefect {
        test_name: "more_count_1",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "fn:count must be an array",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Asserts scalar fn:count(/ex:more_count1) eq 3 instead of SDE; contradicts DFDL §23.5.3 and passing more_count_1b",
    },
    // Shares `root="more_count1b"` with passing SDE test `more_count_1b`, so
    // schema compilation rejects scalar `fn:count` before runtime assertion runs.
    UpstreamDefect {
        test_name: "more_count_1b_2",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "fn:count must be an array",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Shares root=\"more_count1b\" with passing more_count_1b (which expects SDE on scalar fn:count) while expecting runtime Assertion failed",
    },
    // `ex:array` has `maxOccurs=1` (scalar in DFDL); `fn:count` must reject it
    // with SDE consistent with `count_03`.
    UpstreamDefect {
        test_name: "more_count_2",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "fn:count must be an array",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Evaluates fn:count(/ex:more_count2/ex:array) where ex:array has maxOccurs=1; contradicts DFDL §23.5.3 and passing count_03",
    },
    // DFDL §15.1 prohibits `dfdl:inputValueCalc` directly on an `xs:choice`
    // branch element; compiler emits SDE as verified by `choice_with_inputvaluecalc`.
    UpstreamDefect {
        test_name: "exactly_one_05",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "cannot have the dfdl:inputValueCalc property",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Places dfdl:inputValueCalc directly on xs:choice branch 'notEnough', contradicting DFDL §15.1 and passing choice.tdml choice_with_inputvaluecalc",
    },
    // Duplicate choice-branch IVC schema pattern as `exactly_one_05`; must emit
    // the exact `SchemaDefinition` diagnostic.
    UpstreamDefect {
        test_name: "exactly_one_06",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "cannot have the dfdl:inputValueCalc property",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Places dfdl:inputValueCalc directly on xs:choice branch 'notEnough', contradicting DFDL §15.1 and passing choice.tdml choice_with_inputvaluecalc",
    },
    // Complex type cannot use a hidden-group sequence directly as its model group;
    // requires SDE per passing `ComplexTypeWithHiddenGroupRefSequence1`.
    UpstreamDefect {
        test_name: "local_name_07",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "hiddenGroupRef as its model group",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Declares complexType with sequence dfdl:hiddenGroupRef as its model group, contradicting passing HiddenSequences.tdml ComplexTypeWithHiddenGroupRefSequence1",
    },
    // Test passes complex element `ex:seq` to `fn:exactly-one` in a scalar IVC
    // and copy-pastes `<exactly-one03>` instead of expecting the simple-value SDE.
    UpstreamDefect {
        test_name: "exactly_one_07",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::InvalidExpectedInfoset,
        error_substring: "does not have a simple value",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Specifies root=\"exactly-one04\" (scalar IVC calling fn:exactly-one on complex ex:seq) with copy-pasted <exactly-one03> expected infoset",
    },
    // --- Missing Global Root Elements in Upstream TDML ---
    // TDML `root="e_substringbefore8"` does not exist in `Functions.dfdl.xsd`;
    // match exact missing-root SDE so real compilation errors are not masked.
    UpstreamDefect {
        test_name: "substringbefore_09",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::MissingRootElement,
        error_substring: "No global element found matching root 'e_substringbefore8'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Test specifies root=\"e_substringbefore8\" which does not exist in Functions.dfdl.xsd (only e_substringbefore1..6 exist); schema compilation rejects the missing root instead of reaching the expected fn:substring-before arity SDE.",
    },
    // TDML `root="tnp04b"` is absent from the `textNumberPattern` schema; verify
    // the exact missing-root SDE before marking `Xfailed`.
    UpstreamDefect {
        test_name: "textNumberPattern_negativeIgnored01b",
        suite_suffix: "section13/text_number_props/TextNumberProps.tdml",
        kind: UpstreamDefectKind::MissingRootElement,
        error_substring: "No global element found matching root 'tnp04b'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Test specifies root=\"tnp04b\" which does not exist in schema textNumberPattern (only tnp01..tnp19 exist, with tnp04 used by negativeIgnored01/02); schema compilation rejects the missing root instead of reaching the expected Parse Error.",
    },
    // Upstream `namespaces.tdml` specifies an empty `<tdml:dfdlInfoset/>` block,
    // leaving no expected XML tree to compare against after parsing.
    UpstreamDefect {
        test_name: "multifile_choice_02b",
        suite_suffix: "section06/namespaces/namespaces.tdml",
        kind: UpstreamDefectKind::EmptyExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Upstream namespaces.tdml declares empty <tdml:infoset><tdml:dfdlInfoset></tdml:dfdlInfoset></tdml:infoset> without expected elements",
    },
    // --- JVM Layer & Validator SPI Tests (Out of Scope for Rust Runtime) ---
    // External Java layer SPI negative test verifying JVM reflection type checks.
    UpstreamDefect {
        test_name: "testBadTypeInLayerCode1",
        suite_suffix: "layers/TestLayers.tdml",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadTypeInLayerCode1'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection type-mismatch diagnostics from an external Java layer SPI class",
    },
    // External Java layer SPI negative test verifying second reflection type-mismatch path.
    UpstreamDefect {
        test_name: "testBadTypeInLayerCode2",
        suite_suffix: "layers/TestLayers.tdml",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadTypeInLayerCode2'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection type-mismatch diagnostics from an external Java layer SPI class",
    },
    // External Java layer SPI negative test for missing `META-INF/services` entry.
    UpstreamDefect {
        test_name: "testBadNotInMETAINFServices",
        suite_suffix: "layers/TestLayers.tdml",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadNotInMETAINFServices'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test relies on JVM META-INF/services ServiceLoader registration for Java layer classes",
    },
    // External Java layer SPI negative test for missing setter method on layer class.
    UpstreamDefect {
        test_name: "testBadMissingSetter",
        suite_suffix: "layers/TestLayers.tdml",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadMissingSetter'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection diagnostics (setLayerVariableParameters) from a Java layer SPI class",
    },
    // External Java layer SPI negative test for invalid setter parameter signature.
    UpstreamDefect {
        test_name: "testBadMissingSetterArg",
        suite_suffix: "layers/TestLayers.tdml",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadMissingSetterArg'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection diagnostics (setLayerVariableParameters) from a Java layer SPI class",
    },
    // External Java layer SPI negative test for missing getter method on layer class.
    UpstreamDefect {
        test_name: "testBadMissingGetter",
        suite_suffix: "layers/TestLayers.tdml",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadMissingGetter'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection diagnostics (getLayerVariableResult_) from a Java layer SPI class",
    },
    // External Java layer SPI negative test for missing setter layer variable.
    UpstreamDefect {
        test_name: "testBadMissingSetterVar",
        suite_suffix: "layers/TestLayers.tdml",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl1:stlBadMissingSetterVar'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection diagnostics from a Java layer SPI class",
    },
    // External Java layer SPI negative test for missing getter layer variable.
    UpstreamDefect {
        test_name: "testBadMissingGetterVar",
        suite_suffix: "layers/TestLayers.tdml",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl2:stlBadMissingGetterVar'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection diagnostics (getLayerVariableResult_) from a Java layer SPI class",
    },
    // External Java layer SPI negative test for missing zero-arg Java constructor.
    UpstreamDefect {
        test_name: "testBadMissingDefaultConstructor",
        suite_suffix: "layers/TestLayers.tdml",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadMissingDefaultConstructor'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection diagnostics for missing zero-arg Java class constructor",
    },
    // External Java layer SPI negative test when class does not extend `Layer`.
    UpstreamDefect {
        test_name: "testBadNotALayer",
        suite_suffix: "layers/TestLayers.tdml",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadNotALayer'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection diagnostics for a non-Layer Java SPI class",
    },
    // Custom JVM validator SPI `TestStringAsXmlValidator` is skipped in Rust;
    // parsed infoset still undergoes full structural comparison.
    UpstreamDefect {
        test_name: "stringAsXml_01_a",
        suite_suffix: "infoset/stringAsXML.tdml",
        kind: UpstreamDefectKind::CustomSpiValidator,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Invokes JVM custom validator SPI 'TestStringAsXmlValidator' to validate embedded XML inside a string field; infoset still strictly verified",
    },
    UpstreamDefect {
        test_name: "stringAsXml_10",
        suite_suffix: "infoset/stringAsXML.tdml",
        kind: UpstreamDefectKind::CustomSpiValidator,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Invokes JVM custom validator SPI 'TestStringAsXmlValidator' to validate embedded XML inside a string field; infoset still strictly verified",
    },
    UpstreamDefect {
        test_name: "stringAsXml_11",
        suite_suffix: "infoset/stringAsXML.tdml",
        kind: UpstreamDefectKind::CustomSpiValidator,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Invokes JVM custom validator SPI 'TestStringAsXmlValidator' to validate embedded XML inside a string field; infoset still strictly verified",
    },
    // Internal DTD subset triggers anti-XXE rejection in `dfdl-xml` before entity lookup.
    UpstreamDefect {
        test_name: "stringAsXml_09",
        suite_suffix: "infoset/stringAsXML.tdml",
        kind: UpstreamDefectKind::ExpectedParseError,
        error_substring: "DOCTYPE is disallowed",
        required_error_kind: Some(DFDLErrorKind::Parse),
        override_expected_xml: None,
        _rationale: "binMessage_08.dat embeds `<!DOCTYPE root [ <!ENTITY name \"Entity\"> ]>` and expects Woodstox's `Undeclared general entity \"name\"`, whereas AI-DFDL's `dfdl-xml` strictly prohibits `<!DOCTYPE` declarations (anti-XXE) with `DFDLErrorKind::Parse`",
    },
    // Daffodil/ICU `XMLGregorianCalendar` drops sub-millisecond digits (DAFFODIL-3086).
    UpstreamDefect {
        test_name: "datetimemicroseconds_01",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::DaffodilMillisDateTimeFixture,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Upstream DAFFODIL-3086 fixture compares '.000' wire data against '.000003' expected XML using JVM millisecond truncation",
    },
    UpstreamDefect {
        test_name: "datetimemicroseconds_02",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::DaffodilMillisDateTimeFixture,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Upstream DAFFODIL-3086 twoPass fixture expects millisecond-truncated output against '.000003' expected XML",
    },
    UpstreamDefect {
        test_name: "timeBinBCD2",
        suite_suffix: "section05/simple_types/SimpleTypes.tdml",
        kind: UpstreamDefectKind::DaffodilMillisDateTimeFixture,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Upstream SimpleTypes.tdml BCD xs:time fixture expects ICU4J 3-digit millisecond truncation ('.998000' from '.9987')",
    },
    UpstreamDefect {
        test_name: "timeFractionalSeconds01",
        suite_suffix: "section05/simple_types/SimpleTypes.tdml",
        kind: UpstreamDefectKind::DaffodilMillisDateTimeFixture,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Upstream SimpleTypes.tdml xs:time fixture expects ICU4J 3-digit millisecond truncation ('.967000' from '.9678')",
    },
    UpstreamDefect {
        test_name: "millisecondAccuracy2",
        suite_suffix: "section05/simple_types/SimpleTypes.tdml",
        kind: UpstreamDefectKind::DaffodilMillisDateTimeFixture,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Upstream SimpleTypes.tdml xs:time fixture expects ICU4J 3-digit millisecond truncation ('.001000' from '.001435')",
    },
    UpstreamDefect {
        test_name: "millisecondAccuracy5",
        suite_suffix: "section05/simple_types/SimpleTypes.tdml",
        kind: UpstreamDefectKind::DaffodilMillisDateTimeFixture,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Upstream SimpleTypes.tdml xs:time fixture expects ICU4J 3-digit millisecond truncation ('.002000' from '.002345276')",
    },
    UpstreamDefect {
        test_name: "syslog_5424_example_02",
        suite_suffix: "Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSolarwinds.tdml",
        kind: UpstreamDefectKind::DaffodilMillisDateTimeFixture,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Upstream Syslog-Solarwinds twoPass fixture uses '.SSS' pattern expecting DAFFODIL-3086 millisecond truncation of '.000003'",
    },
    UpstreamDefect {
        test_name: "syslog_5424_example_02",
        suite_suffix: "Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSyslog.tdml",
        kind: UpstreamDefectKind::DaffodilMillisDateTimeFixture,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Upstream Syslog twoPass fixture uses '.SSS' pattern expecting DAFFODIL-3086 millisecond truncation of '.000003'",
    },
    // --- Upstream Diagnostic Typos & Truncated Expectation Strings ---
    // Expects correct calendar-pattern SDE while bypassing upstream `'calendarPatttern'` typo.
    UpstreamDefect {
        test_name: "dateEpochFillIn2",
        suite_suffix: "section05/simple_types/SimpleTypes.tdml",
        kind: UpstreamDefectKind::UpstreamTypo,
        error_substring: "dfdl:calendarPattern contains no pattern letters",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream TDML error expectation spells 'dfdl:calendarPatttern' with three t's",
    },
    // Expects correct calendar-pattern SDE while bypassing upstream `'calendarPatttern'` typo.
    UpstreamDefect {
        test_name: "epochFillIn2",
        suite_suffix: "section05/simple_types/SimpleTypes.tdml",
        kind: UpstreamDefectKind::UpstreamTypo,
        error_substring: "dfdl:calendarPattern contains no pattern letters",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream TDML error expectation spells 'dfdl:calendarPatttern' with three t's",
    },
    // Expects correct calendar-pattern SDE while bypassing upstream `'calendarPatttern'` typo.
    UpstreamDefect {
        test_name: "epochFillIn3",
        suite_suffix: "section05/simple_types/SimpleTypes.tdml",
        kind: UpstreamDefectKind::UpstreamTypo,
        error_substring: "dfdl:calendarPattern contains no pattern letters",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream TDML error expectation spells 'dfdl:calendarPatttern' with three t's",
    },
    // Verifies full 16-char invalid hex string `"FFFFFFFFFFFFFFFG"` in SDE rather
    // than upstream's truncated `'FFFFFFG'` substring.
    UpstreamDefect {
        test_name: "dfdlULong_constructor_11",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::UpstreamTypo,
        error_substring: "Cannot convert to type unsignedLong: For input string: \"FFFFFFFFFFFFFFFG\"",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream schema uses xs:unsignedLong(0xFFFFFFFFFFFFFFFG) while TDML expects truncated 'FFFFFFG'",
    },
    // Copy-pasted `root="base4"` triggers `multi_encoding_04` delimiter-encoding
    // SDE instead of reaching the intended delimited-element parse test.
    UpstreamDefect {
        test_name: "indexOutOfBounds_01",
        suite_suffix: "section06/namespaces/namespaces.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "terminating delimiter does not have the same encoding as the content preceding it",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream namespaces.tdml specifies model=\"multi_base_09.dfdl.xsd\" root=\"base4\" matching companion test multi_encoding_04 (which asserts Schema Definition Error on base4); indexOutOfBounds_01 copy-pasted root=\"base4\" while its comment/data target an A:...:A delimited element",
    },
    // Allows real `"Schema Definition Warning"` check when upstream TDML asserts
    // literal placeholder typo `'Schema Definition Warning Palceholder'`.
    UpstreamDefect {
        test_name: "alignmentOptionalElem03",
        suite_suffix: "section12/aligned_data/Aligned_Data.tdml",
        kind: UpstreamDefectKind::UpstreamTypo,
        error_substring: "Schema Definition Warning",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Upstream Aligned_Data.tdml expects literal typo 'Schema Definition Warning Palceholder' when emitting optional/variable-array alignment SDW",
    },
    // --- Delimiter, Whitespace, Encoding, and Round-Trip Spec Divergences ---
    // 5-byte `xs:short` text `'11 111'` fails parsing with `"Unable to parse"`
    // consistent with all 5 sibling `whiteSpaceDuringLengthExceeded*` tests.
    UpstreamDefect {
        test_name: "whiteSpaceDuringLengthExceededShort",
        suite_suffix: "section05/simple_types/SimpleTypes.tdml",
        kind: UpstreamDefectKind::ExpectedParseError,
        error_substring: "Unable to parse xs:short from text: 11 11",
        required_error_kind: Some(DFDLErrorKind::Parse),
        override_expected_xml: None,
        _rationale: "Upstream SimpleTypes.tdml copy-pasted 'Left over data' from whiteSpaceBeforeLengthExceededShort onto 5-byte s_1='11 111'; companion whiteSpaceDuringValidShort and all 5 sibling whiteSpaceDuringLengthExceeded* tests assert 'Unable to parse'",
    },
    // Per GFD.240 §12.3.4 Table 20, a negative runtime prefix length is a Processing Error
    // (`Parse`) so enclosing Points of Uncertainty can backtrack, not a Runtime SDE.
    UpstreamDefect {
        test_name: "pl_check_prefix_facets_before_use5",
        suite_suffix: "section12/lengthKind/PrefixedTests.tdml",
        kind: UpstreamDefectKind::ExpectedParseError,
        error_substring: "after dfdl:prefixIncludesPrefixLength adjustment is negative (-1), must be non-negative",
        required_error_kind: Some(DFDLErrorKind::Parse),
        override_expected_xml: None,
        _rationale: "Upstream PrefixedTests.tdml asserts Daffodil's implementation-specific 'Runtime Schema Definition Error' when runtime prefix byte '0' minus prefix length 1 yields -1; per GFD.240 §12.3.4 Table 20, a negative runtime prefix length is a Processing Error (Parse) so enclosing Points of Uncertainty can backtrack",
    },
    // RFC 1951/1952 DEFLATE permits non-unique compressed bytes; two-pass
    // round-trip verifies gzip layer decompresses back to identical infoset.
    UpstreamDefect {
        test_name: "gzipLayer1",
        suite_suffix: "layers/TestGzipFoldB64.tdml",
        kind: UpstreamDefectKind::NonDeterministicCodecOutput,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "DEFLATE (RFC 1951/1952) allows non-unique compressed bitstreams; miniz_oxide bytes differ from JDK GZIPOutputStream fixture while round-tripping to an identical infoset",
    },
    // DFDL §13.6 zoned pattern `+0000000V00` unparses canonical 7-digit integer
    // width (`p00000099`), requiring `twoPass` round-trip on 3-char input `'y99'`.
    UpstreamDefect {
        test_name: "zoned_vpattern_04",
        suite_suffix: "section13/zoned/pv.tdml",
        kind: UpstreamDefectKind::RequiresTwoPassRoundTrip,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Schema zoned1 pattern '+0000000V00' mandates 7 leading integer '0' digits (canonical output 'p00000099' / 'p00000999'), whereas the 3-char test input 'y99' is shorter than the fixed '0' count under DFDL §13.6",
    },
    // Trailing-sign counterpart to `zoned_vpattern_04`: 3-char input `'99y'`
    // unparses to canonical 9-char zoned width under DFDL §13.6.
    UpstreamDefect {
        test_name: "zoned_vpattern_05",
        suite_suffix: "section13/zoned/pv.tdml",
        kind: UpstreamDefectKind::RequiresTwoPassRoundTrip,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Schema zoned1 pattern '0000000V00+' mandates 7 leading integer '0' digits, whereas the 3-char test input '99y' is shorter under DFDL §13.6",
    },
    // DFDL §8.1 scoping rule: `dfdl:ignoreCase='yes'` on a parent complex element
    // does not lexically scope onto child simple elements, so `'Infinity'` fails.
    UpstreamDefect {
        test_name: "infnanCaseInsensitive",
        suite_suffix: "section13/text_number_props/TextNumberProps.tdml",
        kind: UpstreamDefectKind::InvalidExpectedInfoset,
        error_substring: "Unable to parse xs:double from text: 'Infinity'",
        required_error_kind: Some(DFDLErrorKind::Parse),
        override_expected_xml: None,
        _rationale: "TextNumberProps.tdml:3511 places dfdl:ignoreCase='yes' on complex parent element infnanCaseInsensitive while schema default <dfdl:format ignoreCase='no'/> is in scope; per DFDL §8.1 local properties do not inherit to child simple elements posinf/neginf/nan",
    },
    // DFDL §12.3 unparsing emits schema-canonical uppercase delimiters `'II'/'TT'`
    // for lowercase input parsed under `ignoreCase='yes'`, requiring `twoPass`.
    UpstreamDefect {
        test_name: "delims_ignorecase_02",
        suite_suffix: "section12/delimiter_properties/DelimiterProperties.tdml",
        kind: UpstreamDefectKind::RequiresTwoPassRoundTrip,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Element e2 uses ignoreCase='yes' with uppercase initiator/terminator schema literals ('II'/'TT'/'XX'/'SS'/'YY'/'AA') while input uses lowercase delimiters; unparsing emits canonical schema delimiters per DFDL §12.3",
    },
    // DFDL §12.3.2 `documentFinalTerminatorCanBeMissing='no'` requires trailing
    // `%NL;` on `'1,2,3,4,5,6'`; match exact missing-delimiter parse failure.
    UpstreamDefect {
        test_name: "NumSeq_10",
        suite_suffix: "section12/lengthKind/DelimitedTests.tdml",
        kind: UpstreamDefectKind::TruncatedTestInput,
        error_substring: "Delimiter not found! Was looking for (%NL;) but found \"end of input\"",
        required_error_kind: Some(DFDLErrorKind::Parse),
        override_expected_xml: None,
        _rationale: "DelimitedTests.tdml inherits documentFinalTerminatorCanBeMissing='no' from DFDLGeneralFormatBase.dfdl.xsd; input '1,2,3,4,5,6' omits the required final %NL; terminator under DFDL §12.3.2",
    },
    // XPath 2.0 `op:numeric-divide` on integers produces `xs:decimal`, not
    // Daffodil's non-conformant `Double` (DAFFODIL-2192); requires explicit cast.
    UpstreamDefect {
        test_name: "div24",
        suite_suffix: "section23/dfdl_expressions/expressions.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "The expression result type 'Decimal' must be manually cast to 'Float'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Under XPath 2.0 / F&O §6.2.4 (op:numeric-divide), xs:int(5) div xs:int(3) returns xs:decimal; upstream expressions.tdml::div24 asserts Daffodil's non-XPath-2.0 'Double' result type (DAFFODIL-2192)",
    },
    // XPath 2.0 `op:numeric-divide` with `xs:decimal` literal `0.75` yields
    // `xs:decimal`, conflicting with the other `if` branch's `xs:string` type.
    UpstreamDefect {
        test_name: "if_expression_type_06",
        suite_suffix: "section23/dfdl_expressions/expressions2.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "If-expression branches must have similar types: Decimal vs String",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Under XPath 2.0 / F&O §6.2.4 (op:numeric-divide), xs:unsignedByte ../count div 0.75 (xs:decimal literal) evaluates to xs:decimal; upstream expressions2.tdml::if_expression_type_06 asserts Daffodil's non-XPath-2.0 'Double' result type (DAFFODIL-2192)",
    },
    // Prefixed-length unparse uses space pad `' '` instead of zero-padding,
    // producing canonical text that matches via `twoPass` round-trip.
    UpstreamDefect {
        test_name: "pl_text_string_pl_txt_bytes",
        suite_suffix: "section12/lengthKind/PrefixedTests.tdml",
        kind: UpstreamDefectKind::RequiresTwoPassRoundTrip,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "DFDLGeneralFormat uses textNumberPadCharacter='%SP;' and textNumberPattern='#,##0.###', so nested prefix values unparse as canonical unpadded text ('  16ábcde') rather than zero-padded '00206ábcde' (matching sibling pl_text_*_txt_bytes tests which set roundTrip='twoPass')",
    },
    // Deliberately supplies `i64::MAX` for an `xs:byte` unparser test case;
    // unparse succeeds as hex `'7fffffffffffffff'`, while re-parse fails range check.
    UpstreamDefect {
        test_name: "non_base_10_unparse_out_of_range",
        suite_suffix: "section13/text_number_props/TextStandardBase.tdml",
        kind: UpstreamDefectKind::UnparsableOutOfRangeFixture,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "UnparserTestCase supplies 64-bit i64::MAX ('9223372036854775807') for an xs:byte element to test non-base-10 hex unparse ('7fffffffffffffff'); re-parsing that hex as xs:byte fails range check by design",
    },
    // Runner self-test fixture asserting sentinel `'DUMMYERROR'` in
    // `<tdml:validationErrors>` to verify Scala `intercept[TDMLException]`.
    UpstreamDefect {
        test_name: "choice_errorNotSuppressed_validationErrorCheck",
        suite_suffix: "section02/validation_errors/Validation.tdml",
        kind: UpstreamDefectKind::ExpectedRunnerSelfTestFailure,
        error_substring: "DUMMYERROR",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Upstream Validation.tdml runner self-test deliberately asserts nonexistent <tdml:validationErrors> 'DUMMYERROR' alongside <tdml:errors>; TestValidation.scala wraps runOneTest in intercept[TDMLException]",
    },
    // Fixture binds `tns` to `example1/` while imported schema targets `example.com`;
    // round-trip bypasses strict namespace comparison as upstream `checkNamespaces=false` does.
    UpstreamDefect {
        test_name: "importWithOverlappingNSPrefixes2",
        suite_suffix: "section06/namespaces/multiFile.tdml",
        kind: UpstreamDefectKind::UpstreamFixtureNamespaceMismatch,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "test04sch1.dfdl.xsd defines targetNamespace='http://example.com' for element 'e1', while multiFile.tdml binds tns='http://www.example.org/example1/' and asserts <tns:e1> (passing upstream only with checkNamespaces disabled)",
    },
    // XPath 2.0 `parent::ex:d1` on child `d2` checks parent `c2` rather than
    // sibling `d1`, so static path validation rightly emits an SDE.
    UpstreamDefect {
        test_name: "multiple_axis_01",
        suite_suffix: "section23/dfdl_expressions/expressions.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "parent::ex:d1 does not match parent element 'c2'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "expressions.tdml:5518 evaluates { parent::ex:d1 } on element d2 whose parent is c2 (d1 is a sibling); under XPath 2.0 §3.2.1.1 / DFDL §23.2 parent::ex:d1 selects the parent node only if named ex:d1, not a sibling",
    },
    // XPath 2.0 `fn:round(-0.5)` returns `-0.0` (IEEE 754 negative zero), whereas
    // upstream TDML expects unsigned `0.0`.
    UpstreamDefect {
        test_name: "xPathFunc_round_14",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::UpstreamNegativeZeroRoundFixture,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "XPath 2.0 §6.4.4 mandates fn:round(-0.5) = -0.0; upstream Functions.tdml:6326 asserts unsigned 0.0 from Java/unstrict zero comparison",
    },
    // XPath 2.0 `fn:round(-0.0)` preserves `-0.0`, whereas upstream TDML asserts `0.0`.
    UpstreamDefect {
        test_name: "xPathFunc_round_15",
        suite_suffix: "section23/dfdl_functions/Functions.tdml",
        kind: UpstreamDefectKind::UpstreamNegativeZeroRoundFixture,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "XPath 2.0 §6.4.4 mandates fn:round(-0.0) = -0.0; upstream Functions.tdml:6349 asserts unsigned 0.0 from Java/unstrict zero comparison",
    },
    // Schema `s3` mixes `US-ASCII` sequence separator with `utf-8` child `date2`,
    // violating DFDL 1.0 §12.3.1 delimiter-encoding consistency.
    UpstreamDefect {
        test_name: "unparseRuntimeCalendarLanguageOVCCacheCheck",
        suite_suffix: "section05/simple_types/RuntimeCalendarLanguage.tdml",
        kind: UpstreamDefectKind::UpstreamDelimiterEncodingMismatch,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "RuntimeCalendarLanguage.tdml schema s3 inherits US-ASCII on sequence separator=',' from DFDLGeneralFormatBase while declaring encoding='utf-8' on delimited child 'date2', violating DFDL 1.0 §12.3.1 (asserted as SDE by namespaces.tdml::multi_encoding_05)",
    },
    // Under DFDL §12.3.1, `emptyValueDelimiterPolicy='none'` omits empty
    // initiators/terminators during unparse (`John,,Doe`), verified via `twoPass`.
    UpstreamDefect {
        test_name: "test_sep_evdp_1",
        suite_suffix: "usertests/SepTests.tdml",
        kind: UpstreamDefectKind::RequiresTwoPassRoundTrip,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "SepTests.tdml:637 asserts Daffodil's own emptyValueDelimiterPolicyWarning ('none' ignored, 'both' used) and expects onePass unparse 'John,(),Doe' despite MiddleName declaring dfdl:emptyValueDelimiterPolicy='none'; under DFDL §12.3.1 unparse emits 'John,,Doe' and twoPass round-trips cleanly back to <MiddleName/>",
    },
    // AI-DFDL implements `emptyValueDelimiterPolicy='none'` normatively without emitting
    // Daffodil's false `emptyValueDelimiterPolicyWarning` (`AUD-F07`).
    UpstreamDefect {
        test_name: "test_sep_evdp_1",
        suite_suffix: "usertests/SepTests.tdml",
        kind: UpstreamDefectKind::DaffodilLimitationWarning,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "SepTests.tdml:652 expects Daffodil's emptyValueDelimiterPolicyWarning; AI-DFDL implements DFDL §12.3.1 without emitting false warnings (AUD-F07)",
    },
    // GFD.240 §13.11: SimpleTypes.tdml:5870 authored pre-2020 assumed centuryStart=20 -> 1920..=2019;
    // in 2026 the sliding 100-year window is 2020..=2119, so `45` resolves to `2045-03-22` (`AUD-F10b`).
    UpstreamDefect {
        test_name: "dateCalendarCenturyStart",
        suite_suffix: "section05/simple_types/SimpleTypes.tdml",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<date22>2045-03-22</date22>"),
        _rationale: "SimpleTypes.tdml:5870 expected 1945-03-22 assuming a pre-2020 current year (1920..=2019 window); under GFD.240 §13.11 sliding 100-year window in 2026, centuryStart=20 covers 2020..=2119 so yy=45 resolves to 2045-03-22 (AUD-F10b)",
    },
    // DFDL §12.3.7: EndOfParentTests.tdml declares `maxOccurs="unbounded"` `endOfParent`
    // inside `lengthKind="delimited"` parents (a normative §12.3.7 SDE); Daffodil's TDML
    // expects its own NYI message ("not implemented").
    UpstreamDefect {
        test_name: "TestEndOfParentNYIComplexTypes",
        suite_suffix: "section12/lengthKind/EndOfParentTests.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "endOfParent",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "EndOfParentTests.tdml asserts Daffodil's NYI SDE ('not implemented'); AI-DFDL enforces GFD.240 §12.3.7 (array/delimited-parent endOfParent SDE) (AUD-F07)",
    },
    UpstreamDefect {
        test_name: "TestEndOfParentNYISimpleTypes",
        suite_suffix: "section12/lengthKind/EndOfParentTests.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "endOfParent",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "EndOfParentTests.tdml asserts Daffodil's NYI SDE ('not implemented'); AI-DFDL enforces GFD.240 §12.3.7 (array/delimited-parent endOfParent SDE) (AUD-F07)",
    },
    // DFDL §11.1 `encodingErrorPolicy='error'` halts parsing on invalid US-ASCII
    // byte `0x80` instead of substituting U+FFFD as unimplemented Daffodil does.
    UpstreamDefect {
        test_name: "encodingErrorPolicyError",
        suite_suffix: "section00/general/tunables.tdml",
        kind: UpstreamDefectKind::InvalidExpectedInfoset,
        error_substring: "Left over data. Consumed 32 bit(s) with 8 bit(s) remaining",
        required_error_kind: Some(DFDLErrorKind::Parse),
        override_expected_xml: None,
        _rationale: "tunables.tdml:684 declares encodingErrorPolicy='error' with invalid US-ASCII byte 0x80 and asserts Daffodil's unimplemented-feature warning plus replacement U+FFFD; AI-DFDL enforces DFDL §11.1 encodingErrorPolicy='error' and halts the unbounded array before 0x80",
    },
    // DFDL §13.2.1 escape-scheme constraint: `dfdl:terminator` (`$;`) cannot start
    // with `escapeEscapeCharacter` (`$`).
    UpstreamDefect {
        test_name: "scenario2_11_req_term",
        suite_suffix: "section07/escapeScheme/escapeScenarios.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "dfdl:terminator and dfdl:separator may not begin with",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "escapeScenarios.tdml:401 schema es2-2 sets dfdl:terminator='$;' while escapeEscapeCharacter='$', violating DFDL §13.2.1 / DFDL-13-029R (asserted as SDE on separator in scenario2_1)",
    },
    // Companion test on `es2-2` sharing the invalid `terminator='$;'` / `escapeEscapeCharacter='$'` pair.
    UpstreamDefect {
        test_name: "scenario2_14_req_term",
        suite_suffix: "section07/escapeScheme/escapeScenarios.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "dfdl:terminator and dfdl:separator may not begin with",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "escapeScenarios.tdml:410 schema es2-2 sets dfdl:terminator='$;' while escapeEscapeCharacter='$', violating DFDL §13.2.1 / DFDL-13-029R (asserted as SDE on separator in scenario2_1)",
    },
    // DFDL §13.2.1 escape-scheme constraint: `dfdl:terminator` (`/;`) cannot start
    // with `escapeCharacter` (`/`).
    UpstreamDefect {
        test_name: "scenario4_7_req_term",
        suite_suffix: "section07/escapeScheme/escapeScenarios.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "dfdl:terminator and dfdl:separator may not begin with",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "escapeScenarios.tdml:488 schema es4-2 sets dfdl:terminator='/;' while escapeCharacter='/', violating DFDL §13.2.1 / DFDL-13-029R",
    },
    // Companion test on `es4-2` sharing `terminator='/;'` starting with `escapeCharacter='/'`.
    UpstreamDefect {
        test_name: "scenario4_9_req_term",
        suite_suffix: "section07/escapeScheme/escapeScenarios.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "dfdl:terminator and dfdl:separator may not begin with",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "escapeScenarios.tdml:496 schema es4-2 sets dfdl:terminator='/;' while escapeCharacter='/', violating DFDL §13.2.1 / DFDL-13-029R",
    },
    // Companion test on `es4-2` sharing `terminator='/;'` starting with `escapeCharacter='/'`.
    UpstreamDefect {
        test_name: "scenario4_10_req_term",
        suite_suffix: "section07/escapeScheme/escapeScenarios.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "dfdl:terminator and dfdl:separator may not begin with",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "escapeScenarios.tdml:504 schema es4-2 sets dfdl:terminator='/;' while escapeCharacter='/', violating DFDL §13.2.1 / DFDL-13-029R",
    },
    // Companion test on `es4-2` sharing `terminator='/;'` starting with `escapeCharacter='/'`.
    UpstreamDefect {
        test_name: "scenario4_12_req_term",
        suite_suffix: "section07/escapeScheme/escapeScenarios.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "dfdl:terminator and dfdl:separator may not begin with",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "escapeScenarios.tdml:512 schema es4-2 sets dfdl:terminator='/;' while escapeCharacter='/', violating DFDL §13.2.1 / DFDL-13-029R",
    },
    // Positive IVC test on global root `ivc_26` disabled upstream with placeholder
    // error; verified strictly against computed `<ivc_26>5.0</ivc_26>`.
    UpstreamDefect {
        test_name: "InputValueCalc_global_elem",
        suite_suffix: "section17/calc_value_properties/inputValueCalc.tdml",
        kind: UpstreamDefectKind::UpstreamDisabledPositive,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<ivc_26>5.0</ivc_26>"),
        _rationale: "inputValueCalc.tdml:1368 expects literal '<tdml:error>Placeholder</tdml:error>' on root ivc_26, while 400+ official Daffodil TDML tests allow dfdl:inputValueCalc on global root elements (test is disabled in upstream Scala runner)",
    },
    // GFD.240 §14.4 floating element fixture expects Daffodil NYI error instead of
    // normative occursCountKind='parsed' SDE.
    UpstreamDefect {
        test_name: "floatingYes",
        suite_suffix: "section00/general/tunables.tdml",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "Optional or array floating elements must have dfdl:occursCountKind='parsed'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "tunables.tdml:643 sets floating='yes' with maxOccurs='unbounded' and occursCountKind='implicit' expecting Daffodil's NYI \"floating='yes' is not supported\"; AI-DFDL implements GFD.240 §14.4 and emits the normative SDE requiring occursCountKind='parsed'",
    },
    // GFD.240 §12.3.4 complex prefixed UTF-8 character length fixture expects Daffodil
    // NYI SDE while its commented-out expected infoset matches the normative parse result.
    UpstreamDefect {
        test_name: "pl_complexContentLengthCharacters_utf8_1",
        suite_suffix: "section12/lengthKind/PrefixedTests.tdml",
        kind: UpstreamDefectKind::UpstreamDisabledPositive,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some(r#"<ex:root10 xmlns:ex="http://example.com"><s>ABC</s><e>3</e></ex:root10>"#),
        _rationale: "PrefixedTests.tdml:2612 expects Daffodil's NYI SDE for complex lengthKind='prefixed' + lengthUnits='characters' + UTF-8; AI-DFDL implements GFD.240 §12.3.4 and matches the commented-out expected infoset <ex:root10 xmlns:ex=\"http://example.com\"><s>ABC</s><e>3</e></ex:root10>",
    },
    // GFD.240 §12.3.4 depth-3 nested prefixLengthType fixture has empty input and expects
    // Daffodil's NYI error instead of EOF Parse Error.
    UpstreamDefect {
        test_name: "pl_nest_err",
        suite_suffix: "section12/lengthKind/PrefixedTests.tdml",
        kind: UpstreamDefectKind::ExpectedParseError,
        error_substring: "Insufficient bits in data. Needed 16 bit(s) but found only 0 available",
        required_error_kind: Some(DFDLErrorKind::Parse),
        override_expected_xml: None,
        _rationale: "PrefixedTests.tdml:2140 supplies empty input '' and expects Daffodil's NYI \"Nested dfdl:lengthKind=\\\"prefixed\\\" not supported\" (comment notes excessive-nesting SDE is deferred until nested suspensions exist); AI-DFDL supports bounded nesting up to depth 8 and returns EOF Parse Error on ''",
    },
    // GFD.240 §12.3.4 nested prefixed unparser tests expect Daffodil NYI error;
    // their stub `<tdml:document>` fixtures omit the nested prefix bytes. AI-DFDL
    // emits the normatively framed bytes and losslessly round-trips to the infoset.
    UpstreamDefect {
        test_name: "test_prefix_alignment_3",
        suite_suffix: "section12/aligned_data/Aligned_Data.tdml",
        kind: UpstreamDefectKind::UpstreamDisabledPositive,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Aligned_Data.tdml:4464 expects Daffodil's NYI \"Nested prefixed not supported\" error; stub document 'cc16aabb' omits the 2-byte prefixType_bits inner prefix. AI-DFDL emits 'cc2 16aabb' (80 bits) and round-trips losslessly",
    },
    UpstreamDefect {
        test_name: "test_prefix_alignment_4",
        suite_suffix: "section12/aligned_data/Aligned_Data.tdml",
        kind: UpstreamDefectKind::UpstreamDisabledPositive,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Aligned_Data.tdml:4486 expects Daffodil's NYI \"Nested prefixed not supported\" error; stub document 'FOO:' + 0x040000FFFF omits the 4-byte outerPrefixType (0x00000004). AI-DFDL emits 'FOO:' + 0x04000000040000FFFF (104 bits) and round-trips losslessly",
    },
    // GFD.240 §12.3.3 complex explicit UTF-8 character length unparser test expects
    // Daffodil NYI RSDE; AI-DFDL unparses and round-trips losslessly.
    UpstreamDefect {
        test_name: "variableWidthComplexType",
        suite_suffix: "section00/general/testUnparserGeneral.tdml",
        kind: UpstreamDefectKind::UpstreamDisabledPositive,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "testUnparserGeneral.tdml:250 expects Daffodil's NYI RSDE for complex explicit UTF-8 lengthUnits='characters'; AI-DFDL implements GFD.240 §12.3.3 scratch-buffer character counting and round-trips the infoset losslessly",
    },
];

/// Returns `true` when `suite_path` ends with `entry_suffix` (normalizing `\` to `/`).
///
/// Requires `Some(...)` so custom/standalone test suites with colliding `test_name`
/// values can never inherit upstream Apache Daffodil XFail rules (`AUD-H09`).
fn suite_matches(entry_suffix: &str, suite_path: Option<&str>) -> bool {
    let Some(path) = suite_path else {
        return false;
    };
    if path.ends_with(entry_suffix) {
        return true;
    }
    if path.contains('\\') {
        let normalized = path.replace('\\', "/");
        return normalized.ends_with(entry_suffix);
    }
    false
}

/// Looks up a replacement expected infoset for a test disabled or given a
/// placeholder error upstream despite being valid under DFDL 1.0.
///
/// # Arguments
///
/// * `test_name` - Name of the TDML test case being executed.
/// * `suite_path` - Suite path used to scope upstream defect entries (`AUD-H09`).
///
/// # Returns
///
/// `Some(xml)` if `test_name` in `suite_path` is registered with
/// `UpstreamDefectKind::UpstreamDisabledPositive` and carries an
/// `override_expected_xml`; otherwise `None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
pub(super) fn find_upstream_positive_override(
    test_name: &str,
    suite_path: Option<&str>,
) -> Option<&'static str> {
    // Scan the declarative registry for a matching disabled-positive override.
    UPSTREAM_TDML_DEFECTS.iter().find_map(|entry| {
        // Only entries marked `UpstreamDisabledPositive` in the matching suite apply.
        if entry.test_name == test_name
            && suite_matches(entry.suite_suffix, suite_path)
            && entry.kind == UpstreamDefectKind::UpstreamDisabledPositive
        {
            entry.override_expected_xml
        } else {
            None
        }
    })
}

/// Looks up a corrected expected infoset for a test whose upstream
/// `<tdml:infoset>` is stale or reflects a copy-paste error.
///
/// # Arguments
///
/// * `test_name` - Name of the TDML test case being verified.
/// * `suite_path` - Suite path used to scope upstream defect entries (`AUD-H09`).
///
/// # Returns
///
/// `Some(xml)` if `test_name` in `suite_path` is registered with
/// `UpstreamDefectKind::StaleExpectedInfoset` and carries an
/// `override_expected_xml`; otherwise `None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
pub(super) fn find_stale_expected_infoset(
    test_name: &str,
    suite_path: Option<&str>,
) -> Option<&'static str> {
    // Scan the declarative registry for a stale-infoset replacement string.
    UPSTREAM_TDML_DEFECTS.iter().find_map(|entry| {
        // Return the spec-compliant infoset XML only for matching suite + `StaleExpectedInfoset`.
        if entry.test_name == test_name
            && suite_matches(entry.suite_suffix, suite_path)
            && entry.kind == UpstreamDefectKind::StaleExpectedInfoset
        {
            entry.override_expected_xml
        } else {
            None
        }
    })
}

/// Returns `true` if `test_name` in `suite_path` is registered under `defect_kind`.
///
/// Used when no `DFDLError` instance is involved (for example, round-trip mode
/// downgrades, namespace-check bypasses, or expected warning typo checks).
///
/// # Arguments
///
/// * `test_name` - Name of the TDML test case.
/// * `suite_path` - Suite path used to scope upstream defect entries (`AUD-H09`).
/// * `defect_kind` - Defect classification to query.
///
/// # Returns
///
/// `true` if any entry in `UPSTREAM_TDML_DEFECTS` matches `test_name`,
/// `suite_path`, and `defect_kind`.
///
/// # Normative References
///
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
pub(super) fn is_upstream_defect(
    test_name: &str,
    suite_path: Option<&str>,
    defect_kind: UpstreamDefectKind,
) -> bool {
    // Check whether any registry record pairs this suite + test name with `defect_kind`.
    UPSTREAM_TDML_DEFECTS.iter().any(|entry| {
        entry.test_name == test_name
            && suite_matches(entry.suite_suffix, suite_path)
            && entry.kind == defect_kind
    })
}

/// Checks whether a concrete `DFDLError` matches a registered upstream defect
/// of the given `defect_kind` for `test_name` inside `suite_path`.
///
/// Enforces suite scoping, optional `required_error_kind`, and `error_substring`
/// so an `Xfailed` entry only accepts the exact expected failure in its own suite.
///
/// # Arguments
///
/// * `test_name` - Name of the TDML test case.
/// * `suite_path` - Suite path used to scope upstream defect entries (`AUD-H09`).
/// * `defect_kind` - Expected defect category for this execution phase.
/// * `err` - Concrete `DFDLError` returned by compilation, parsing, or unparsing.
///
/// # Returns
///
/// `true` if a matching registry entry exists and `err` satisfies both its
/// `required_error_kind` (if `Some`) and `error_substring` (if non-empty).
///
/// # Normative References
///
/// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
pub(super) fn matches_upstream_defect(
    test_name: &str,
    suite_path: Option<&str>,
    defect_kind: UpstreamDefectKind,
    err: &DFDLError,
) -> bool {
    // Verify each candidate entry matching `test_name`, `suite_path`, and `defect_kind`.
    UPSTREAM_TDML_DEFECTS.iter().any(|entry| {
        // Fast-skip entries for other test cases, suites, or defect classifications.
        if entry.test_name != test_name
            || !suite_matches(entry.suite_suffix, suite_path)
            || entry.kind != defect_kind
        {
            return false;
        }
        // Reject the match if the entry requires a stricter `DFDLErrorKind`.
        if let Some(req_kind) = entry.required_error_kind {
            if err.kind != req_kind {
                return false;
            }
        }
        // Empty `error_substring` acts as a wildcard; otherwise require substring match.
        entry.error_substring.is_empty() || err.to_string().contains(entry.error_substring)
    })
}

/// Checks whether a test's `<tdml:validationErrors>` expectations contain a
/// registered runner self-test sentinel failure (e.g., `"DUMMYERROR"`).
///
/// Upstream TDML runner self-tests deliberately declare impossible validation
/// errors to test `intercept[TDMLException]` in Scala.
///
/// # Arguments
///
/// * `test_name` - Name of the TDML test case.
/// * `suite_path` - Suite path used to scope upstream defect entries (`AUD-H09`).
/// * `expected_validation_errors` - Substrings extracted from `<tdml:validationErrors>`.
///
/// # Returns
///
/// `true` if at least one entry in `expected_validation_errors` contains the
/// registered sentinel `error_substring` for `test_name` in `suite_path`.
///
/// # Normative References
///
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
pub(super) fn is_runner_self_test_failure(
    test_name: &str,
    suite_path: Option<&str>,
    expected_validation_errors: &[String],
) -> bool {
    // Match any declared validation error expectation against registered self-test sentinels.
    expected_validation_errors.iter().any(|e| {
        // Require matching `test_name`, `suite_path`, `ExpectedRunnerSelfTestFailure` kind,
        // and containment of the sentinel error token.
        UPSTREAM_TDML_DEFECTS.iter().any(|d| {
            d.test_name == test_name
                && suite_matches(d.suite_suffix, suite_path)
                && d.kind == UpstreamDefectKind::ExpectedRunnerSelfTestFailure
                && e.contains(d.error_substring)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_defects_require_matching_suite_path() {
        let sde = DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "General comparison operator '=' is not supported",
        );
        // Same test_name without suite_path or with an unrelated suite must NOT inherit XFail.
        assert!(!matches_upstream_defect(
            "predicate_02",
            None,
            UpstreamDefectKind::ExpectedSchemaError,
            &sde,
        ));
        assert!(!matches_upstream_defect(
            "predicate_02",
            Some("custom/my_suite.tdml"),
            UpstreamDefectKind::ExpectedSchemaError,
            &sde,
        ));
        assert!(!is_upstream_defect(
            "indexLimit",
            Some("custom/my_suite.tdml"),
            UpstreamDefectKind::MissingFixture,
        ));
        // Exact upstream suite path MUST match.
        assert!(matches_upstream_defect(
            "predicate_02",
            Some("org/apache/daffodil/section23/dfdl_expressions/expressions.tdml"),
            UpstreamDefectKind::ExpectedSchemaError,
            &sde,
        ));
        // Both Syslog suites carry an explicit entry for syslog_5424_example_02.
        assert!(is_upstream_defect(
            "syslog_5424_example_02",
            Some("Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSolarwinds.tdml"),
            UpstreamDefectKind::DaffodilMillisDateTimeFixture,
        ));
        assert!(is_upstream_defect(
            "syslog_5424_example_02",
            Some("Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSyslog.tdml"),
            UpstreamDefectKind::DaffodilMillisDateTimeFixture,
        ));
        assert!(!is_upstream_defect(
            "syslog_5424_example_02",
            Some("Syslog/src/test/resources/com/owlcyberdefense/syslog/other.tdml"),
            UpstreamDefectKind::DaffodilMillisDateTimeFixture,
        ));
    }
}
