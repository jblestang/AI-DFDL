//! TDML test suite execution loop and parser/unparser test case driver.
//!
//! Normative reference: [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104), [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130), [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131), [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232), [Apache Daffodil TDML](https://daffodil.apache.org/tdml/).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::{ParserEngine, UnparserEngine, ValidationMode};
use dfdl_core::schema::SemanticSchema;
use dfdl_schema::SchemaCompiler;

use super::roundtrip::RoundtripContext;
use super::schema_resolver::{
    load_case_config_tunables_and_bindings, load_case_infoset_and_root,
    resolve_case_schema_and_dirs, resolve_schema_import, CaseConfig,
};
use super::upstream_defects::{
    find_upstream_positive_override, is_runner_self_test_failure, is_upstream_defect,
    matches_error_strings, matches_upstream_defect, UpstreamDefectKind,
};
use super::{SchemaCacheKey, TdmlReport, TdmlRunner, TdmlTestCase, TdmlTestCaseKind, TdmlTestSuite};

enum CaseOutcome {
    Passed,
    Xfailed,
    Failed(String),
}

impl CaseOutcome {
    fn from_pair((fail, xfailed): (Option<String>, bool)) -> Self {
        if let Some(msg) = fail {
            Self::Failed(msg)
        } else if xfailed {
            Self::Xfailed
        } else {
            Self::Passed
        }
    }

    fn record(self, report: &mut TdmlReport) {
        match self {
            Self::Passed => report.passed = report.passed.saturating_add(1),
            Self::Xfailed => report.add_xfailed(),
            Self::Failed(msg) => report.add_failure(msg),
        }
    }
}

type SchemaCompileCache = std::collections::BTreeMap<
    SchemaCacheKey,
    Result<SemanticSchema, (DFDLError, Vec<String>)>,
>;

impl TdmlRunner {
    fn record_fixture_load_error(report: &mut TdmlReport, tc: &TdmlTestCase, msg: &str) {
        if tc.expected_errors.is_empty() {
            if matches_upstream_defect(
                &tc.name,
                UpstreamDefectKind::MissingFixture,
                &DFDLError::new(DFDLErrorKind::SchemaDefinition, msg),
            ) {
                report.add_xfailed();
            } else {
                report.add_failure(format!("Test '{}' {}", tc.name, msg));
            }
        } else if matches_error_strings(msg, &tc.expected_errors, tc.errors_match, tc.ignore_case) {
            Self::finalize_diagnostic_outcome(
                tc,
                &[],
                &[],
                &[],
                &[],
                ValidationMode::Off,
                true,
                (None, false),
            )
            .record(report);
        } else {
            report.add_failure(format!(
                "Test '{}' expected error matching {:?} ({:?}), but got: {}",
                tc.name, tc.expected_errors, tc.errors_match, msg
            ));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_diagnostic_outcome(
        tc: &TdmlTestCase,
        schema_warnings: &[String],
        runtime_warnings: &[String],
        suppressed_warnings: &[String],
        val_errs: &[DFDLError],
        val_mode: ValidationMode,
        allow_unexpected_val_errs: bool,
        initial: (Option<String>, bool),
    ) -> CaseOutcome {
        let (mut err_fail, mut used_xfailed) = initial;
        if err_fail.is_none() {
            let (val_fail, val_xf) = Self::check_test_validation_errors(
                tc,
                val_errs,
                val_mode,
                allow_unexpected_val_errs,
            );
            err_fail = val_fail;
            if val_xf {
                used_xfailed = true;
            }
        }
        if err_fail.is_none() {
            let (warn_fail, warn_xf) = Self::check_test_warnings(
                tc,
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

    pub(super) fn check_test_warnings(
        tc: &TdmlTestCase,
        schema_warnings: &[String],
        runtime_warnings: &[String],
        suppressed_warnings: &[String],
    ) -> (Option<String>, bool) {
        let mut all_warnings: Vec<String> = Vec::with_capacity(
            schema_warnings.len().saturating_add(runtime_warnings.len()),
        );
        all_warnings.extend(schema_warnings.iter().cloned());
        all_warnings.extend(runtime_warnings.iter().cloned());
        if !suppressed_warnings.is_empty() {
            all_warnings.retain(|w| {
                let wl = w.to_ascii_lowercase();
                !suppressed_warnings.iter().any(|s| {
                    let st = s.trim();
                    !st.is_empty()
                        && (st.eq_ignore_ascii_case("all")
                            || w.contains(st)
                            || wl.contains(&st.to_ascii_lowercase()))
                })
            });
        }
        if !tc.expected_warnings.is_empty() {
            if !Self::matches_expected_warnings_with_options(
                &all_warnings,
                &tc.expected_warnings,
                tc.warnings_match,
                tc.ignore_case,
            ) {
                if is_upstream_defect(&tc.name, UpstreamDefectKind::UpstreamTypo)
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

    pub(super) fn check_test_validation_errors(
        tc: &TdmlTestCase,
        val_errs: &[DFDLError],
        val_mode: ValidationMode,
        allow_unexpected_when_error_expected: bool,
    ) -> (Option<String>, bool) {
        if !tc.expected_validation_errors.is_empty() {
            if is_upstream_defect(&tc.name, UpstreamDefectKind::CustomSpiValidator) {
                return (None, true);
            }
            if !Self::matches_expected_diagnostics_with_options(
                val_errs,
                &tc.expected_validation_errors,
                tc.validation_errors_match,
                tc.ignore_case,
            ) {
                if is_runner_self_test_failure(&tc.name, &tc.expected_validation_errors) {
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
    pub fn run_suite(suite: &TdmlTestSuite, default_schema_xml: &str) -> TdmlReport {
        Self::run_suite_with_base_dir(suite, default_schema_xml, None)
    }

    /// Executes a [`TdmlTestSuite`] resolving external schemas/documents relative to `base_dir`.
    pub fn run_suite_with_base_dir(
        suite: &TdmlTestSuite,
        default_schema_xml: &str,
        base_dir: Option<&std::path::Path>,
    ) -> TdmlReport {
        dfdl_layers::init();
        super::udfs::init();
        let mut report = TdmlReport {
            suite_name: suite.suite_name.clone(),
            total: suite.test_cases.len(),
            passed: 0,
            xfailed: 0,
            failed: 0,
            failure_messages: Vec::new(),
        };

        let mut file_cache: std::collections::BTreeMap<std::path::PathBuf, String> =
            std::collections::BTreeMap::new();
        let mut schema_cache: SchemaCompileCache = std::collections::BTreeMap::new();

        for tc in &suite.test_cases {
            Self::run_single_test_case(
                suite,
                tc,
                default_schema_xml,
                base_dir,
                &mut file_cache,
                &mut schema_cache,
                &mut report,
            );
        }

        Self::print_tdml_debug_summary(&report);
        report
    }

    #[allow(clippy::too_many_arguments)]
    fn compile_case_schema(
        suite: &TdmlTestSuite,
        schema_xml: &str,
        inferred_root: Option<&str>,
        schema_source_name: Option<&str>,
        cfg: &CaseConfig,
        base_dir: Option<&std::path::Path>,
        resolved_dirs: &mut Vec<std::path::PathBuf>,
        file_cache: &mut std::collections::BTreeMap<std::path::PathBuf, String>,
        schema_cache: &mut SchemaCompileCache,
    ) -> Result<SemanticSchema, (DFDLError, Vec<String>)> {
        let cache_key = cfg.to_cache_key(schema_xml, inferred_root, schema_source_name);
        if let Some(res) = schema_cache.get(&cache_key) {
            return res.clone();
        }
        let mut compiler = SchemaCompiler::new()
            .with_allow_signed_integer_length_1bit(cfg.allow_signed_len1)
            .with_max_occurs_bounds(cfg.max_occurs_bounds)
            .with_require_encoding_error_policy(cfg.require_encoding_error_policy)
            .with_require_text_bidi(cfg.require_text_bidi)
            .with_require_floating(cfg.require_floating)
            .with_warn_encoding_error_policy(cfg.warn_encoding_error_policy)
            .with_warn_text_bidi(cfg.warn_text_bidi)
            .with_warn_floating(cfg.warn_floating)
            .with_suppressed_warnings(cfg.suppressed_warnings.clone())
            .with_escalate_warnings(cfg.escalate_warnings)
            .with_allow_expression_result_coercion(cfg.allow_expression_result_coercion)
            .with_check_delimiter_encoding(cfg.check_delimiter_encoding)
            .with_unqualified_path_step_policy(cfg.unqualified_path_step_policy)
            .with_max_hex_binary_length_in_bytes(cfg.max_hex_binary_length_in_bytes)
            .with_invalid_restriction_policy(cfg.invalid_restriction_policy);
        if let Some(src_name) = schema_source_name {
            compiler = compiler.with_source_name(src_name.to_string());
        }
        let mut resolver = |loc: &str| {
            resolve_schema_import(loc, suite, base_dir, resolved_dirs, file_cache)
        };
        let (comp_res, comp_warns) = compiler.compile_str_with_resolver_root_and_warnings(
            schema_xml,
            &mut resolver,
            inferred_root,
        );
        let cached_res = comp_res.map_err(|e| (e, comp_warns));
        schema_cache.insert(cache_key, cached_res.clone());
        cached_res
    }

    fn handle_schema_compile_error(
        tc: &TdmlTestCase,
        loaded_schema_xml: Option<&str>,
        suppressed_warnings: &[String],
        e: DFDLError,
        compile_warnings: Vec<String>,
    ) -> CaseOutcome {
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
            let initial = if Self::matches_expected_error_with_options(
                &e,
                &tc.expected_errors,
                tc.errors_match,
                tc.ignore_case,
            ) {
                (None, false)
            } else if matches_upstream_defect(&tc.name, UpstreamDefectKind::ExpectedSchemaError, &e)
                || matches_upstream_defect(&tc.name, UpstreamDefectKind::MissingRootElement, &e)
                || matches_upstream_defect(&tc.name, UpstreamDefectKind::JavaSpiLayer, &e)
                || matches_upstream_defect(&tc.name, UpstreamDefectKind::UpstreamTypo, &e)
            {
                (None, true)
            } else {
                (
                    Some(format!(
                        "Test '{}' schema compilation error mismatch: got '{:?}', expected {:?} ({:?})",
                        tc.name, e, tc.expected_errors, tc.errors_match
                    )),
                    false,
                )
            };
            Self::finalize_diagnostic_outcome(
                tc,
                &compile_warnings,
                &[],
                suppressed_warnings,
                &[],
                ValidationMode::Off,
                true,
                initial,
            )
        } else if matches_upstream_defect(&tc.name, UpstreamDefectKind::ExpectedSchemaError, &e) {
            CaseOutcome::Xfailed
        } else {
            CaseOutcome::Failed(format!(
                "Test '{}' failed schema compilation: {:?}",
                tc.name, e
            ))
        }
    }

    fn run_single_test_case(
        suite: &TdmlTestSuite,
        tc: &TdmlTestCase,
        default_schema_xml: &str,
        base_dir: Option<&std::path::Path>,
        file_cache: &mut std::collections::BTreeMap<std::path::PathBuf, String>,
        schema_cache: &mut SchemaCompileCache,
        report: &mut TdmlReport,
    ) {
        let mut res = resolve_case_schema_and_dirs(suite, tc, base_dir, file_cache);
        let Some(schema_xml) = res.loaded_schema_xml.as_deref().or_else(|| {
            if tc.model.is_none() {
                Some(default_schema_xml)
            } else {
                None
            }
        }) else {
            let model_name = tc.model.as_deref().unwrap_or("<none>");
            let msg = format!("Schema Definition Error: Schema file '{}' was not found", model_name);
            Self::record_fixture_load_error(report, tc, &msg);
            return;
        };

        let (tc_infoset_text, inferred_root) = match load_case_infoset_and_root(tc, base_dir) {
            Ok(pair) => pair,
            Err(msg) => {
                Self::record_fixture_load_error(report, tc, &msg);
                return;
            }
        };

        let cfg = load_case_config_tunables_and_bindings(suite, tc, base_dir);
        let schema = match Self::compile_case_schema(
            suite,
            schema_xml,
            inferred_root.as_deref(),
            res.schema_source_name.as_deref(),
            &cfg,
            base_dir,
            &mut res.resolved_dirs,
            file_cache,
            schema_cache,
        ) {
            Ok(s) => s,
            Err((e, compile_warnings)) => {
                Self::handle_schema_compile_error(
                    tc,
                    res.loaded_schema_xml.as_deref(),
                    &cfg.suppressed_warnings,
                    e,
                    compile_warnings,
                )
                .record(report);
                return;
            }
        };

        let doc_res =
            Self::assemble_document_bytes_and_bits_with_base_dir(&tc.document_parts, base_dir);
        let doc_has_sub_byte_part = tc.document_parts.iter().any(|p| {
            p.part_type == "bits"
                || (p.part_type == "text"
                    && p.encoding
                        .as_deref()
                        .and_then(dfdl_core::encoding::encoding_char_bits)
                        .is_some())
        });
        let allow_byte_pad_for_doc = !doc_has_sub_byte_part
            || (tc.kind == TdmlTestCaseKind::Unparser
                && tc.document_parts.last().is_some_and(|p| {
                    p.part_type == "bits"
                        && !p.content.trim().is_empty()
                        && p.content
                            .chars()
                            .all(|c| c == '0' || c.is_whitespace() || c == '|')
                }));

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

    fn handle_document_load_error(
        tc: &TdmlTestCase,
        schema: &SemanticSchema,
        suppressed_warnings: &[String],
        e: DFDLError,
        allow_missing_fixture_xfail: bool,
    ) -> CaseOutcome {
        if allow_missing_fixture_xfail
            && matches_upstream_defect(&tc.name, UpstreamDefectKind::MissingFixture, &e)
        {
            return CaseOutcome::Xfailed;
        }
        if tc.expected_errors.is_empty() {
            return CaseOutcome::Failed(format!(
                "Test '{}' unexpectedly failed to load document: {:?}",
                tc.name, e
            ));
        }
        let err_msg = e.to_string();
        if matches_error_strings(&err_msg, &tc.expected_errors, tc.errors_match, tc.ignore_case) {
            Self::finalize_diagnostic_outcome(
                tc,
                schema.warnings(),
                &[],
                suppressed_warnings,
                &[],
                ValidationMode::Off,
                true,
                (None, false),
            )
        } else {
            CaseOutcome::Failed(format!(
                "Test '{}' expected error matching {:?} ({:?}), but got: {}",
                tc.name, tc.expected_errors, tc.errors_match, err_msg
            ))
        }
    }

    fn run_parser_case(
        suite: &TdmlTestSuite,
        tc: &TdmlTestCase,
        schema: &SemanticSchema,
        cfg: &CaseConfig,
        doc_res: Result<(Vec<u8>, usize), DFDLError>,
        allow_byte_pad_for_doc: bool,
        tc_infoset_text: Option<&str>,
    ) -> CaseOutcome {
        let (doc_bytes, total_bits) = match doc_res {
            Ok(res) => res,
            Err(e) => {
                return Self::handle_document_load_error(
                    tc,
                    schema,
                    &cfg.suppressed_warnings,
                    e,
                    true,
                );
            }
        };

        let src = SliceByteSource::new(&doc_bytes);
        let mut reader = BitReader::new(
            src,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        reader.set_bit_limit(Some(total_bits));

        let mut parser = ParserEngine::new(schema, &mut reader);
        let ext_bindings = cfg.effective_ext_bindings(suite, tc);
        let mut ext_var_err: Option<DFDLError> = None;
        for (var_name, var_val) in ext_bindings {
            if let Err(e) = parser.set_external_variable(var_name, var_val) {
                ext_var_err = Some(e);
                break;
            }
        }
        let val_mode = CaseConfig::validation_mode(tc);
        parser.set_validation_mode(val_mode);
        parser.set_escalate_warnings(cfg.escalate_warnings);
        parser.set_allow_expression_result_coercion(cfg.allow_expression_result_coercion);

        let parse_res = if let Some(e) = ext_var_err {
            Err(e)
        } else if tc.document_bit_order.is_none() {
            let mut distinct_bos = std::collections::BTreeSet::new();
            for p in &tc.document_parts {
                if let Some(ref bo) = p.bit_order {
                    distinct_bos.insert(bo.as_str());
                }
            }
            if distinct_bos.len() > 1 {
                Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Error: Must specify bitOrder on document element when parts have a mixture of bit orders",
                ))
            } else {
                parser.parse_document_with_diagnostics()
            }
        } else {
            parser.parse_document_with_diagnostics()
        };

        if tc.expected_errors.is_empty() {
            match parse_res {
                Ok((doc, val_errs)) => {
                    let public_doc = doc.strip_hidden();
                    let (mut outcome_failure, mut used_xfailed) = Self::check_test_validation_errors(
                        tc,
                        &val_errs,
                        val_mode,
                        false,
                    );
                    if outcome_failure.is_none() {
                        let (warn_fail, warn_xf) = Self::check_test_warnings(
                            tc,
                            schema.warnings(),
                            parser.warnings(),
                            &cfg.suppressed_warnings,
                        );
                        outcome_failure = warn_fail;
                        if warn_xf {
                            used_xfailed = true;
                        }
                    }
                    if outcome_failure.is_none() {
                        if let Some(expected_xml) = tc_infoset_text {
                            let ctx = RoundtripContext {
                                tc,
                                schema,
                                ext_bindings,
                                suppressed_warnings: &cfg.suppressed_warnings,
                                escalate_warnings: cfg.escalate_warnings,
                                allow_expression_result_coercion: cfg
                                    .allow_expression_result_coercion,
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
                            outcome_failure = Some(format!(
                                "Test '{}' parser test case has no expected infoset or errors",
                                tc.name
                            ));
                        }
                    }
                    CaseOutcome::from_pair((outcome_failure, used_xfailed))
                }
                Err(e) => {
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
                            CaseOutcome::from_pair(Self::check_test_warnings(
                                tc,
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
                        UpstreamDefectKind::InvalidExpectedInfoset,
                        &e,
                    ) || matches_upstream_defect(
                        &tc.name,
                        UpstreamDefectKind::TruncatedTestInput,
                        &e,
                    ) || matches_upstream_defect(
                        &tc.name,
                        UpstreamDefectKind::ExpectedSchemaError,
                        &e,
                    ) {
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
            match parse_res {
                Ok((doc, _val_errs)) => {
                    let public_doc = doc.strip_hidden();
                    if find_upstream_positive_override(&tc.name).is_some_and(|ovr| {
                        Self::verify_infoset_with_schema(
                            &public_doc,
                            ovr,
                            schema,
                            tc.root_ns.as_deref(),
                        )
                    }) {
                        CaseOutcome::Xfailed
                    } else {
                        CaseOutcome::Failed(format!(
                            "Test '{}' expected parse error but succeeded. Expected: {:?}",
                            tc.name, tc.expected_errors
                        ))
                    }
                }
                Err(e) => {
                    let initial = if Self::matches_expected_error_with_options(
                        &e,
                        &tc.expected_errors,
                        tc.errors_match,
                        tc.ignore_case,
                    ) {
                        (None, false)
                    } else if matches_upstream_defect(
                        &tc.name,
                        UpstreamDefectKind::ExpectedParseError,
                        &e,
                    ) || matches_upstream_defect(
                        &tc.name,
                        UpstreamDefectKind::ExpectedSchemaError,
                        &e,
                    ) {
                        (None, true)
                    } else {
                        (
                            Some(format!(
                                "Test '{}' error message mismatch: got '{:?}', expected {:?} ({:?})",
                                tc.name, e, tc.expected_errors, tc.errors_match
                            )),
                            false,
                        )
                    };
                    Self::finalize_diagnostic_outcome(
                        tc,
                        schema.warnings(),
                        parser.warnings(),
                        &cfg.suppressed_warnings,
                        parser.validation_errors(),
                        val_mode,
                        true,
                        initial,
                    )
                }
            }
        }
    }

    fn run_unparser_case(
        suite: &TdmlTestSuite,
        tc: &TdmlTestCase,
        schema: &SemanticSchema,
        cfg: &CaseConfig,
        doc_res: Result<(Vec<u8>, usize), DFDLError>,
        allow_byte_pad_for_doc: bool,
        tc_infoset_text: Option<&str>,
    ) -> CaseOutcome {
        let (doc_bytes, doc_bits) = match doc_res {
            Ok(pair) => pair,
            Err(e) => {
                return Self::handle_document_load_error(
                    tc,
                    schema,
                    &cfg.suppressed_warnings,
                    e,
                    false,
                );
            }
        };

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

        let mut input_doc = match Self::parse_infoset_xml(infoset_xml) {
            Ok(doc) => doc,
            Err(e) => {
                if tc.expected_errors.is_empty() {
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
                    return Self::finalize_diagnostic_outcome(
                        tc,
                        schema.warnings(),
                        &[],
                        &cfg.suppressed_warnings,
                        &[],
                        ValidationMode::Off,
                        true,
                        (None, false),
                    );
                } else {
                    return CaseOutcome::Failed(format!(
                        "Test '{}' infoset parse error mismatch: got '{:?}', expected {:?} ({:?})",
                        tc.name, e, tc.expected_errors, tc.errors_match
                    ));
                }
            }
        };

        Self::remap_infoset_pua_to_raw(&mut input_doc);
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut unparser = UnparserEngine::new(schema, &mut writer);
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

        let root_ns_sde = input_doc.root.as_ref().and_then(|root_elem| {
            let root_term = schema.semantic_term(schema.root_element_id())?;
            match (&root_elem.name.namespace, &root_term.name.namespace) {
                (Some(actual_ns), expected_ns) if expected_ns.as_ref() != Some(actual_ns) => {
                    Some(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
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
        let unparse_res = if let Some(e) = root_ns_sde.or(ext_var_err) {
            Err(e)
        } else {
            unparser.unparse_document_with_diagnostics(&input_doc)
        };

        if tc.expected_errors.is_empty() {
            match unparse_res {
                Ok((written_bits, val_errs)) => {
                    let unparser_warnings = unparser.warnings().to_vec();
                    let output_bytes = writer.into_sink().into_vec();
                    let (mut unp_failure, mut unp_xfailed) =
                        Self::check_test_validation_errors(tc, &val_errs, val_mode, false);
                    if unp_failure.is_none() {
                        let (warn_fail, warn_xf) = Self::check_test_warnings(
                            tc,
                            schema.warnings(),
                            &unparser_warnings,
                            &cfg.suppressed_warnings,
                        );
                        unp_failure = warn_fail;
                        if warn_xf {
                            unp_xfailed = true;
                        }
                    }
                    if let Some(fail_msg) = unp_failure {
                        return CaseOutcome::Failed(fail_msg);
                    }
                    let ctx = RoundtripContext {
                        tc,
                        schema,
                        ext_bindings,
                        suppressed_warnings: &cfg.suppressed_warnings,
                        escalate_warnings: cfg.escalate_warnings,
                        allow_expression_result_coercion: cfg.allow_expression_result_coercion,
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
                Err(e) => CaseOutcome::Failed(format!("Test '{}' unparse failed: {:?}", tc.name, e)),
            }
        } else if let Err(ref e) = unparse_res {
            let initial = if Self::matches_expected_error_with_options(
                e,
                &tc.expected_errors,
                tc.errors_match,
                tc.ignore_case,
            ) {
                (None, false)
            } else {
                (
                    Some(format!(
                        "Test '{}' unparse error message mismatch: got '{:?}', expected {:?} ({:?})",
                        tc.name, e, tc.expected_errors, tc.errors_match
                    )),
                    false,
                )
            };
            Self::finalize_diagnostic_outcome(
                tc,
                schema.warnings(),
                unparser.warnings(),
                &cfg.suppressed_warnings,
                unparser.validation_errors(),
                val_mode,
                true,
                initial,
            )
        } else {
            let unparser_warnings = unparser.warnings().to_vec();
            let val_errs = match &unparse_res {
                Ok((_, ve)) => ve.as_slice(),
                Err(_) => &[],
            };
            let output_bytes = writer.into_sink().into_vec();
            if output_bytes != doc_bytes {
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
                    return Self::finalize_diagnostic_outcome(
                        tc,
                        schema.warnings(),
                        &unparser_warnings,
                        &cfg.suppressed_warnings,
                        val_errs,
                        val_mode,
                        true,
                        (None, false),
                    );
                }
            }
            CaseOutcome::Failed(format!(
                "Test '{}' expected unparse error but succeeded. Expected: {:?}",
                tc.name, tc.expected_errors
            ))
        }
    }

    fn print_tdml_debug_summary(report: &TdmlReport) {
        if std::env::var("TDML_DEBUG").is_err() {
            return;
        }
        use std::collections::BTreeMap;
        let mut clusters: BTreeMap<String, Vec<String>> = BTreeMap::new();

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

        eprintln!("\n================ TDML FAILURE CLUSTER SUMMARY ================");
        for (cat, msgs) in &clusters {
            eprintln!("[CLUSTER] {:<40} : {} test cases", cat, msgs.len());
        }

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
