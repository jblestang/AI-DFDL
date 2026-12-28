//! TDML test suite execution loop and parser/unparser test case driver.
//!
//! Orchestrates end-to-end execution of parsed `TdmlTestSuite` definitions across
//! schema resolution, compilation caching, document bitstream assembly, parser and
//! unparser invocation, diagnostic verification, and multi-pass round-trip checks.
//!
//! # Architecture Role
//!
//! Each test case in `TdmlTestSuite::test_cases` flows through a deterministic pipeline:
//!
//! ```text
//! TdmlTestCase
//!   ├─► resolve_case_schema_and_dirs          (embedded <tdml:defineSchema> or .dfdl.xsd)
//!   ├─► load_case_infoset_and_root            (expected/input XML infoset + inferred root)
//!   ├─► load_case_config_tunables_and_bindings(<tdml:defineConfig> tunables & external vars)
//!   ├─► compile_case_schema                   (cached via SchemaCacheKey -> SemanticSchema)
//!   ├─► assemble_document_bytes_and_bits_with_base_dir (documentPart byte/bit concatenation)
//!   └─► run_parser_case / run_unparser_case   (ParserEngine / UnparserEngine + round-trip)
//!         └─► CaseOutcome::{Passed, Xfailed, Failed} ──► TdmlReport
//! ```
//!
//! # Key Invariants
//!
//! - **Deterministic schema caching**: `SchemaCompileCache` keys compiled `SemanticSchema`
//!   results (and cached compilation errors plus compile warnings) on `SchemaCacheKey`, which
//!   hashes every compiler tunable, warning policy, inferred root, and schema source name.
//! - **Bit-exact framing**: Both parser input and unparser output track exact bit lengths
//!   (`total_bits` / `written_bits`) via `BitReader::set_bit_limit` and `BitWriter`, rather
//!   than assuming whole-byte alignment.
//! - **Hidden group stripping**: `InfosetDocument::strip_hidden` removes DFDL hidden groups
//!   (`dfdl:hiddenGroupRef`) prior to infoset comparison or round-trip re-unparsing.
//! - **Diagnostic accounting**: Validation errors and schema/runtime warnings are verified
//!   even on negative test cases (when `expected_errors` is non-empty) via
//!   `finalize_diagnostic_outcome`.
//! - **Upstream defect isolation**: Known bugs or stale fixtures in the upstream Apache
//!   Daffodil test suite are surfaced as `CaseOutcome::Xfailed` through `upstream_defects`
//!   predicates rather than altering core DFDL engine semantics.
//!
//! # Execution Modes & Diagnostic Precedence
//!
//! Test cases fall into four functional categories driven by `TdmlTestCaseKind` and
//! expectation elements:
//!
//! 1. **Positive parser tests** (`expected_errors.is_empty()`): Parse assembled bytes/bits,
//!    strip hidden groups, check validation errors and warnings, compare the expected infoset
//!    XML, and run 1-pass / 2-pass / 3-pass round-trip verification (`RoundTripMode`).
//! 2. **Validation-only parser tests** (`expected_errors.is_empty()`, `infoset_text.is_none()`,
//!    `!expected_validation_errors.is_empty()`): Allow `DFDLErrorKind::Validation` aborts
//!    or accumulated validation diagnostics to satisfy `<tdml:validationErrors>` without an infoset.
//! 3. **Negative parser/unparser tests** (`!expected_errors.is_empty()`): Require either an
//!    error during fixture loading, schema compilation, infoset parsing, or execution matching
//!    `expected_errors` (`All` or `Any`), or (for unparser tests) a synthesized TDML output
//!    data/length diff when unparsing succeeds with mismatched bytes.
//! 4. **Positive unparser tests** (`expected_errors.is_empty()`): Parse input infoset XML,
//!    decode PUA-escaped control characters (`U+E000..U+E01F`), verify root namespace
//!    alignment against the schema root, unparse to bits, and delegate bitstream comparison
//!    plus round-trip re-parsing to `verify_unparser_roundtrip`.
//!
//! # Binding, Root, and Bit-Padding Rules
//!
//! - **External variable precedence**: Case-level `tc.config` overrides `suite.default_config`,
//!   which overrides external config file bindings (`CaseConfig::effective_ext_bindings`).
//! - **Root inference**: When `tc.root` is omitted, `load_case_infoset_and_root` infers the
//!   root local name from the infoset XML so multi-root schemas compile the intended entry point.
//! - **Sub-byte bit-padding**: `allow_byte_pad_for_doc` suppresses trailing zero-bit padding
//!   only when no sub-byte `bits` or sub-8-bit `text` part is present, or when an unparser
//!   test ends with an explicit zero-only `<tdml:documentPart type="bits">` pad block.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048) (Schema Definition, Processing, and Validation Errors)
//! - [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104) (Parser and Unparser Architecture)
//! - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation Semantics)
//! - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (External Variables and Runtime State)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Conformance and Test Data Markup)
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::ValidationMode;
use dfdl_parser::ParserEngine;
use dfdl_schema::SchemaCompiler;
use dfdl_sir::SemanticSchema;
use dfdl_unparser::UnparserEngine;

use super::roundtrip::RoundtripContext;
use super::schema_resolver::{
    load_case_config_tunables_and_bindings, load_case_infoset_and_root,
    resolve_case_schema_and_dirs, resolve_schema_import, CaseConfig,
};
use super::upstream_defects::{
    find_upstream_positive_override, is_runner_self_test_failure, is_upstream_defect,
    matches_error_strings, matches_upstream_defect, UpstreamDefectKind,
};
use super::{
    SchemaCacheKey, TdmlReport, TdmlRunner, TdmlTestCase, TdmlTestCaseKind, TdmlTestSuite,
};

/// Tri-state execution outcome for a single `TdmlTestCase`.
///
/// Separates clean passes (`Passed`), known upstream TDML fixture/spec defects (`Xfailed`),
/// and genuine assertion or engine failures (`Failed`) before folding into `TdmlReport`.
///
/// # Invariants
///
/// - Every executed `TdmlTestCase` resolves to exactly one `CaseOutcome` and contributes
///   exactly 1 to `report.passed`, `report.xfailed`, or `report.failed`.
/// - Failure strings always take precedence over `used_xfailed` flags via `from_pair`.
enum CaseOutcome {
    /// All expected infosets, bitstreams, errors, validation errors, and warnings matched.
    Passed,
    /// The case hit a cataloged upstream Daffodil TDML defect or runner self-test marker.
    Xfailed,
    /// The case violated an expectation or encountered an unexpected error; carries a diagnostic summary.
    Failed(String),
}

impl CaseOutcome {
    /// Converts a `(failure_message, used_xfailed)` pair returned by diagnostic or round-trip
    /// verification helpers into a `CaseOutcome`.
    ///
    /// Failure precedence ensures that any concrete `Some(msg)` mismatch overrides `used_xfailed`.
    ///
    /// # Arguments
    ///
    /// - `(fail, xfailed)`: Tuple where `fail` is `Some(reason)` on assertion failure and
    ///   `xfailed` indicates an upstream defect override was exercised.
    ///
    /// # Returns
    ///
    /// `CaseOutcome::Failed` when `fail` is `Some`, `CaseOutcome::Xfailed` when `xfailed` is
    /// `true` and `fail` is `None`, or `CaseOutcome::Passed` otherwise.
    fn from_pair((fail, xfailed): (Option<String>, bool)) -> Self {
        // Any explicit failure message takes precedence over an upstream-xfail flag.
        if let Some(msg) = fail {
            Self::Failed(msg)
        } else if xfailed {
            Self::Xfailed
        } else {
            Self::Passed
        }
    }

    /// Tallies this `CaseOutcome` into the aggregate `TdmlReport`.
    ///
    /// Uses saturating arithmetic on `passed` and delegates `Xfailed` / `Failed` increments
    /// to `TdmlReport` helper methods so counter invariants stay consistent.
    ///
    /// # Arguments
    ///
    /// - `report`: Mutable suite report accumulating pass, xfail, and failure counts.
    fn record(self, report: &mut TdmlReport) {
        // Dispatch to the exact counter/message accumulator for this outcome variant.
        match self {
            Self::Passed => report.passed = report.passed.saturating_add(1),
            Self::Xfailed => report.add_xfailed(),
            Self::Failed(msg) => report.add_failure(msg),
        }
    }
}

/// Per-suite memoization table mapping `SchemaCacheKey` to compiled `SemanticSchema` results.
///
/// Both successful compilations and `(DFDLError, compile_warnings)` failures are cached because
/// negative TDML suites frequently reuse the same invalid schema across multiple error-matching
/// test cases, and compile-time warnings remain subject to `<tdml:warnings>` assertions.
type SchemaCompileCache =
    std::collections::BTreeMap<SchemaCacheKey, Result<SemanticSchema, (DFDLError, Vec<String>)>>;

/// Diagnostic inputs passed to `TdmlRunner::finalize_diagnostic_outcome`.
struct DiagnosticOutcomeInputs<'a> {
    schema_warnings: &'a [String],
    runtime_warnings: &'a [String],
    suppressed_warnings: &'a [String],
    val_errs: &'a [DFDLError],
    val_mode: ValidationMode,
    allow_unexpected_val_errs: bool,
    initial: (Option<String>, bool),
}

/// Shared caches and base directory passed to `TdmlRunner::compile_case_schema`.
struct CompileSchemaState<'a> {
    base_dir: Option<&'a std::path::Path>,
    resolved_dirs: &'a mut Vec<std::path::PathBuf>,
    file_cache: &'a mut std::collections::BTreeMap<std::path::PathBuf, String>,
    schema_cache: &'a mut SchemaCompileCache,
}

/// Suite-level execution environment passed to `TdmlRunner::run_single_test_case`.
struct RunCaseEnv<'a> {
    default_schema_xml: &'a str,
    base_dir: Option<&'a std::path::Path>,
    missing_property_policy: dfdl_schema::MissingPropertyPolicy,
    file_cache: &'a mut std::collections::BTreeMap<std::path::PathBuf, String>,
    schema_cache: &'a mut SchemaCompileCache,
    report: &'a mut TdmlReport,
}

impl TdmlRunner {
    /// Records an error encountered while loading external test fixtures (missing schema model
    /// or missing/unreadable infoset XML file) before schema compilation begins.
    ///
    /// Positive test cases check the `MissingFixture` upstream-defect catalog before failing,
    /// whereas negative test cases (such as `disallowDocTypes.tdml`) validate the loader error
    /// message against `tc.expected_errors` and still check `<tdml:warnings>`.
    ///
    /// # Arguments
    ///
    /// - `report`: Suite report receiving the recorded outcome.
    /// - `tc`: Test case whose schema or infoset fixture failed to load.
    /// - `msg`: Human-readable error diagnostic produced by the fixture loader.
    ///
    /// # Notes
    ///
    /// Fixture-load rejections pass `ValidationMode::Off` and `allow_unexpected_val_errs = true`
    /// to `finalize_diagnostic_outcome` because neither parsing nor validation ran.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    fn record_fixture_load_error(
        report: &mut TdmlReport,
        tc: &TdmlTestCase,
        suite_path: Option<&str>,
        msg: &str,
    ) {
        // Positive cases never expect a load error unless cataloged as an upstream missing fixture.
        if tc.expected_errors.is_empty() {
            if matches_upstream_defect(
                &tc.name,
                suite_path,
                UpstreamDefectKind::MissingFixture,
                &DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue, msg),
            ) {
                report.add_xfailed();
            } else {
                report.add_failure(format!("Test '{}' {}", tc.name, msg));
            }
        } else if matches_error_strings(msg, &tc.expected_errors, tc.errors_match, tc.ignore_case) {
            // Negative cases that intentionally test fixture-load rejection still verify warnings.
            // Pass ValidationMode::Off because no schema or runtime execution occurred.
            Self::finalize_diagnostic_outcome(
                tc,
                suite_path,
                DiagnosticOutcomeInputs {
                    schema_warnings: &[],
                    runtime_warnings: &[],
                    suppressed_warnings: &[],
                    val_errs: &[],
                    val_mode: ValidationMode::Off,
                    allow_unexpected_val_errs: true,
                    initial: (None, false),
                },
            )
            .record(report);
        } else {
            // Loader error occurred on a negative case, but its text did not match expected patterns.
            report.add_failure(format!(
                "Test '{}' expected error matching {:?} ({:?}), but got: {}",
                tc.name, tc.expected_errors, tc.errors_match, msg
            ));
        }
    }

    /// Combines an initial error-check result with secondary validation-error and warning checks
    /// to produce the final `CaseOutcome`.
    ///
    /// Verification short-circuits on the first concrete failure message (`err_fail.is_some()`)
    /// so primary error mismatches are not masked by downstream diagnostic mismatches, while
    /// preserving `used_xfailed` across checks.
    ///
    /// # Arguments
    ///
    /// - `tc`: Test case carrying `<tdml:validationErrors>` and `<tdml:warnings>` expectations.
    /// - `schema_warnings`: Warnings emitted during schema compilation.
    /// - `runtime_warnings`: Warnings emitted during parsing or unparsing.
    /// - `suppressed_warnings`: Warning suppression patterns from `suppressSchemaDefinitionWarnings`.
    /// - `val_errs`: Validation diagnostics accumulated by the engine.
    /// - `val_mode`: Active `ValidationMode` (`Off`, `Limited`, or `Full`).
    /// - `allow_unexpected_val_errs`: When `true`, unasserted validation errors are tolerated
    ///   (used on negative error paths where an error was already expected).
    /// - `initial`: `(failure_message, used_xfailed)` tuple from the primary error assertion.
    ///
    /// # Returns
    ///
    /// Resolved `CaseOutcome` after checking validation errors and warnings.
    ///
    /// # Precedence Rules
    ///
    /// 1. Primary error mismatch (`initial.0.is_some()`): skips secondary validation and warning
    ///    checks so the root-cause error mismatch is reported directly.
    /// 2. Validation diagnostics (`check_test_validation_errors`): checked next; sets
    ///    `used_xfailed = true` if a validation xfail rule applied.
    /// 3. Compile and runtime warnings (`check_test_warnings`): evaluated only if both prior
    ///    stages succeeded; preserves any `used_xfailed` flag from earlier stages.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    fn finalize_diagnostic_outcome(
        tc: &TdmlTestCase,
        suite_path: Option<&str>,
        inputs: DiagnosticOutcomeInputs<'_>,
    ) -> CaseOutcome {
        let DiagnosticOutcomeInputs {
            schema_warnings,
            runtime_warnings,
            suppressed_warnings,
            val_errs,
            val_mode,
            allow_unexpected_val_errs,
            initial,
        } = inputs;
        let (mut err_fail, mut used_xfailed) = initial;
        // Only evaluate <tdml:validationErrors> if the primary error expectation passed.
        if err_fail.is_none() {
            let (val_fail, val_xf) = Self::check_test_validation_errors(
                tc,
                suite_path,
                val_errs,
                val_mode,
                allow_unexpected_val_errs,
            );
            err_fail = val_fail;
            if val_xf {
                used_xfailed = true;
            }
        }
        // Only evaluate <tdml:warnings> if neither primary errors nor validation checks failed.
        if err_fail.is_none() {
            let (warn_fail, warn_xf) = Self::check_test_warnings(
                tc,
                suite_path,
                schema_warnings,
                runtime_warnings,
                suppressed_warnings,
            );
            err_fail = warn_fail;
            if warn_xf {
                used_xfailed = true;
            }
        }
        CaseOutcome::from_pair((err_fail, used_xfailed))
    }

    /// Evaluates collected compile-time and runtime warnings against the test case's
    /// `<tdml:warnings>` expectations and `ignoreUnexpectedWarnings` setting.
    ///
    /// Warnings matching any entry in `suppressed_warnings` (including `"all"`, case-insensitive
    /// substring matches) are filtered out before checking expectations. If `tc.expected_warnings`
    /// is empty and `tc.ignore_unexpected_warnings` is `false`, any remaining warning fails the test.
    ///
    /// # Arguments
    ///
    /// - `tc`: Test case defining `expected_warnings`, `warnings_match`, `ignore_case`, and
    ///   `ignore_unexpected_warnings`.
    /// - `schema_warnings`: Warnings emitted by `SchemaCompiler`.
    /// - `runtime_warnings`: Warnings emitted by `ParserEngine` or `UnparserEngine`.
    /// - `suppressed_warnings`: Suppression tokens from `defineConfig` tunables.
    ///
    /// # Returns
    ///
    /// `(None, false)` when warnings satisfy expectations, `(None, true)` when an upstream typo
    /// defect override applies, or `(Some(failure_msg), false)` on mismatch or unexpected warning.
    ///
    /// # Edge Cases
    ///
    /// - Blank or whitespace-only entries in `suppressed_warnings` are skipped so malformed
    ///   tunable lists cannot accidentally suppress all diagnostics.
    /// - When `suppressed_warnings` includes `"all"` (case-insensitive), every compile-time
    ///   and runtime warning is filtered out prior to expectation matching.
    /// - If `tc.expected_warnings` is non-empty and matching fails, `UpstreamDefectKind::UpstreamTypo`
    ///   only converts the mismatch to `Xfailed` when a `"Schema Definition Warning"` is present.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub(super) fn check_test_warnings(
        tc: &TdmlTestCase,
        suite_path: Option<&str>,
        schema_warnings: &[String],
        runtime_warnings: &[String],
        suppressed_warnings: &[String],
    ) -> (Option<String>, bool) {
        // Merge compile-time and execution-time warnings into a unified diagnostic list.
        // Order preserves schema compilation warnings ahead of runtime parser/unparser warnings.
        let mut all_warnings: Vec<String> =
            Vec::with_capacity(schema_warnings.len().saturating_add(runtime_warnings.len()));
        all_warnings.extend(schema_warnings.iter().cloned());
        all_warnings.extend(runtime_warnings.iter().cloned());
        // Apply suppressSchemaDefinitionWarnings tunable filtering before assertion checks.
        if !suppressed_warnings.is_empty() {
            all_warnings.retain(|w| {
                let wl = w.to_ascii_lowercase();
                !suppressed_warnings.iter().any(|s| {
                    let st = s.trim();
                    // Ignore blank suppression entries; match "all" or case-insensitive substring.
                    !st.is_empty()
                        && (st.eq_ignore_ascii_case("all")
                            || w.contains(st)
                            || wl.contains(&st.to_ascii_lowercase()))
                })
            });
        }
        if !tc.expected_warnings.is_empty() {
            // Assert expected warning fragments using tc.warnings_match (All vs Any) and ignore_case.
            if !Self::matches_expected_warnings_with_options(
                &all_warnings,
                &tc.expected_warnings,
                tc.warnings_match,
                tc.ignore_case,
            ) {
                // Allow Daffodil-only unimplemented-feature warning expectations to xfail
                // when AI-DFDL implements the feature normatively with zero warnings (`AUD-F07`).
                if all_warnings.is_empty()
                    && is_upstream_defect(
                        &tc.name,
                        suite_path,
                        UpstreamDefectKind::DaffodilLimitationWarning,
                    )
                {
                    return (None, true);
                }
                // Allow known upstream Daffodil warning-text typos to xfail cleanly.
                if is_upstream_defect(&tc.name, suite_path, UpstreamDefectKind::UpstreamTypo)
                    && all_warnings
                        .iter()
                        .any(|w| w.contains("Schema Definition Warning"))
                {
                    return (None, true);
                }
                return (
                    Some(format!(
                        "Test '{}' warning mismatch: got {:?}, expected {:?} ({:?})",
                        tc.name, all_warnings, tc.expected_warnings, tc.warnings_match
                    )),
                    false,
                );
            }
        } else if !tc.ignore_unexpected_warnings && !all_warnings.is_empty() {
            // Strict TDML mode rejects unasserted warnings unless ignoreUnexpectedWarnings="true".
            return (
                Some(format!(
                    "Test '{}' unexpected warning(s) emitted (ignoreUnexpectedWarnings=false): {:?}",
                    tc.name, all_warnings
                )),
                false,
            );
        }
        (None, false)
    }

    /// Evaluates collected validation diagnostics against `<tdml:validationErrors>` and
    /// the active `ValidationMode`.
    ///
    /// When `expected_validation_errors` is populated, every/any expected fragment must match
    /// `val_errs` under `tc.validation_errors_match` and `tc.ignore_case` (unless cataloged as
    /// a `CustomSpiValidator` or runner self-test failure). When `expected_validation_errors` is
    /// empty, unexpected validation errors fail positive tests whenever `val_mode != ValidationMode::Off`
    /// and `allow_unexpected_when_error_expected` is `false`.
    ///
    /// # Arguments
    ///
    /// - `tc`: Test case carrying validation expectations and match options.
    /// - `val_errs`: Slice of `DFDLError` validation diagnostics produced during execution.
    /// - `val_mode`: Effective `ValidationMode` configured for the test case.
    /// - `allow_unexpected_when_error_expected`: Suppresses unexpected-validation-error failures
    ///   when the test case already failed as expected via `expected_errors`.
    ///
    /// # Returns
    ///
    /// `(None, false)` on match, `(None, true)` on xfail override, or `(Some(msg), false)` on failure.
    ///
    /// # Edge Cases
    ///
    /// - `ValidationMode::Off` suppresses the unexpected-validation-error failure path even
    ///   if `val_errs` is non-empty.
    /// - `CustomSpiValidator` upstream defects are unconditionally xfailed because Rust does
    ///   not load external Java Xerces/Schematron validator SPI plugins.
    /// - Runner self-tests (`is_runner_self_test_failure`) verify TDML harness failure
    ///   detection and are recorded as `Xfailed` rather than real engine regressions.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub(super) fn check_test_validation_errors(
        tc: &TdmlTestCase,
        suite_path: Option<&str>,
        val_errs: &[DFDLError],
        val_mode: ValidationMode,
        allow_unexpected_when_error_expected: bool,
    ) -> (Option<String>, bool) {
        // Never silently downgrade unknown `validation="..."` attributes to `Off` (`AUD-010`).
        // Registered JVM custom SPI validators are accounted under `xfailed`; unknown ones fail.
        if let Some(custom_name) = CaseConfig::custom_validator_name(tc) {
            if is_upstream_defect(&tc.name, suite_path, UpstreamDefectKind::CustomSpiValidator) {
                return (None, true);
            }
            return (
                Some(format!(
                    "Test '{}' requests unsupported custom validator SPI '{}'",
                    tc.name, custom_name
                )),
                false,
            );
        }
        if !tc.expected_validation_errors.is_empty() {
            // Custom Java SPI validators (e.g., Xerces/Schematron plugins) are not supported in Rust.
            if is_upstream_defect(&tc.name, suite_path, UpstreamDefectKind::CustomSpiValidator) {
                return (None, true);
            }
            if !Self::matches_expected_diagnostics_with_options(
                val_errs,
                &tc.expected_validation_errors,
                tc.validation_errors_match,
                tc.ignore_case,
            ) {
                // TDML runner negative self-tests intentionally assert synthetic validation mismatches.
                if is_runner_self_test_failure(&tc.name, suite_path, &tc.expected_validation_errors)
                {
                    return (None, true);
                }
                return (
                    Some(format!(
                        "Test '{}' validation error mismatch: got {:?}, expected {:?} ({:?})",
                        tc.name,
                        val_errs,
                        tc.expected_validation_errors,
                        tc.validation_errors_match
                    )),
                    false,
                );
            }
        } else if !allow_unexpected_when_error_expected
            && val_mode != ValidationMode::Off
            && !val_errs.is_empty()
        {
            // When validation is enabled on a positive test, any unasserted validation error fails.
            return (
                Some(format!(
                    "Test '{}' produced unexpected validation errors: {:?}",
                    tc.name, val_errs
                )),
                false,
            );
        }
        (None, false)
    }

    /// Executes a [`TdmlTestSuite`] and returns a comprehensive [`TdmlReport`].
    ///
    /// Convenience wrapper over `Self::run_suite_with_base_dir` with `base_dir = None` for
    /// self-contained suites whose schemas and fixtures are embedded inline.
    ///
    /// # Arguments
    ///
    /// - `suite`: Parsed TDML test suite containing schemas, configs, and test cases.
    /// - `default_schema_xml`: Fallback DFDL schema XML used when a test case omits `model`.
    ///
    /// # Returns
    ///
    /// Aggregated `TdmlReport` with total, passed, xfailed, and failed counts plus failure details.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub fn run_suite(suite: &TdmlTestSuite, default_schema_xml: &str) -> TdmlReport {
        Self::run_suite_with_base_dir(suite, default_schema_xml, None)
    }

    /// Executes a [`TdmlTestSuite`] resolving external schemas/documents relative to `base_dir`.
    ///
    /// Initializes layer and UDF registries once, allocates per-suite file and schema
    /// compilation caches (`BTreeMap`), executes every test case in suite order via
    /// `Self::run_single_test_case`, and optionally prints failure cluster diagnostics when
    /// `TDML_DEBUG` is set in the environment.
    ///
    /// # Arguments
    ///
    /// - `suite`: Parsed TDML test suite to execute.
    /// - `default_schema_xml`: Fallback schema XML when a test case has `model == None`.
    /// - `base_dir`: Optional root directory used to resolve external `.dfdl.xsd` schemas,
    ///   infoset files, config files, and `documentPart` file payloads.
    ///
    /// # Returns
    ///
    /// Aggregated `TdmlReport` summarizing all executed test cases.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    pub fn run_suite_with_base_dir(
        suite: &TdmlTestSuite,
        default_schema_xml: &str,
        base_dir: Option<&std::path::Path>,
    ) -> TdmlReport {
        Self::run_suite_inner(
            suite,
            default_schema_xml,
            base_dir,
            dfdl_schema::MissingPropertyPolicy::Compat,
        )
    }

    /// Executes a [`TdmlTestSuite`] with [`dfdl_schema::MissingPropertyPolicy::StrictDfdl10`]
    /// enabled so any missing applicable representation property raises an SDE (DFDL 1.0 §10).
    ///
    /// # Arguments
    ///
    /// - `suite`: Parsed TDML test suite to execute.
    /// - `default_schema_xml`: Fallback schema XML when a test case has `model == None`.
    pub fn run_suite_strict(suite: &TdmlTestSuite, default_schema_xml: &str) -> TdmlReport {
        Self::run_suite_inner(
            suite,
            default_schema_xml,
            None,
            dfdl_schema::MissingPropertyPolicy::StrictDfdl10,
        )
    }

    /// Executes a [`TdmlTestSuite`] resolving external schemas/documents relative to `base_dir`
    /// with [`dfdl_schema::MissingPropertyPolicy::StrictDfdl10`] enabled (DFDL 1.0 §10).
    ///
    /// # Arguments
    ///
    /// - `suite`: Parsed TDML test suite to execute.
    /// - `default_schema_xml`: Fallback schema XML when a test case has `model == None`.
    /// - `base_dir`: Optional root directory used to resolve external `.dfdl.xsd` schemas.
    pub fn run_suite_with_base_dir_strict(
        suite: &TdmlTestSuite,
        default_schema_xml: &str,
        base_dir: Option<&std::path::Path>,
    ) -> TdmlReport {
        Self::run_suite_inner(
            suite,
            default_schema_xml,
            base_dir,
            dfdl_schema::MissingPropertyPolicy::StrictDfdl10,
        )
    }

    /// Shared suite execution driver parameterized by `missing_property_policy`.
    fn run_suite_inner(
        suite: &TdmlTestSuite,
        default_schema_xml: &str,
        base_dir: Option<&std::path::Path>,
        missing_property_policy: dfdl_schema::MissingPropertyPolicy,
    ) -> TdmlReport {
        // Register built-in DFDL layer extensions and TDML user-defined functions before execution.
        // Both init functions are idempotent across repeated suite invocations in the same process.
        dfdl_layers::init();
        super::udfs::init();
        // Pre-populate suite metadata and total case count; counters increment per CaseOutcome.
        let mut report = TdmlReport {
            suite_name: suite.suite_name.clone(),
            total: suite.test_cases.len(),
            passed: 0,
            xfailed: 0,
            failed: 0,
            failure_messages: Vec::new(),
            failed_cases: Vec::new(),
        };

        // Share imported schema file contents and compiled SemanticSchemas across cases in the suite.
        // Both caches live only for the duration of this suite run to keep runs isolated.
        let mut file_cache: std::collections::BTreeMap<std::path::PathBuf, String> =
            std::collections::BTreeMap::new();
        let mut schema_cache: SchemaCompileCache = std::collections::BTreeMap::new();

        let mut run_env = RunCaseEnv {
            default_schema_xml,
            base_dir,
            missing_property_policy,
            file_cache: &mut file_cache,
            schema_cache: &mut schema_cache,
            report: &mut report,
        };
        // Execute test cases sequentially so schema_cache maximizes reuse across sibling cases.
        for tc in &suite.test_cases {
            let prev_failed = run_env.report.failed;
            Self::run_single_test_case(suite, tc, &mut run_env);
            if run_env.report.failed > prev_failed {
                let msg = run_env
                    .report
                    .failure_messages
                    .last()
                    .cloned()
                    .unwrap_or_default();
                run_env.report.failed_cases.push((tc.name.clone(), msg));
            }
        }

        // Emit clustered failure summary to stderr only when TDML_DEBUG is enabled.
        Self::print_tdml_debug_summary(&report);
        report
    }

    /// Compiles (or retrieves from `schema_cache`) the `SemanticSchema` for a single test case.
    ///
    /// Configures `SchemaCompiler` with every tunable and diagnostic policy in `cfg`, attaches
    /// the optional `schema_source_name` for error reporting, and resolves `<xs:import>` /
    /// `<xs:include>` locations across embedded schemas and `resolved_dirs` via
    /// `resolve_schema_import`.
    ///
    /// # Arguments
    ///
    /// - `suite`: Enclosing suite providing embedded schemas and namespace metadata for imports.
    /// - `schema_xml`: Resolved root schema XML text.
    /// - `inferred_root`: Optional root element local name from `tc.root` or the test infoset.
    /// - `schema_source_name`: Optional source filename or embedded schema label for diagnostics.
    /// - `cfg`: Effective compiler tunables and warning policies for this test case.
    /// - `base_dir`: Optional filesystem base directory for relative import resolution.
    /// - `resolved_dirs`: Search directory stack updated as imports traverse subdirectories.
    /// - `file_cache`: Memoized external file contents shared across the suite.
    /// - `schema_cache`: Memoized compilation outcomes keyed by `SchemaCacheKey`.
    ///
    /// # Returns
    ///
    /// `Ok(SemanticSchema)` on success, or `Err((DFDLError, compile_warnings))` if schema
    /// compilation failed or escalated a warning into an error.
    ///
    /// # Caching Invariants
    ///
    /// Because `SchemaCacheKey` includes `inferred_root`, `schema_source_name`, and every
    /// policy/tunable field from `CaseConfig`, a cached result is valid only for identical
    /// compilation inputs and diagnostic policies.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    fn compile_case_schema(
        suite: &TdmlTestSuite,
        schema_xml: &str,
        inferred_root: Option<&str>,
        schema_source_name: Option<&str>,
        cfg: &CaseConfig,
        state: &mut CompileSchemaState<'_>,
    ) -> Result<SemanticSchema, (DFDLError, Vec<String>)> {
        let CompileSchemaState {
            base_dir,
            resolved_dirs,
            file_cache,
            schema_cache,
        } = state;
        let base_dir = *base_dir;
        // Compute a cache key spanning XML text, root element, source label, and all tunables.
        // Cache hits clone either the compiled SemanticSchema or the cached (DFDLError, warnings).
        let cache_key = cfg.to_cache_key(schema_xml, inferred_root, schema_source_name);
        if let Some(res) = schema_cache.get(&cache_key) {
            return res.clone();
        }
        // Mirror every TDML defineConfig tunable onto the SchemaCompiler builder so cached
        // compilation never conflates differing policy or warning configurations.
        let mut compiler = SchemaCompiler::new()
            // Signed 1-bit integer support (dfdl:length="1" on xs:byte/xs:short/xs:int).
            .with_allow_signed_integer_length_1bit(cfg.allow_signed_len1)
            // Upper bound on xs:element/@maxOccurs to prevent runaway allocations.
            .with_max_occurs_bounds(cfg.max_occurs_bounds)
            // Strict requirement / warning flags for optional DFDL properties.
            .with_require_encoding_error_policy(cfg.require_encoding_error_policy)
            .with_require_text_bidi(cfg.require_text_bidi)
            .with_require_floating(cfg.require_floating)
            .with_warn_encoding_error_policy(cfg.warn_encoding_error_policy)
            .with_warn_text_bidi(cfg.warn_text_bidi)
            .with_warn_floating(cfg.warn_floating)
            // Warning suppression list and warning-to-SDE escalation policy.
            .with_suppressed_warnings(cfg.suppressed_warnings.clone())
            .with_escalate_warnings(cfg.escalate_warnings)
            // Expression coercion, delimiter encoding validation, and path-step resolution.
            .with_allow_expression_result_coercion(cfg.allow_expression_result_coercion)
            .with_truncate_datetime_to_millis(cfg.truncate_datetime_to_millis)
            .with_check_delimiter_encoding(cfg.check_delimiter_encoding)
            .with_unqualified_path_step_policy(cfg.unqualified_path_step_policy)
            // Binary length limits and XSD restriction facet enforcement policy.
            .with_max_hex_binary_length_in_bytes(cfg.max_hex_binary_length_in_bytes)
            .with_invalid_restriction_policy(cfg.invalid_restriction_policy)
            .with_missing_property_policy(cfg.missing_property_policy);
        if let Some(src_name) = schema_source_name {
            compiler = compiler.with_source_name(src_name.to_string());
        }
        // Bind import resolver closure to suite embedded schemas and tracked filesystem directories.
        let mut resolver =
            |loc: &str| resolve_schema_import(loc, suite, base_dir, resolved_dirs, file_cache);
        // Compile with the resolved root name (if any) and capture non-fatal SDWs.
        let (comp_res, comp_warns) = compiler.compile_str_with_resolver_root_and_warnings(
            schema_xml,
            &mut resolver,
            inferred_root,
        );
        // Preserve compile warnings alongside Err so negative tests can still assert <tdml:warnings>.
        let cached_res = comp_res.map_err(|e| (e, comp_warns));
        schema_cache.insert(cache_key, cached_res.clone());
        cached_res
    }

    /// Reconciles a schema compilation failure against expected TDML errors, compile warnings,
    /// and upstream defect overrides.
    ///
    /// When `TDML_DEBUG_NO_TOP` is set and the error indicates a missing top-level element, logs
    /// the test metadata and the first 300 characters of the schema snippet to `stderr`.
    /// For negative cases (`!tc.expected_errors.is_empty()`), checks error matching and falls
    /// back to `ExpectedSchemaError`, `MissingRootElement`, `JavaSpiLayer`, and `UpstreamTypo`
    /// defect rules before delegating warning verification to `finalize_diagnostic_outcome`.
    ///
    /// # Arguments
    ///
    /// - `tc`: Test case carrying `expected_errors`, `errors_match`, and `ignore_case`.
    /// - `loaded_schema_xml`: Resolved schema text (if any) used for debug diagnostics.
    /// - `suppressed_warnings`: Suppressed warning patterns from `CaseConfig`.
    /// - `e`: Schema compilation `DFDLError` returned by `compile_case_schema`.
    /// - `compile_warnings`: Warnings emitted prior to or alongside the compilation error.
    ///
    /// # Returns
    ///
    /// `CaseOutcome::Passed`, `CaseOutcome::Xfailed`, or `CaseOutcome::Failed`.
    ///
    /// # Upstream Defect Reconciliation
    ///
    /// Negative compilation tests can match `expected_errors` directly or fall back to one of
    /// four cataloged upstream Daffodil defect categories:
    /// - `ExpectedSchemaError`: known schema-validation divergence in upstream fixtures.
    /// - `MissingRootElement`: schemas whose root element cannot be resolved uniquely.
    /// - `JavaSpiLayer`: schemas referencing Java-only Daffodil layer SPI classes.
    /// - `UpstreamTypo`: upstream tests expecting misspelled error text.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    fn handle_schema_compile_error(
        tc: &TdmlTestCase,
        suite_path: Option<&str>,
        loaded_schema_xml: Option<&str>,
        suppressed_warnings: &[String],
        e: DFDLError,
        compile_warnings: Vec<String>,
    ) -> CaseOutcome {
        // Optional diagnostic dump to pinpoint schemas missing a matching root element.
        // Activated via TDML_DEBUG_NO_TOP=1 when triaging root-element resolution failures.
        if std::env::var("TDML_DEBUG_NO_TOP").is_ok()
            && format!("{:?}", e).contains("No top-level element")
        {
            let snippet = loaded_schema_xml.unwrap_or("NONE");
            let head: String = snippet.chars().take(300).collect();
            eprintln!(
                "[NO_TOP_INFO] tc.name={}, tc.model={:?}, tc.root={:?}, snippet={:?}",
                tc.name, tc.model, tc.root, head
            );
        }
        if !tc.expected_errors.is_empty() {
            // Verify that the SDE matches expected patterns, or matches a known upstream quirk.
            let initial = if Self::matches_expected_error_with_options(
                &e,
                &tc.expected_errors,
                tc.errors_match,
                tc.ignore_case,
            ) {
                // Direct expected error match; proceed to warning verification without xfail.
                (None, false)
            } else if matches_upstream_defect(
                &tc.name,
                suite_path,
                UpstreamDefectKind::ExpectedSchemaError,
                &e,
            ) || matches_upstream_defect(
                &tc.name,
                suite_path,
                UpstreamDefectKind::MissingRootElement,
                &e,
            ) || matches_upstream_defect(
                &tc.name,
                suite_path,
                UpstreamDefectKind::JavaSpiLayer,
                &e,
            ) || matches_upstream_defect(
                &tc.name,
                suite_path,
                UpstreamDefectKind::UpstreamTypo,
                &e,
            ) {
                // Upstream defect override matched; mark xfail pending warning verification.
                (None, true)
            } else {
                // Neither expected patterns nor known upstream defects matched the SDE.
                (
                    Some(format!(
                        "Test '{}' schema compilation error mismatch: got '{:?}', expected {:?} ({:?})",
                        tc.name, e, tc.expected_errors, tc.errors_match
                    )),
                    false,
                )
            };
            // Even when compilation fails as expected, any asserted <tdml:warnings> must still hold.
            // ValidationMode::Off and allow_unexpected_val_errs=true apply since execution never ran.
            Self::finalize_diagnostic_outcome(
                tc,
                suite_path,
                DiagnosticOutcomeInputs {
                    schema_warnings: &compile_warnings,
                    runtime_warnings: &[],
                    suppressed_warnings,
                    val_errs: &[],
                    val_mode: ValidationMode::Off,
                    allow_unexpected_val_errs: true,
                    initial,
                },
            )
        } else if matches_upstream_defect(
            &tc.name,
            suite_path,
            UpstreamDefectKind::ExpectedSchemaError,
            &e,
        ) {
            // Positive test whose upstream fixture erroneously expects success despite an invalid schema.
            CaseOutcome::Xfailed
        } else {
            // Unexpected schema compilation error on a positive test case.
            CaseOutcome::Failed(format!(
                "Test '{}' failed schema compilation: {:?}",
                tc.name, e
            ))
        }
    }

    /// Executes a single `TdmlTestCase` end-to-end and records its `CaseOutcome` into `report`.
    ///
    /// Resolves schema XML, infoset text and inferred root, `CaseConfig` tunables/bindings,
    /// compiles the schema, assembles document bits/bytes, computes `allow_byte_pad_for_doc`,
    /// and dispatches to either `run_parser_case` or `run_unparser_case`.
    ///
    /// # Arguments
    ///
    /// - `suite`: Enclosing `TdmlTestSuite` providing embedded schemas, configs, and namespaces.
    /// - `tc`: Test case to execute.
    /// - `default_schema_xml`: Fallback schema XML when `tc.model` is `None`.
    /// - `base_dir`: Optional filesystem root for external schemas, infosets, and data files.
    /// - `file_cache`: Shared external file cache across the suite.
    /// - `schema_cache`: Shared compiled schema cache across the suite.
    /// - `report`: Mutable suite report updated with the test case outcome.
    ///
    /// # Pipeline Stages
    ///
    /// 1. Resolve schema XML from `<tdml:defineSchema>`, external `.dfdl.xsd`, or `default_schema_xml`.
    /// 2. Load inline/file infoset XML and infer a root element name if `tc.root` is omitted.
    /// 3. Merge suite/case `<tdml:defineConfig>` tunables and external variable bindings.
    /// 4. Compile or look up `SemanticSchema` in `schema_cache`.
    /// 5. Assemble `<tdml:documentPart>` payloads and compute `allow_byte_pad_for_doc`.
    /// 6. Run parser or unparser execution and record the `CaseOutcome`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104)
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    /// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    fn run_single_test_case(suite: &TdmlTestSuite, tc: &TdmlTestCase, env: &mut RunCaseEnv<'_>) {
        let RunCaseEnv {
            default_schema_xml,
            base_dir,
            missing_property_policy,
            file_cache,
            schema_cache,
            report,
        } = env;
        let default_schema_xml = *default_schema_xml;
        let base_dir = *base_dir;
        let missing_property_policy = *missing_property_policy;
        // Resolve embedded or external schema XML; only fall back to default_schema_xml if model is omitted.
        // Note: if tc.model is Some(...) and resolution fails, do NOT fall back to default_schema_xml.
        let mut res = resolve_case_schema_and_dirs(suite, tc, base_dir, file_cache);
        let Some(schema_xml) = res.loaded_schema_xml.as_deref().or_else(|| {
            if tc.model.is_none() {
                Some(default_schema_xml)
            } else {
                None
            }
        }) else {
            // Missing explicit model file: synthesize a Daffodil-compatible SDE message for error matching.
            let model_name = tc.model.as_deref().unwrap_or("<none>");
            let msg = format!(
                "Schema Definition Error: Schema file '{}' was not found",
                model_name
            );
            Self::record_fixture_load_error(report, tc, suite.suite_path.as_deref(), &msg);
            return;
        };

        // Load inline or file-backed infoset XML and infer root element name when tc.root is absent.
        let (tc_infoset_text, inferred_root) = match load_case_infoset_and_root(tc, base_dir) {
            Ok(pair) => pair,
            Err(msg) => {
                // Record missing or unreadable infoset XML (or DOCTYPE security rejection).
                Self::record_fixture_load_error(report, tc, suite.suite_path.as_deref(), &msg);
                return;
            }
        };

        // Merge suite defaultConfig, case-level defineConfig, tunables, and external variable bindings.
        let mut cfg = match load_case_config_tunables_and_bindings(suite, tc, base_dir) {
            Ok(c) => c,
            Err(msg) => {
                Self::record_fixture_load_error(report, tc, suite.suite_path.as_deref(), &msg);
                return;
            }
        };
        cfg.missing_property_policy = missing_property_policy;
        let schema = match Self::compile_case_schema(
            suite,
            schema_xml,
            inferred_root.as_deref(),
            res.schema_source_name.as_deref(),
            &cfg,
            &mut CompileSchemaState {
                base_dir,
                resolved_dirs: &mut res.resolved_dirs,
                file_cache,
                schema_cache,
            },
        ) {
            Ok(s) => s,
            Err((e, compile_warnings)) => {
                // Reconcile schema compilation failure against expected errors, warnings, and upstream quirks.
                Self::handle_schema_compile_error(
                    tc,
                    suite.suite_path.as_deref(),
                    res.loaded_schema_xml.as_deref(),
                    &cfg.suppressed_warnings,
                    e,
                    compile_warnings,
                )
                .record(report);
                return;
            }
        };

        // Assemble heterogeneous documentPart entries into a contiguous byte buffer and exact bit count.
        let doc_res =
            Self::assemble_document_bytes_and_bits_with_base_dir(&tc.document_parts, base_dir);
        // Sub-byte document parts (raw bits or sub-8-bit encodings like 7-bit packed ASCII) require
        // exact bit-level comparisons rather than assuming zero-padded whole-byte alignment.
        let doc_has_sub_byte_part = tc.document_parts.iter().any(|p| {
            p.part_type == "bits"
                || (p.part_type == "text"
                    && p.encoding
                        .as_deref()
                        .and_then(dfdl_core::encoding::EncodingKind::try_parse_name)
                        .and_then(dfdl_core::encoding::encoding_char_bits)
                        .is_some())
        });
        // Exception: unparser tests whose trailing <tdml:documentPart type="bits"> contains only '0'
        // fill bits (plus optional whitespace or '|' separators) represent explicit byte-padding bits.
        // In those cases, trailing zero padding in the unparser output matches the fixture intent.
        let allow_byte_pad_for_doc = !doc_has_sub_byte_part
            || (tc.kind == TdmlTestCaseKind::Unparser
                && tc.document_parts.last().is_some_and(|p| {
                    p.part_type == "bits"
                        && !p.content.trim().is_empty()
                        && p.content
                            .chars()
                            .all(|c| c == '0' || c.is_whitespace() || c == '|')
                }));

        // Dispatch to the parser or unparser execution driver and record the outcome.
        let outcome = match tc.kind {
            TdmlTestCaseKind::Parser => Self::run_parser_case(
                suite,
                tc,
                &schema,
                &cfg,
                doc_res,
                allow_byte_pad_for_doc,
                tc_infoset_text.as_deref(),
            ),
            TdmlTestCaseKind::Unparser => Self::run_unparser_case(
                suite,
                tc,
                &schema,
                &cfg,
                doc_res,
                allow_byte_pad_for_doc,
                tc_infoset_text.as_deref(),
            ),
        };
        outcome.record(report);
    }

    /// Reconciles an error produced while assembling `<tdml:documentPart>` inputs (e.g., missing
    /// file part or malformed bit/hex literal) against test expectations.
    ///
    /// # Arguments
    ///
    /// - `tc`: Test case whose document assembly failed.
    /// - `schema`: Compiled `SemanticSchema` (used for compile-time warnings on negative matches).
    /// - `suppressed_warnings`: Suppressed warning patterns from `CaseConfig`.
    /// - `e`: Document assembly `DFDLError`.
    /// - `allow_missing_fixture_xfail`: Whether `UpstreamDefectKind::MissingFixture` can turn
    ///   an unexpected load error into `CaseOutcome::Xfailed` (enabled for parser tests).
    ///
    /// # Returns
    ///
    /// `CaseOutcome::Passed`, `CaseOutcome::Xfailed`, or `CaseOutcome::Failed`.
    ///
    /// # Notes
    ///
    /// `allow_missing_fixture_xfail` is enabled for parser tests (whose large external binary/CSV
    /// fixtures are occasionally omitted from the upstream repository) and disabled for unparser
    /// tests.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    fn handle_document_load_error(
        tc: &TdmlTestCase,
        suite_path: Option<&str>,
        schema: &SemanticSchema,
        suppressed_warnings: &[String],
        e: DFDLError,
        allow_missing_fixture_xfail: bool,
    ) -> CaseOutcome {
        // Parser tests with omitted external data fixtures in the upstream repo xfail cleanly.
        if allow_missing_fixture_xfail
            && matches_upstream_defect(&tc.name, suite_path, UpstreamDefectKind::MissingFixture, &e)
        {
            return CaseOutcome::Xfailed;
        }
        if tc.expected_errors.is_empty() {
            return CaseOutcome::Failed(format!(
                "Test '{}' unexpectedly failed to load document: {:?}",
                tc.name, e
            ));
        }
        // Negative cases may intentionally supply malformed document parts to assert TDML/parse errors.
        let err_msg = e.to_string();
        if matches_error_strings(
            &err_msg,
            &tc.expected_errors,
            tc.errors_match,
            tc.ignore_case,
        ) {
            Self::finalize_diagnostic_outcome(
                tc,
                suite_path,
                DiagnosticOutcomeInputs {
                    schema_warnings: schema.warnings(),
                    runtime_warnings: &[],
                    suppressed_warnings,
                    val_errs: &[],
                    val_mode: ValidationMode::Off,
                    allow_unexpected_val_errs: true,
                    initial: (None, false),
                },
            )
        } else {
            CaseOutcome::Failed(format!(
                "Test '{}' expected error matching {:?} ({:?}), but got: {}",
                tc.name, tc.expected_errors, tc.errors_match, err_msg
            ))
        }
    }

    /// Executes a `<tdml:parserTestCase>` against `schema` and verifies either positive infoset
    /// and round-trip assertions or negative error/validation/warning expectations.
    ///
    /// Configures `BitReader` with `MostSignificantBitFirst` / `BigEndian` defaults and an exact
    /// `total_bits` limit, binds external DFDL variables from `cfg`, enforces that mixed
    /// `bitOrder` across `<tdml:documentPart>` entries requires an explicit `bitOrder` on
    /// `<tdml:document>`, and runs `ParserEngine::parse_document_with_diagnostics`.
    ///
    /// On positive runs (`tc.expected_errors.is_empty()`), hidden groups are stripped via
    /// `InfosetDocument::strip_hidden`, validation errors and warnings are verified, and
    /// `verify_parser_roundtrip` checks the infoset (plus 1/2/3-pass unparse round-trips).
    /// On negative runs, unexpected success checks `find_upstream_positive_override` before
    /// failing, while parse errors check `matches_expected_error_with_options`, upstream defect
    /// rules, validation errors, and warnings.
    ///
    /// # Arguments
    ///
    /// - `suite`: Enclosing `TdmlTestSuite` for external variable binding precedence.
    /// - `tc`: Parser test case metadata and assertions.
    /// - `schema`: Compiled `SemanticSchema`.
    /// - `cfg`: Effective tunables, warning suppression, and variable bindings.
    /// - `doc_res`: Assembled `(doc_bytes, total_bits)` payload or document load error.
    /// - `allow_byte_pad_for_doc`: Whether trailing byte-padding bits are permitted in round-trip checks.
    /// - `tc_infoset_text`: Expected XML infoset text (`None` if omitted on negative or validation-only tests).
    ///
    /// # Returns
    ///
    /// Resolved `CaseOutcome` (`Passed`, `Xfailed`, or `Failed`).
    ///
    /// # Execution Phases
    ///
    /// 1. Unpack assembled document `(doc_bytes, total_bits)` or reconcile load errors.
    /// 2. Initialize bit-limited `BitReader` and `ParserEngine` with external variable bindings,
    ///    `ValidationMode`, warning escalation, and expression coercion settings.
    /// 3. Enforce `<tdml:document bitOrder="...">` presence when parts mix bit orders.
    /// 4. Parse and verify validation diagnostics, warnings, infoset equality, and round-trips
    ///    (positive cases), or match expected errors and upstream defect rules (negative cases).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104)
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130)
    /// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    /// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    fn run_parser_case(
        suite: &TdmlTestSuite,
        tc: &TdmlTestCase,
        schema: &SemanticSchema,
        cfg: &CaseConfig,
        doc_res: Result<(Vec<u8>, usize), DFDLError>,
        allow_byte_pad_for_doc: bool,
        tc_infoset_text: Option<&str>,
    ) -> CaseOutcome {
        // Short-circuit if document assembly failed (e.g., missing file part or invalid hex/bits).
        let (doc_bytes, total_bits) = match doc_res {
            Ok(res) => res,
            Err(e) => {
                return Self::handle_document_load_error(
                    tc,
                    suite.suite_path.as_deref(),
                    schema,
                    &cfg.suppressed_warnings,
                    e,
                    true,
                );
            }
        };

        // Initialize bit-bounded reader; schema framing properties control runtime bit/byte order.
        // Setting bit_limit to total_bits prevents the parser from reading trailing zero-padding bits
        // at the end of the final byte when total_bits is not a multiple of 8.
        let src = SliceByteSource::new(&doc_bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        reader.set_bit_limit(Some(total_bits));

        // Construct ParserEngine and apply external variables, validation mode, and tunables.
        // External variables are bound one-by-one; the first binding error aborts early and is
        // surfaced as parse_res = Err(e) so negative tests asserting variable errors still match.
        let mut parser = ParserEngine::new(schema, &mut reader);
        let ext_bindings = cfg.effective_ext_bindings(suite, tc);
        let mut ext_var_err: Option<DFDLError> = None;
        for (var_name, var_val) in ext_bindings {
            if let Err(e) = parser.set_external_variable(var_name, var_val) {
                ext_var_err = Some(e);
                break;
            }
        }
        // Configure runtime validation (Off/Limited/Full), warning escalation, and coercion policy.
        // Enable the opt-in millisecond truncation tunable for cataloged upstream ICU4J fixtures
        // and mark those runs transparently under `xfailed`.
        let auto_millis_defect = !cfg.truncate_datetime_to_millis
            && is_upstream_defect(
                &tc.name,
                suite.suite_path.as_deref(),
                UpstreamDefectKind::DaffodilMillisDateTimeFixture,
            );
        let eff_truncate_millis = cfg.truncate_datetime_to_millis || auto_millis_defect;
        let val_mode = CaseConfig::validation_mode(tc);
        parser.set_validation_mode(val_mode);
        parser.set_escalate_warnings(cfg.escalate_warnings);
        parser.set_allow_expression_result_coercion(cfg.allow_expression_result_coercion);
        parser.set_truncate_datetime_to_millis(eff_truncate_millis);

        // Defer external variable errors into parse_res so negative tests can match them cleanly.
        let parse_res = if let Some(e) = ext_var_err {
            Err(e)
        } else if tc.document_bit_order.is_none() {
            // TDML requires <tdml:document bitOrder="..."> whenever parts mix distinct bit orders.
            // Collect distinct explicit bitOrder attributes across all documentPart entries.
            let mut distinct_bos = std::collections::BTreeSet::new();
            for p in &tc.document_parts {
                if let Some(ref bo) = p.bit_order {
                    distinct_bos.insert(bo.as_str());
                }
            }
            if distinct_bos.len() > 1 {
                // Reject ambiguous mixed-bitOrder documents with a SchemaDefinition error per TDML spec.
                Err(DFDLError::sde(dfdl_core::SdeKind::General,
                    "Error: Must specify bitOrder on document element when parts have a mixture of bit orders",
                ))
            } else {
                // Single or absent part bitOrder: parse normally using schema-level framing.
                parser.parse_document_with_diagnostics()
            }
        } else {
            // Explicit <tdml:document bitOrder="..."> disambiguates mixed-bitOrder parts.
            parser.parse_document_with_diagnostics()
        };

        if tc.expected_errors.is_empty() {
            // Positive parser test case branch.
            match parse_res {
                Ok((doc, val_errs)) => {
                    // Strip DFDL hidden groups before validation/infoset comparison/roundtrip.
                    // Hidden sequences exist only to drive physical framing/length expressions.
                    let public_doc = doc.strip_hidden();
                    let suite_path = suite.suite_path.as_deref();
                    let (mut outcome_failure, mut used_xfailed) =
                        Self::check_test_validation_errors(
                            tc, suite_path, &val_errs, val_mode, false,
                        );
                    // Check compile + runtime warnings only if validation checks succeeded.
                    if outcome_failure.is_none() {
                        let (warn_fail, warn_xf) = Self::check_test_warnings(
                            tc,
                            suite_path,
                            schema.warnings(),
                            parser.warnings(),
                            &cfg.suppressed_warnings,
                        );
                        outcome_failure = warn_fail;
                        if warn_xf {
                            used_xfailed = true;
                        }
                    }
                    // Compare infoset and execute configured round-trip passes if diagnostics passed.
                    if outcome_failure.is_none() {
                        if let Some(expected_xml) = tc_infoset_text {
                            // Snapshot immutable context needed for 1/2/3-pass unparse/reparse checks.
                            let ctx = RoundtripContext {
                                tc,
                                suite_path,
                                schema,
                                ext_bindings,
                                suppressed_warnings: &cfg.suppressed_warnings,
                                escalate_warnings: cfg.escalate_warnings,
                                allow_expression_result_coercion: cfg
                                    .allow_expression_result_coercion,
                                truncate_datetime_to_millis: eff_truncate_millis,
                                auto_millis_defect,
                                is_lsbf: Self::doc_is_lsbf(tc, schema),
                                allow_byte_pad_for_doc,
                                doc_bytes: &doc_bytes,
                                doc_bits: total_bits,
                            };
                            let (rt_fail, rt_xf) =
                                Self::verify_parser_roundtrip(&ctx, &public_doc, expected_xml);
                            outcome_failure = rt_fail;
                            used_xfailed |= rt_xf;
                        } else if tc.expected_validation_errors.is_empty() {
                            // Positive parser tests must assert either an infoset or validation errors.
                            outcome_failure = Some(format!(
                                "Test '{}' parser test case has no expected infoset or errors",
                                tc.name
                            ));
                        }
                    }
                    CaseOutcome::from_pair((outcome_failure, used_xfailed))
                }
                Err(e) => {
                    // Validation-only abort tests may expect DFDLErrorKind::Validation without an infoset.
                    // Note: tests providing both an expected infoset and validation errors cannot pass
                    // if parsing aborted before producing a complete infoset.
                    if !tc.expected_validation_errors.is_empty()
                        && e.kind == DFDLErrorKind::Validation
                    {
                        if tc_infoset_text.is_some() {
                            CaseOutcome::Failed(format!(
                                "Test '{}' expected both infoset and validation errors, but parse aborted with: {:?}",
                                tc.name, e
                            ))
                        } else if Self::matches_expected_error_with_options(
                            &e,
                            &tc.expected_validation_errors,
                            tc.validation_errors_match,
                            tc.ignore_case,
                        ) {
                            // Validation abort matched; still verify any schema/parser warnings.
                            CaseOutcome::from_pair(Self::check_test_warnings(
                                tc,
                                suite.suite_path.as_deref(),
                                schema.warnings(),
                                parser.warnings(),
                                &cfg.suppressed_warnings,
                            ))
                        } else {
                            CaseOutcome::Failed(format!(
                                "Test '{}' validation error mismatch: got {:?}, expected {:?} ({:?})",
                                tc.name, e, tc.expected_validation_errors, tc.validation_errors_match
                            ))
                        }
                    } else if matches_upstream_defect(
                        &tc.name,
                        suite.suite_path.as_deref(),
                        UpstreamDefectKind::InvalidExpectedInfoset,
                        &e,
                    ) || matches_upstream_defect(
                        &tc.name,
                        suite.suite_path.as_deref(),
                        UpstreamDefectKind::TruncatedTestInput,
                        &e,
                    ) || matches_upstream_defect(
                        &tc.name,
                        suite.suite_path.as_deref(),
                        UpstreamDefectKind::ExpectedSchemaError,
                        &e,
                    ) {
                        // Known broken upstream test fixture (invalid infoset, truncated input, or bad schema).
                        CaseOutcome::Xfailed
                    } else {
                        CaseOutcome::Failed(format!(
                            "Test '{}' unexpectedly failed parse: {:?}",
                            tc.name, e
                        ))
                    }
                }
            }
        } else {
            // Negative parser test case branch: an error matching tc.expected_errors is required.
            match parse_res {
                Ok((doc, _val_errs)) => {
                    // Strip hidden groups before checking upstream positive-override infoset equivalence.
                    let public_doc = doc.strip_hidden();
                    // Check if an upstream positive-override fixture allows xfailing an erroneous negative test.
                    if find_upstream_positive_override(&tc.name, suite.suite_path.as_deref())
                        .is_some_and(|ovr| {
                            Self::verify_infoset_with_schema(
                                &public_doc,
                                ovr,
                                schema,
                                tc.root_ns.as_deref(),
                            )
                        })
                    {
                        CaseOutcome::Xfailed
                    } else {
                        CaseOutcome::Failed(format!(
                            "Test '{}' expected parse error but succeeded. Expected: {:?}",
                            tc.name, tc.expected_errors
                        ))
                    }
                }
                Err(e) => {
                    // Match parse/runtime error against expected patterns, or known upstream parse/schema defects.
                    let initial = if Self::matches_expected_error_with_options(
                        &e,
                        &tc.expected_errors,
                        tc.errors_match,
                        tc.ignore_case,
                    ) {
                        // Parse error matched expected TDML error fragments directly.
                        (None, false)
                    } else if matches_upstream_defect(
                        &tc.name,
                        suite.suite_path.as_deref(),
                        UpstreamDefectKind::ExpectedParseError,
                        &e,
                    ) || matches_upstream_defect(
                        &tc.name,
                        suite.suite_path.as_deref(),
                        UpstreamDefectKind::ExpectedSchemaError,
                        &e,
                    ) {
                        // Known upstream parse/schema error divergence; record as xfail if diagnostics pass.
                        (None, true)
                    } else {
                        // Emitted parse error failed to match any expected pattern or upstream defect.
                        (
                            Some(format!(
                                "Test '{}' error message mismatch: got '{:?}', expected {:?} ({:?})",
                                tc.name, e, tc.expected_errors, tc.errors_match
                            )),
                            false,
                        )
                    };
                    // Also check validation diagnostics and warnings accumulated before parse aborted.
                    // ValidationMode is passed as configured, with allow_unexpected_val_errs=true.
                    Self::finalize_diagnostic_outcome(
                        tc,
                        suite.suite_path.as_deref(),
                        DiagnosticOutcomeInputs {
                            schema_warnings: schema.warnings(),
                            runtime_warnings: parser.warnings(),
                            suppressed_warnings: &cfg.suppressed_warnings,
                            val_errs: parser.validation_errors(),
                            val_mode,
                            allow_unexpected_val_errs: true,
                            initial,
                        },
                    )
                }
            }
        }
    }

    /// Executes a `<tdml:unparserTestCase>` against `schema` and verifies either expected raw
    /// output bits/bytes and round-trip re-parsing or expected unparse/infoset/TDML errors.
    ///
    /// Parses `tc_infoset_text` into an `InfosetDocument`, remaps TDML XML PUA character
    /// escapes back to raw code points via `remap_infoset_pua_to_raw`, configures `BitWriter`
    /// and `UnparserEngine` with external variables and validation mode, and verifies that the
    /// input infoset's root namespace matches the schema's compiled root element (synthesizing
    /// a `SchemaDefinition` error on mismatch).
    ///
    /// On negative cases where unparsing succeeds unexpectedly, compares `output_bytes` against
    /// `doc_bytes` to synthesize TDML data-diff/length-diff error strings when the test
    /// intentionally asserts a TDML bitstream mismatch diagnostic.
    ///
    /// # Arguments
    ///
    /// - `suite`: Enclosing `TdmlTestSuite` providing config/external variable bindings.
    /// - `tc`: Unparser test case metadata and expectations.
    /// - `schema`: Compiled `SemanticSchema`.
    /// - `cfg`: Effective tunables, warning suppression, and delimiter-encoding defect flags.
    /// - `doc_res`: Assembled expected `(doc_bytes, doc_bits)` output or document load error.
    /// - `allow_byte_pad_for_doc`: Whether trailing byte-padding bits are permitted in bitstream comparison.
    /// - `tc_infoset_text`: Required input XML infoset text for the unparser.
    ///
    /// # Returns
    ///
    /// Resolved `CaseOutcome` (`Passed`, `Xfailed`, or `Failed`).
    ///
    /// # Execution Phases
    ///
    /// 1. Unpack expected output `(doc_bytes, doc_bits)` or reconcile document load errors.
    /// 2. Parse `tc_infoset_text` and remap PUA escapes (`U+E000..U+E01F`) to raw control bytes.
    /// 3. Bind external variables, `ValidationMode`, and check root namespace consistency.
    /// 4. Unparse and verify validation/warnings plus bitstream round-trip (positive cases), or
    ///    match unparse errors or TDML data/length diff diagnostics (negative cases).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104)
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130)
    /// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    fn run_unparser_case(
        suite: &TdmlTestSuite,
        tc: &TdmlTestCase,
        schema: &SemanticSchema,
        cfg: &CaseConfig,
        doc_res: Result<(Vec<u8>, usize), DFDLError>,
        allow_byte_pad_for_doc: bool,
        tc_infoset_text: Option<&str>,
    ) -> CaseOutcome {
        // Short-circuit if expected output document assembly failed.
        let (doc_bytes, doc_bits) = match doc_res {
            Ok(pair) => pair,
            Err(e) => {
                return Self::handle_document_load_error(
                    tc,
                    suite.suite_path.as_deref(),
                    schema,
                    &cfg.suppressed_warnings,
                    e,
                    false,
                );
            }
        };

        // Unparser test cases require an input infoset XML document; missing infosets fail
        // both positive and negative unparser cases with distinct diagnostic messages.
        let Some(infoset_xml) = tc_infoset_text else {
            return if tc.expected_errors.is_empty() {
                CaseOutcome::Failed(format!(
                    "Test '{}' unparser test case has no infoset",
                    tc.name
                ))
            } else {
                CaseOutcome::Failed(format!(
                    "Test '{}' expected error {:?} but unparser test case had no infoset",
                    tc.name, tc.expected_errors
                ))
            };
        };

        // Parse the input infoset XML; negative tests may intentionally supply malformed infosets.
        let mut input_doc = match Self::parse_infoset_xml(infoset_xml) {
            Ok(doc) => doc,
            Err(e) => {
                if tc.expected_errors.is_empty() {
                    // Unexpected XML parse error on a positive unparser test.
                    return CaseOutcome::Failed(format!(
                        "Test '{}' infoset parse failed: {:?}",
                        tc.name, e
                    ));
                } else if Self::matches_expected_error_with_options(
                    &e,
                    &tc.expected_errors,
                    tc.errors_match,
                    tc.ignore_case,
                ) {
                    // Negative infoset-parse test matched; check schema warnings before finalizing.
                    return Self::finalize_diagnostic_outcome(
                        tc,
                        suite.suite_path.as_deref(),
                        DiagnosticOutcomeInputs {
                            schema_warnings: schema.warnings(),
                            runtime_warnings: &[],
                            suppressed_warnings: &cfg.suppressed_warnings,
                            val_errs: &[],
                            val_mode: ValidationMode::Off,
                            allow_unexpected_val_errs: true,
                            initial: (None, false),
                        },
                    );
                } else {
                    // Infoset parsing failed, but the error did not match expected_errors.
                    return CaseOutcome::Failed(format!(
                        "Test '{}' infoset parse error mismatch: got '{:?}', expected {:?} ({:?})",
                        tc.name, e, tc.expected_errors, tc.errors_match
                    ));
                }
            }
        };

        // Restore XML-illegal control characters encoded in TDML infosets via PUA (U+E000..U+E01F) escapes.
        // Without this step, XML 1.0 infoset fixtures containing e.g. NUL/BEL could not round-trip.
        Self::remap_infoset_pua_to_raw(&mut input_doc);
        // BitWriter uses MSBFirst / BigEndian container framing; element properties govern bit encoding.
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut unparser = UnparserEngine::new(schema, &mut writer);
        // Bind external DFDL variables and validation/warning policies before unparsing.
        // Capture any invalid external variable assignment so negative tests can match it.
        let ext_bindings = cfg.effective_ext_bindings(suite, tc);
        let mut ext_var_err: Option<DFDLError> = None;
        for (var_name, var_val) in ext_bindings {
            if let Err(e) = unparser.set_external_variable(var_name, var_val) {
                ext_var_err = Some(e);
                break;
            }
        }
        let val_mode = CaseConfig::validation_mode(tc);
        unparser.set_validation_mode(val_mode);
        unparser.set_escalate_warnings(cfg.escalate_warnings);

        // Enforce root element namespace match between the input infoset and the compiled schema root.
        // Unqualified infoset roots (actual_ns == None) are permitted to bind to the schema root,
        // whereas an explicit mismatching namespace synthesizes an SDE matching Daffodil diagnostics.
        let root_ns_sde = input_doc.root.as_ref().and_then(|root_elem| {
            let root_term = schema.semantic_term(schema.root_element_id())?;
            match (&root_elem.name.namespace, &root_term.name.namespace) {
                (Some(actual_ns), expected_ns) if expected_ns.as_ref() != Some(actual_ns) => {
                    Some(DFDLError::sde(
                        dfdl_core::SdeKind::UnresolvedComponent,
                        &format!(
                            "Schema Definition Error: No global element {{{}}}{}",
                            actual_ns.as_str(),
                            root_elem.name.local_name
                        ),
                    ))
                }
                _ => None,
            }
        });
        // Surface root namespace SDE or external variable error ahead of unparsing.
        // Note: root_ns_sde takes precedence over ext_var_err when both are present.
        let unparse_res = if let Some(e) = root_ns_sde.or(ext_var_err) {
            Err(e)
        } else {
            unparser.unparse_document_with_diagnostics(&input_doc)
        };

        if tc.expected_errors.is_empty() {
            // Positive unparser test case branch.
            match unparse_res {
                Ok((written_bits, val_errs)) => {
                    // Extract emitted warnings and raw output bytes before dropping unparser/writer.
                    let unparser_warnings = unparser.warnings().to_vec();
                    let output_bytes = writer.into_sink().into_vec();
                    let suite_path = suite.suite_path.as_deref();
                    let (mut unp_failure, mut unp_xfailed) = Self::check_test_validation_errors(
                        tc, suite_path, &val_errs, val_mode, false,
                    );
                    // Verify compile + unparse warnings before comparing output bits/roundtrip.
                    if unp_failure.is_none() {
                        let (warn_fail, warn_xf) = Self::check_test_warnings(
                            tc,
                            suite_path,
                            schema.warnings(),
                            &unparser_warnings,
                            &cfg.suppressed_warnings,
                        );
                        unp_failure = warn_fail;
                        if warn_xf {
                            unp_xfailed = true;
                        }
                    }
                    // Abort early if validation or warning checks failed before bitstream comparison.
                    if let Some(fail_msg) = unp_failure {
                        return CaseOutcome::Failed(fail_msg);
                    }
                    // Compare unparsed bitstream against doc_bytes/doc_bits and run configured round-trip passes.
                    // Snapshot RoundtripContext with doc_is_lsbf and cfg.delim_enc_defect flags.
                    let ctx = RoundtripContext {
                        tc,
                        suite_path,
                        schema,
                        ext_bindings,
                        suppressed_warnings: &cfg.suppressed_warnings,
                        escalate_warnings: cfg.escalate_warnings,
                        allow_expression_result_coercion: cfg.allow_expression_result_coercion,
                        truncate_datetime_to_millis: cfg.truncate_datetime_to_millis,
                        auto_millis_defect: false,
                        is_lsbf: Self::doc_is_lsbf(tc, schema),
                        allow_byte_pad_for_doc,
                        doc_bytes: &doc_bytes,
                        doc_bits,
                    };
                    CaseOutcome::from_pair(Self::verify_unparser_roundtrip(
                        &ctx,
                        &output_bytes,
                        written_bits,
                        infoset_xml,
                        unp_xfailed,
                        cfg.delim_enc_defect,
                    ))
                }
                Err(e) => {
                    CaseOutcome::Failed(format!("Test '{}' unparse failed: {:?}", tc.name, e))
                }
            }
        } else if let Err(ref e) = unparse_res {
            // Negative unparser test case where unparse aborted with an error.
            let initial = if Self::matches_expected_error_with_options(
                e,
                &tc.expected_errors,
                tc.errors_match,
                tc.ignore_case,
            ) {
                // Unparse error matched expected patterns directly.
                (None, false)
            } else {
                // Unparse error failed to match expected patterns.
                (
                    Some(format!(
                        "Test '{}' unparse error message mismatch: got '{:?}', expected {:?} ({:?})",
                        tc.name, e, tc.expected_errors, tc.errors_match
                    )),
                    false,
                )
            };
            // Reconcile any schema/unparser warnings and validation errors collected before abort.
            Self::finalize_diagnostic_outcome(
                tc,
                suite.suite_path.as_deref(),
                DiagnosticOutcomeInputs {
                    schema_warnings: schema.warnings(),
                    runtime_warnings: unparser.warnings(),
                    suppressed_warnings: &cfg.suppressed_warnings,
                    val_errs: unparser.validation_errors(),
                    val_mode,
                    allow_unexpected_val_errs: true,
                    initial,
                },
            )
        } else {
            // Negative unparser test case where unparse returned Ok: check if the test expects
            // a TDML runner output-mismatch diagnostic against the declared <tdml:document>.
            let unparser_warnings = unparser.warnings().to_vec();
            // Extract accumulated validation diagnostics without consuming unparse_res prematurely.
            let val_errs = match &unparse_res {
                Ok((_, ve)) => ve.as_slice(),
                Err(_) => &[],
            };
            let output_bytes = writer.into_sink().into_vec();
            if output_bytes != doc_bytes {
                // Format TDML-compatible length/data diff messages for substring matching.
                // Lossy UTF-8 mirrors Daffodil's TDML Error text for byte-level mismatch assertions.
                let diff_msg = if output_bytes.len() != doc_bytes.len() {
                    format!(
                        "TDML Error: output data length {} '{}' doesn't match expected length {} '{}'",
                        output_bytes.len(),
                        String::from_utf8_lossy(&output_bytes),
                        doc_bytes.len(),
                        String::from_utf8_lossy(&doc_bytes)
                    )
                } else {
                    format!(
                        "TDML Error: data differs: Expected '{}', Actual was '{}'",
                        String::from_utf8_lossy(&doc_bytes),
                        String::from_utf8_lossy(&output_bytes)
                    )
                };
                if matches_error_strings(
                    &diff_msg,
                    &tc.expected_errors,
                    tc.errors_match,
                    tc.ignore_case,
                ) {
                    // Output mismatch satisfied the TDML error expectation; verify warnings/validation too.
                    return Self::finalize_diagnostic_outcome(
                        tc,
                        suite.suite_path.as_deref(),
                        DiagnosticOutcomeInputs {
                            schema_warnings: schema.warnings(),
                            runtime_warnings: &unparser_warnings,
                            suppressed_warnings: &cfg.suppressed_warnings,
                            val_errs,
                            val_mode,
                            allow_unexpected_val_errs: true,
                            initial: (None, false),
                        },
                    );
                }
            }
            // Some upstream negative unparser tests expect a Daffodil NYI error for a
            // feature AI-DFDL implements normatively; verify non-empty output and lossless
            // round-trip back to the test's declared <tdml:infoset>.
            if is_upstream_defect(
                &tc.name,
                suite.suite_path.as_deref(),
                UpstreamDefectKind::UpstreamDisabledPositive,
            ) && !output_bytes.is_empty()
            {
                let mut reader = BitReader::new(
                    SliceByteSource::new(&output_bytes),
                    if Self::doc_is_lsbf(tc, schema) {
                        BitOrder::LeastSignificantBitFirst
                    } else {
                        BitOrder::MostSignificantBitFirst
                    },
                    ByteOrder::BigEndian,
                );
                let mut parser = ParserEngine::new(schema, &mut reader);
                parser.set_validation_mode(val_mode);
                let mut ext_ok = true;
                for (var_name, var_val) in ext_bindings {
                    if parser.set_external_variable(var_name, var_val).is_err() {
                        ext_ok = false;
                        break;
                    }
                }
                if ext_ok {
                    if let Ok(reparsed) = parser.parse_document() {
                        let public_doc = reparsed.strip_hidden();
                        if Self::verify_infoset_with_schema(
                            &public_doc,
                            infoset_xml,
                            schema,
                            tc.root_ns.as_deref(),
                        ) {
                            return CaseOutcome::Xfailed;
                        }
                    }
                }
                return CaseOutcome::Failed(format!(
                    "Test '{}' upstream-disabled positive unparse did not round-trip to expected infoset",
                    tc.name
                ));
            }
            // Either output_bytes matched doc_bytes or the mismatch string did not match expected_errors.
            CaseOutcome::Failed(format!(
                "Test '{}' expected unparse error but succeeded. Expected: {:?}",
                tc.name, tc.expected_errors
            ))
        }
    }

    /// Prints an aggregated failure-category summary to `stderr` when `TDML_DEBUG` is set.
    ///
    /// Groups `report.failure_messages` into high-level diagnostic buckets (unexpected passes,
    /// unexpected parse failures, schema compilation errors, infoset/bitstream mismatches, and
    /// error message mismatches) and prints up to 30 sample failures for `"Expected..."` buckets.
    ///
    /// # Clustering Rules
    ///
    /// - `"Expected Parse Error But Succeeded"` / `"Expected Unparse Error But Succeeded"`:
    ///   Negative test cases where the engine returned `Ok` without matching diagnostics.
    /// - `"Unexpectedly Failed Parse"` / `"Failed Schema Compilation"`:
    ///   Positive test cases rejected at parse or schema compilation time.
    /// - `"Infoset Mismatch"` / `"Unparse Bitstream Mismatch"` / `"Error Message Mismatch"`:
    ///   Structural infoset, raw output bit/byte, or error-substring assertion mismatches.
    /// - `"Other Failure"`: Catch-all bucket for fixture-load, validation, or warning failures.
    ///
    /// # Arguments
    ///
    /// - `report`: Completed `TdmlReport` whose `failure_messages` are clustered.
    fn print_tdml_debug_summary(report: &TdmlReport) {
        // No-op unless TDML_DEBUG is present in the process environment.
        if std::env::var("TDML_DEBUG").is_err() {
            return;
        }
        // Use BTreeMap so cluster names print in deterministic lexicographical order.
        use std::collections::BTreeMap;
        let mut clusters: BTreeMap<String, Vec<String>> = BTreeMap::new();

        // Classify each failure string into a deterministic diagnostic bucket.
        for f in &report.failure_messages {
            let category = if f.contains("expected parse error but succeeded") {
                "Expected Parse Error But Succeeded"
            } else if f.contains("expected unparse error but succeeded") {
                "Expected Unparse Error But Succeeded"
            } else if f.contains("unexpectedly failed parse") {
                "Unexpectedly Failed Parse"
            } else if f.contains("failed schema compilation") {
                "Failed Schema Compilation"
            } else if f.contains("infoset mismatch") {
                "Infoset Mismatch"
            } else if f.contains("unparse output bitstream mismatch") {
                "Unparse Bitstream Mismatch"
            } else if f.contains("error message mismatch") {
                "Error Message Mismatch"
            } else {
                "Other Failure"
            };

            clusters
                .entry(category.to_string())
                .or_default()
                .push(f.clone());
        }

        // Print per-cluster counts across all failure categories.
        eprintln!("\n================ TDML FAILURE CLUSTER SUMMARY ================");
        for (cat, msgs) in &clusters {
            eprintln!("[CLUSTER] {:<40} : {} test cases", cat, msgs.len());
        }

        // Print up to 30 sample messages for negative-test clusters that unexpectedly succeeded,
        // keeping stderr output bounded during large suite runs.
        for (cat, msgs) in &clusters {
            if cat.contains("Expected") {
                eprintln!("\n--- SAMPLES FOR CLUSTER: {} ({}) ---", cat, msgs.len());
                for (idx, msg) in msgs.iter().enumerate().take(30) {
                    eprintln!("[{}] {}", idx.saturating_add(1), msg);
                }
            }
        }
        eprintln!("==============================================================\n");
    }
}
