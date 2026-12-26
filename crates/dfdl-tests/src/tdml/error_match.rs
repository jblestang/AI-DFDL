//! Expected error, diagnostic, and warning matching logic for TDML negative test cases.
//!
//! # Purpose & Architecture
//!
//! In OGF DFDL v1.0 Appendix F and the Apache Daffodil TDML (Test Data Markup Language)
//! harness, negative parser, unparser, and validation tests specify expected diagnostic
//! substrings inside `<tdml:errors>`, `<tdml:validationErrors>`, and `<tdml:warnings>`
//! elements. This module implements the matching methods on `TdmlRunner` that compare
//! actual `DFDLError` diagnostics and warning strings produced by AI-DFDL against those
//! expected TDML patterns.
//!
//! # Matching Pipeline
//!
//! Single-error comparison (`matches_single_expected_error`) evaluates a multi-tier pipeline
//! designed to bridge wording differences between Apache Daffodil and AI-DFDL without
//! masking genuine semantic mismatches:
//!
//! 1. Empty or placeholder wildcards (`""`, `"Placeholder"`, `"????"`).
//! 2. Exact case-sensitive substring matching across `Debug`, `Display`, and raw message text.
//! 3. Optional ASCII case-insensitive substring matching (`ignore_case = true`).
//! 4. Punctuation/whitespace normalization and standalone DFDL entity (`%...;`) matching.
//! 5. Assertion and `fn:checkConstraints` diagnostic normalization.
//! 6. Semantic error-class header matching (`SchemaDefinition`, `Parse`, `Unparse`,
//!    `Validation`, `foer0000`) and `<Class Header>: <body>` prefix stripping.
//! 7. Tight, domain-scoped cross-engine phrasing equivalences.
//!
//! # Key Invariants
//!
//! - Empty `expected_*` or empty `diagnostics`/`actual_warnings` slices never vacuously
//!   succeed; callers receive `false` so missing diagnostics are caught as failures.
//! - `TdmlMatchMode::All` enforces universal quantification over expected entries, whereas
//!   `TdmlMatchMode::Any` enforces existential quantification.
//! - Every cross-engine equivalence rule requires corroborating terms or `DFDLErrorKind`
//!   alignment on both sides so unrelated errors cannot match spuriously.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048) (Error classification: Schema Definition, Parse, Unparse, Validation)
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL character entities)
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (DFDL `assert` statement)
//! - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation and error handling)
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Conformance and TDML)
//! - [DFDL 1.0 Appendix F](https://daffodil.apache.org/docs/dfdl/#_Toc62570273) (TDML specification)
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)

use alloc::string::{String, ToString};

use dfdl_core::error::{DFDLError, DFDLErrorKind};

use super::{TdmlMatchMode, TdmlRunner};

impl TdmlRunner {
    /// Checks whether an actual `DFDLError` matches the expected error substrings
    /// declared in a TDML test case (`<tdml:errors><tdml:error>...</tdml:error></tdml:errors>`)
    /// using TDML default `match="all"` and case-insensitive semantics.
    ///
    /// # Arguments
    ///
    /// - `err`: Actual `DFDLError` raised during schema compilation, parsing, or unparsing.
    /// - `expected_errors`: Expected diagnostic substrings parsed from `<tdml:error>` nodes.
    ///
    /// # Returns
    ///
    /// `true` if `expected_errors` is non-empty and every entry matches `err`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 Appendix F](https://daffodil.apache.org/docs/dfdl/#_Toc62570273)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub fn matches_expected_error(err: &DFDLError, expected_errors: &[String]) -> bool {
        // TDML defaults to match="all" when the `match` attribute is omitted on <tdml:errors>.
        Self::matches_expected_error_with_mode(err, expected_errors, TdmlMatchMode::All)
    }

    /// Checks whether an actual `DFDLError` matches `expected_errors` according to `mode`
    /// (`All` requires every `<tdml:error>` substring to match; `Any` requires at least one),
    /// using default case-insensitive comparison (`ignore_case = true`).
    ///
    /// # Arguments
    ///
    /// - `err`: Actual `DFDLError` to inspect.
    /// - `expected_errors`: Expected substrings from `<tdml:errors>`.
    /// - `mode`: Quantification mode (`TdmlMatchMode::All` or `TdmlMatchMode::Any`).
    ///
    /// # Returns
    ///
    /// `true` when `expected_errors` is non-empty and satisfies `mode`.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub fn matches_expected_error_with_mode(
        err: &DFDLError,
        expected_errors: &[String],
        mode: TdmlMatchMode,
    ) -> bool {
        // Delegate with `ignore_case = true`, matching Daffodil TDML's default matching behavior.
        Self::matches_expected_error_with_options(err, expected_errors, mode, true)
    }

    /// Checks whether an actual `DFDLError` matches `expected_errors` under explicit `mode`
    /// and `ignore_case` options.
    ///
    /// # Arguments
    ///
    /// - `err`: Actual `DFDLError` produced by the engine.
    /// - `expected_errors`: Non-empty slice of expected error substrings.
    /// - `mode`: `TdmlMatchMode::All` (conjunction) or `TdmlMatchMode::Any` (disjunction).
    /// - `ignore_case`: Whether ASCII case-folding is permitted in substring and normalized checks.
    ///
    /// # Returns
    ///
    /// `false` if `expected_errors` is empty; otherwise the boolean result of evaluating
    /// `matches_single_expected_error` across `expected_errors` under `mode`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub fn matches_expected_error_with_options(
        err: &DFDLError,
        expected_errors: &[String],
        mode: TdmlMatchMode,
        ignore_case: bool,
    ) -> bool {
        // Guard against vacuous truth: an empty expected list must never claim an error matched.
        if expected_errors.is_empty() {
            return false;
        }
        // Apply universal (All) or existential (Any) quantification over expected error patterns.
        match mode {
            TdmlMatchMode::All => expected_errors
                .iter()
                .all(|exp| Self::matches_single_expected_error(err, exp, ignore_case)),
            TdmlMatchMode::Any => expected_errors
                .iter()
                .any(|exp| Self::matches_single_expected_error(err, exp, ignore_case)),
        }
    }

    /// Checks whether a slice of collected `DFDLError` diagnostics satisfies `expected`
    /// under `mode` (`All` or `Any`) with case-insensitive matching enabled.
    ///
    /// Used primarily for `<tdml:validationErrors>` where multiple diagnostics may be accumulated
    /// during a single parse or unparse pass rather than aborting on the first failure.
    ///
    /// # Arguments
    ///
    /// - `diagnostics`: Slice of collected `DFDLError` items (e.g., validation diagnostics).
    /// - `expected`: Expected diagnostic substrings declared in the TDML test case.
    /// - `mode`: Quantification mode (`All` or `Any`) across `expected`.
    ///
    /// # Returns
    ///
    /// `true` if both slices are non-empty and the diagnostics satisfy `expected` under `mode`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub fn matches_expected_diagnostics(
        diagnostics: &[DFDLError],
        expected: &[String],
        mode: TdmlMatchMode,
    ) -> bool {
        // Default to case-insensitive diagnostic matching per TDML runner conventions.
        Self::matches_expected_diagnostics_with_options(diagnostics, expected, mode, true)
    }

    /// Checks whether a slice of collected `DFDLError` diagnostics satisfies `expected`
    /// under explicit `mode` and `ignore_case` settings.
    ///
    /// For `TdmlMatchMode::All`, every expected substring must match at least one diagnostic
    /// in `diagnostics` (different expected substrings may match different diagnostics). For
    /// `TdmlMatchMode::Any`, at least one expected substring must match at least one diagnostic.
    ///
    /// # Arguments
    ///
    /// - `diagnostics`: Collected `DFDLError` records emitted by the run.
    /// - `expected`: Expected diagnostic substrings from the TDML assertion block.
    /// - `mode`: Quantification mode across `expected` (`All` or `Any`).
    /// - `ignore_case`: Whether case-insensitive comparison is enabled.
    ///
    /// # Returns
    ///
    /// `false` if either `diagnostics` or `expected` is empty; otherwise `true` iff the
    /// configured match predicate holds.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub fn matches_expected_diagnostics_with_options(
        diagnostics: &[DFDLError],
        expected: &[String],
        mode: TdmlMatchMode,
        ignore_case: bool,
    ) -> bool {
        // Both actual diagnostics and expected patterns must be present for a positive match.
        if diagnostics.is_empty() || expected.is_empty() {
            return false;
        }
        // Each expected pattern only needs to match one diagnostic in the collected slice.
        match mode {
            TdmlMatchMode::All => expected.iter().all(|exp| {
                diagnostics
                    .iter()
                    .any(|diag| Self::matches_single_expected_error(diag, exp, ignore_case))
            }),
            TdmlMatchMode::Any => expected.iter().any(|exp| {
                diagnostics
                    .iter()
                    .any(|diag| Self::matches_single_expected_error(diag, exp, ignore_case))
            }),
        }
    }

    /// Checks whether emitted warning messages satisfy expected `<tdml:warnings>` entries
    /// under `mode` (`All` or `Any`) with case-insensitive matching enabled.
    ///
    /// # Arguments
    ///
    /// - `actual_warnings`: Warning message strings emitted during schema processing or execution.
    /// - `expected_warnings`: Expected warning substrings from `<tdml:warnings>`.
    /// - `mode`: Quantification mode (`All` or `Any`) over `expected_warnings`.
    ///
    /// # Returns
    ///
    /// `true` if both slices are non-empty and `actual_warnings` satisfies `expected_warnings`.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub fn matches_expected_warnings(
        actual_warnings: &[String],
        expected_warnings: &[String],
        mode: TdmlMatchMode,
    ) -> bool {
        // Default to case-insensitive warning matching.
        Self::matches_expected_warnings_with_options(actual_warnings, expected_warnings, mode, true)
    }

    /// Checks whether emitted warning messages satisfy expected `<tdml:warnings>` entries
    /// under explicit `mode` (`All` or `Any`) and `ignore_case` options.
    ///
    /// Unlike `matches_single_expected_error`, warning matching performs direct trimmed
    /// substring matching (plus optional ASCII case-folding) and treats empty/whitespace-only
    /// `<tdml:warning/>` entries as wildcards when at least one warning was emitted.
    ///
    /// # Arguments
    ///
    /// - `actual_warnings`: Emitted warning strings to search.
    /// - `expected_warnings`: Expected warning substrings from `<tdml:warnings>`.
    /// - `mode`: `TdmlMatchMode::All` or `TdmlMatchMode::Any`.
    /// - `ignore_case`: Whether ASCII case-folding is enabled for substring comparison.
    ///
    /// # Returns
    ///
    /// `false` if either `actual_warnings` or `expected_warnings` is empty; otherwise `true`
    /// when `expected_warnings` is satisfied under `mode`.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub fn matches_expected_warnings_with_options(
        actual_warnings: &[String],
        expected_warnings: &[String],
        mode: TdmlMatchMode,
        ignore_case: bool,
    ) -> bool {
        // Missing warnings or missing expectations cannot satisfy a warning assertion.
        if actual_warnings.is_empty() || expected_warnings.is_empty() {
            return false;
        }
        // Helper closure checking whether a single expected warning pattern matches any actual warning.
        let matches_one = |exp: &str| {
            let exp_trim = exp.trim();
            // An empty <tdml:warning/> element asserts only that a warning occurred.
            if exp_trim.is_empty() {
                return true;
            }
            // Precompute the lowercased needle once when case-insensitive matching is active.
            let exp_lower = if ignore_case {
                Some(exp_trim.to_ascii_lowercase())
            } else {
                None
            };
            // Succeed if any emitted warning contains the trimmed pattern (exact or case-folded).
            actual_warnings.iter().any(|w| {
                w.contains(exp_trim)
                    || exp_lower
                        .as_ref()
                        .is_some_and(|el| w.to_ascii_lowercase().contains(el))
            })
        };
        // Evaluate All vs Any over expected warning patterns.
        match mode {
            TdmlMatchMode::All => expected_warnings.iter().all(|exp| matches_one(exp)),
            TdmlMatchMode::Any => expected_warnings.iter().any(|exp| matches_one(exp)),
        }
    }

    /// Evaluates whether a single expected TDML error substring `exp` matches an actual
    /// `DFDLError` across a tiered hierarchy of literal, normalized, semantic-class, and
    /// cross-engine phrasing checks.
    ///
    /// # Matching Tiers
    ///
    /// ```text
    /// 0. Wildcard        -> empty string, "Placeholder", or "?"-only strings
    /// 1. Literal         -> exact substring in Debug, Display, or raw message
    /// 2. Case-folded     -> ASCII lowercase substring when ignore_case == true
    /// 3. Normalized      -> stripped quotes/brackets + collapsed whitespace; standalone %...; token
    /// 4. Assertions      -> "Assertion failed:" prefix stripping for assert/checkConstraints/Validation
    /// 5. Error class     -> bare headers (SDE, Parse/Unparse/Validation Error, foer0000) & "<Header>: <body>"
    /// 6. Equivalences    -> tight Daffodil <-> AI-DFDL phrasing pairs within matching error domains
    /// ```
    ///
    /// # Arguments
    ///
    /// - `err`: Actual `DFDLError` produced by AI-DFDL.
    /// - `exp`: Single expected substring from `<tdml:error>` or `<tdml:validationError>`.
    /// - `ignore_case`: Whether ASCII case-folding is enabled in tiers 2, 3, and 4.
    ///
    /// # Returns
    ///
    /// `true` as soon as any matching tier accepts `(err, exp)`, or `false` if all tiers reject.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048)
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083)
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    fn matches_single_expected_error(err: &DFDLError, exp: &str, ignore_case: bool) -> bool {
        // Materialize Display and raw message views of `err`.
        // Do NOT include Debug (`{:?}`) in Tier 1 so struct/enum identifiers like
        // "None", "Some", "false", "kind", or "Allocated" never match spuriously (`AUD-H09`).
        let err_str = err.to_string();
        let msg_clean = err.message.as_str();

        {
            let exp_trim = exp.trim();
            // Tier 0a: In TDML specification, an empty <tdml:error/> or <tdml:error></tdml:error>
            // indicates a normal DFDL error without asserting specific text content.
            // Reject `ImplementationLimit` and `InternalInvariant` just like Tier 0b (`AUD-12`).
            if exp_trim.is_empty()
                && matches!(
                    err.kind,
                    DFDLErrorKind::SchemaDefinition
                        | DFDLErrorKind::Parse
                        | DFDLErrorKind::Unparse
                        | DFDLErrorKind::Validation
                        | DFDLErrorKind::ExpressionError
                )
            {
                return true;
            }
            // Tier 0b: Upstream Daffodil tests employ "Placeholder" or "????" as wildcards for unspecified diagnostics.
            // Restrict to normal DFDL error kinds so `ImplementationLimit` / `InternalInvariant` can never match.
            if (exp_trim.eq_ignore_ascii_case("placeholder")
                || exp_trim.chars().all(|c| c == '?' || c.is_whitespace()))
                && matches!(
                    err.kind,
                    DFDLErrorKind::SchemaDefinition
                        | DFDLErrorKind::Parse
                        | DFDLErrorKind::Unparse
                        | DFDLErrorKind::Validation
                        | DFDLErrorKind::ExpressionError
                )
            {
                return true;
            }

            // Tier 1: Literal case-sensitive substring match across Display and raw message text.
            if err_str.contains(exp_trim) || msg_clean.contains(exp_trim) {
                return true;
            }
            // Tier 2: Case-insensitive substring match (when `ignore_case` is enabled).
            // Lowercased strings are also reused by tiers 4-6 below.
            let exp_lower = exp_trim.to_ascii_lowercase();
            let err_lower = err_str.to_ascii_lowercase();
            let msg_lower = msg_clean.to_ascii_lowercase();
            if ignore_case && (err_lower.contains(&exp_lower) || msg_lower.contains(&exp_lower)) {
                return true;
            }
            // Tier 3: Normalized quotes, delimiters, repeated whitespace, and trailing period/colon.
            // Strips `'`, `"`, `` ` ``, `(`, `)`, `[`, `]` and collapses runs of ASCII whitespace to `' '`.
            let normalize_punctuation_and_ws = |s: &str| -> String {
                let mut out = String::with_capacity(s.len());
                let mut prev_ws = false;
                for c in s.chars() {
                    if matches!(c, '\'' | '"' | '`' | '(' | ')' | '[' | ']') {
                        continue;
                    }
                    if c.is_ascii_whitespace() {
                        if !prev_ws {
                            out.push(' ');
                            prev_ws = true;
                        }
                    } else {
                        out.push(c);
                        prev_ws = false;
                    }
                }
                out
            };
            let clean_exp_raw = normalize_punctuation_and_ws(exp_trim);
            // Strip trailing punctuation often appended in sentence-style Daffodil messages.
            let clean_exp = clean_exp_raw.trim_end_matches(['.', ':']);
            let clean_msg = normalize_punctuation_and_ws(msg_clean);
            if !clean_exp.is_empty()
                && (clean_msg.contains(clean_exp)
                    || (ignore_case
                        && clean_msg
                            .to_ascii_lowercase()
                            .contains(&clean_exp.to_ascii_lowercase())))
            {
                return true;
            }
            // Tier 3b: Match a standalone DFDL character entity token (`%...;`, e.g. `%NL;` or `%#x00;`)
            // when that single token (possibly wrapped in quotes/punctuation) IS the expected error.
            let stripped_single = exp_trim
                .trim_matches(|c: char| !c.is_alphanumeric() && c != '%' && c != '#' && c != ';');
            if !exp_trim.contains(char::is_whitespace)
                && stripped_single.starts_with('%')
                && stripped_single.ends_with(';')
                && msg_clean.contains(stripped_single)
            {
                return true;
            }
            // Derive error domain strictly from `err.class()` (zero prose scanning on AI-DFDL errors).
            let class = err.class();
            let is_schema_def_kind = matches!(
                class,
                dfdl_core::ErrorClass::SchemaDefinition(_)
                    | dfdl_core::ErrorClass::Expression(
                        dfdl_core::ExprKind::Syntax
                            | dfdl_core::ExprKind::CircularReference
                            | dfdl_core::ExprKind::PastRootNavigation
                            | dfdl_core::ExprKind::UndefinedVariable
                            | dfdl_core::ExprKind::NotSimpleValue
                            | dfdl_core::ExprKind::UnsupportedOperation
                            | dfdl_core::ExprKind::MissingNode
                            | dfdl_core::ExprKind::NodeHasNoValue
                            | dfdl_core::ExprKind::ArrayIndexOutOfRange
                    )
            );
            let is_unparse_kind = matches!(
                class,
                dfdl_core::ErrorClass::Unparse(_)
                    | dfdl_core::ErrorClass::Expression(dfdl_core::ExprKind::FnError)
            );
            let is_parse_kind = matches!(
                class,
                dfdl_core::ErrorClass::Parse(_)
                    | dfdl_core::ErrorClass::Expression(
                        dfdl_core::ExprKind::IntegerDivByZero
                            | dfdl_core::ExprKind::ArithmeticOverflow
                            | dfdl_core::ExprKind::ValueOutOfRange
                            | dfdl_core::ExprKind::ConversionFailed
                            | dfdl_core::ExprKind::General
                    )
            );
            let is_runtime_kind = is_parse_kind || is_unparse_kind;

            // Tier 4: Assertion diagnostics normalization (Daffodil "Assertion failed:" prefix).
            // Strictly gated on structured `ErrorClass` variants — never scans AI-DFDL prose.
            if matches!(
                class,
                dfdl_core::ErrorClass::Parse(dfdl_core::ParseKind::AssertionFailed)
                    | dfdl_core::ErrorClass::Unparse(dfdl_core::UnparseKind::AssertionFailed)
                    | dfdl_core::ErrorClass::Validation(
                        dfdl_core::ValidationKind::RecoverableAssert
                            | dfdl_core::ValidationKind::CheckConstraints
                    )
            ) && (exp_lower.contains("assert") || exp_lower.contains("checkconstraints"))
            {
                let clean_exp_lower = clean_exp.to_ascii_lowercase();
                let stripped_exp = if clean_exp_lower.starts_with("assertion failed:") {
                    clean_exp
                        .get("assertion failed:".len()..)
                        .unwrap_or("")
                        .trim()
                } else if clean_exp_lower.starts_with("assertion failed") {
                    clean_exp
                        .get("assertion failed".len()..)
                        .unwrap_or("")
                        .trim()
                } else {
                    clean_exp.trim()
                };
                if stripped_exp.is_empty()
                    || clean_msg.contains(stripped_exp)
                    || (ignore_case
                        && clean_msg
                            .to_ascii_lowercase()
                            .contains(&stripped_exp.to_ascii_lowercase()))
                {
                    return true;
                }
            }
            // Tier 5: Semantic error class matching strictly for bare class headers (or stripped prefix + body).

            // Match bare error-category headers such as `<tdml:error>Schema Definition Error</tdml:error>`.
            let exp_header = exp_lower.trim_end_matches(':').trim();
            if matches!(
                exp_header,
                "schema definition"
                    | "schema definition error"
                    | "runtime schema definition error"
                    | "schemadefinition"
                    | "schemadefinitionerror"
                    | "sde"
            ) && is_schema_def_kind
            {
                return true;
            }
            if matches!(exp_header, "parse error" | "processing error") && is_parse_kind {
                return true;
            }
            if exp_header == "unparse error" && is_unparse_kind {
                return true;
            }
            // XPath 2.0 `fn:error()` error code `FOER0000` maps structurally to `FnError`.
            if exp_header == "foer0000"
                && matches!(
                    class,
                    dfdl_core::ErrorClass::Parse(dfdl_core::ParseKind::FnError)
                        | dfdl_core::ErrorClass::Unparse(dfdl_core::UnparseKind::FnError)
                        | dfdl_core::ErrorClass::Expression(dfdl_core::ExprKind::FnError)
                )
            {
                return true;
            }
            if exp_header == "validation error" && err.kind == DFDLErrorKind::Validation {
                return true;
            }
            // Strip `<Class Header>: <body>` only when the error kind also matches, then recursively verify `<body>`
            // so mismatched body assertions are never bypassed by a matching class prefix alone.
            for (prefix_len, kind_ok) in [
                ("runtime schema definition error:", is_schema_def_kind),
                ("schema definition error:", is_schema_def_kind),
                ("parse error:", is_parse_kind),
                ("processing error:", is_parse_kind),
                ("unparse error:", is_unparse_kind),
                ("validation error:", err.kind == DFDLErrorKind::Validation),
            ] {
                if kind_ok
                    && exp_lower.len() > prefix_len.len()
                    && exp_lower.starts_with(prefix_len)
                {
                    if let Some(body) = exp_trim.get(prefix_len.len()..).map(str::trim) {
                        if !body.is_empty()
                            && Self::matches_single_expected_error(err, body, ignore_case)
                        {
                            return true;
                        }
                    }
                }
            }

            // Tier 6: Declarative cross-engine equivalence table keyed solely on AI-DFDL's
            // structured `ErrorClass` (zero `err_lower.contains(...)` prose scanning).
            struct DaffodilBridge {
                matches_expectation: fn(&str) -> bool,
                matches_class: fn(dfdl_core::ErrorClass) -> bool,
            }
            const DAFFODIL_BRIDGES: &[DaffodilBridge] = &[
                // Occurrence lower-bound violation.
                DaffodilBridge {
                    matches_expectation: |e| e.contains("must appear"),
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::Parse(dfdl_core::ParseKind::MinOccursViolation)
                                | dfdl_core::ErrorClass::Unparse(
                                    dfdl_core::UnparseKind::MinOccursViolation
                                )
                                | dfdl_core::ErrorClass::Validation(
                                    dfdl_core::ValidationKind::MinOccurs
                                )
                        )
                    },
                },
                // Invalid regex syntax / disallowed construct in DFDL §19 or XSD pattern.
                DaffodilBridge {
                    matches_expectation: |e| {
                        e.contains("unclosed")
                            || e.contains("closure")
                            || e.contains("counted")
                            || e.contains("capturing group")
                            || e.contains("unmatched group")
                            || e.contains("regex")
                    },
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::SchemaDefinition(
                                dfdl_core::SdeKind::InvalidRegex
                            )
                        )
                    },
                },
                // Property incompatibility with `xs:float` / `xs:double`.
                DaffodilBridge {
                    matches_expectation: |e| {
                        e.contains("cannot be used with")
                            && (e.contains("float") || e.contains("double"))
                    },
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::SchemaDefinition(
                                dfdl_core::SdeKind::IncompatiblePropertyForType
                            )
                        )
                    },
                },
                // Non-DFDL XSD missing mandatory DFDL properties.
                DaffodilBridge {
                    matches_expectation: |e| e.contains("non-dfdl schema file"),
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::SchemaDefinition(
                                dfdl_core::SdeKind::MissingRequiredProperty
                            )
                        )
                    },
                },
                // Numeric/facet range violations (SDE vs runtime/validation strictly separated).
                DaffodilBridge {
                    matches_expectation: |e| {
                        e.contains("outside of")
                            && (e.contains("range") || e.contains("facet"))
                            && !e.contains("parse error")
                            && !e.contains("unparse error")
                            && !e.contains("validation error")
                    },
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::SchemaDefinition(
                                dfdl_core::SdeKind::InvalidFacetRestriction
                            )
                        )
                    },
                },
                DaffodilBridge {
                    matches_expectation: |e| {
                        e.contains("outside of")
                            && (e.contains("range") || e.contains("facet"))
                            && !e.contains("schema definition")
                            && !e.contains("sde")
                    },
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::Parse(dfdl_core::ParseKind::ValueOutOfRange)
                                | dfdl_core::ErrorClass::Unparse(
                                    dfdl_core::UnparseKind::ValueOutOfRange
                                )
                                | dfdl_core::ErrorClass::Validation(
                                    dfdl_core::ValidationKind::FacetRange
                                        | dfdl_core::ValidationKind::FacetLength
                                )
                        )
                    },
                },
                // Zoned decimal configuration (SDE) vs data (Parse/Unparse).
                DaffodilBridge {
                    matches_expectation: |e| {
                        e.contains("zoned")
                            && (e.contains("cannot be used with")
                                || e.contains("not allowed")
                                || e.contains("must be")
                                || e.contains("requires")
                                || e.contains("not supported"))
                    },
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::SchemaDefinition(
                                dfdl_core::SdeKind::InvalidZonedConfig
                            )
                        )
                    },
                },
                DaffodilBridge {
                    matches_expectation: |e| {
                        e.contains("zoned")
                            && !(e.contains("cannot be used with")
                                || e.contains("not allowed")
                                || e.contains("must be")
                                || e.contains("requires")
                                || e.contains("not supported"))
                    },
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::Parse(dfdl_core::ParseKind::InvalidZonedData)
                                | dfdl_core::ErrorClass::Unparse(
                                    dfdl_core::UnparseKind::InvalidZonedData
                                )
                        )
                    },
                },
                // `textNumberPattern` syntax (SDE) vs mismatch (Parse/Unparse).
                DaffodilBridge {
                    matches_expectation: |e| {
                        (e.contains("textnumberpattern")
                            || e.contains("symbol may not be used")
                            || e.contains("negative patterns"))
                            && (e.contains("symbol may not be used")
                                || e.contains("negative patterns")
                                || e.contains("syntax")
                                || e.contains("may either")
                                || e.contains("not both")
                                || e.contains("is mandatory")
                                || e.contains("is required"))
                    },
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::SchemaDefinition(
                                dfdl_core::SdeKind::InvalidNumberPattern
                            )
                        )
                    },
                },
                DaffodilBridge {
                    matches_expectation: |e| {
                        e.contains("textnumberpattern")
                            && !(e.contains("symbol may not be used")
                                || e.contains("negative patterns")
                                || e.contains("syntax")
                                || e.contains("may either")
                                || e.contains("not both")
                                || e.contains("is mandatory")
                                || e.contains("is required"))
                    },
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::Parse(
                                dfdl_core::ParseKind::NumberPatternMismatch
                            ) | dfdl_core::ErrorClass::Unparse(
                                dfdl_core::UnparseKind::NumberPatternMismatch
                            )
                        )
                    },
                },
                // `NonEmptyStringLiteral` whitespace/empty literal SDE.
                DaffodilBridge {
                    matches_expectation: |e| e.contains("nonemptystringliteral"),
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::SchemaDefinition(
                                dfdl_core::SdeKind::EmptyNonEmptyStringLiteral
                            )
                        )
                    },
                },
                // Out-of-range property (SDE) vs runtime/validation value range.
                DaffodilBridge {
                    matches_expectation: |e| e.contains("out of range"),
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::SchemaDefinition(
                                dfdl_core::SdeKind::InvalidPropertyRange
                            ) | dfdl_core::ErrorClass::Parse(
                                dfdl_core::ParseKind::ValueOutOfRange
                                    | dfdl_core::ParseKind::CalendarYearOutOfRange
                            ) | dfdl_core::ErrorClass::Unparse(
                                dfdl_core::UnparseKind::ValueOutOfRange
                                    | dfdl_core::UnparseKind::CalendarYearOutOfRange
                            ) | dfdl_core::ErrorClass::Validation(
                                dfdl_core::ValidationKind::FacetRange
                            )
                        )
                    },
                },
                // Premature EOF / bit or byte shortfall.
                DaffodilBridge {
                    matches_expectation: |e| {
                        e.contains("insufficient bits")
                            || e.contains("bits needed")
                            || e.contains("bytes needed")
                            || e.contains("found only")
                            || (e.contains("bit(s)") && e.contains("found"))
                    },
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::Parse(dfdl_core::ParseKind::InsufficientData)
                        )
                    },
                },
                // Calendar year limits (`minValidYear` / `maxValidYear`).
                DaffodilBridge {
                    matches_expectation: |e| {
                        e.contains("minvalidyear") || e.contains("maxvalidyear")
                    },
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::Parse(
                                dfdl_core::ParseKind::CalendarYearOutOfRange
                            ) | dfdl_core::ErrorClass::Unparse(
                                dfdl_core::UnparseKind::CalendarYearOutOfRange
                            ) | dfdl_core::ErrorClass::ImplementationLimit(
                                dfdl_core::LimitKind::CalendarYearBounds
                            )
                        )
                    },
                },
                // Unordered sequence scalar multiplicity violation.
                DaffodilBridge {
                    matches_expectation: |e| {
                        e.contains("scalar element error") || e.contains("multiple instances")
                    },
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::Parse(
                                dfdl_core::ParseKind::UnorderedScalarMultiplicity
                            )
                        )
                    },
                },
                // Delimiter and separator mismatch.
                DaffodilBridge {
                    matches_expectation: |e| {
                        e.contains("failed to populate") || e.contains("separator")
                    },
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::Parse(
                                dfdl_core::ParseKind::DelimiterMismatch
                                    | dfdl_core::ParseKind::SeparatorMismatch
                            )
                        )
                    },
                },
                // XSD `length` / `minLength` / `maxLength` restriction facets.
                DaffodilBridge {
                    matches_expectation: |e| {
                        e.contains("length-valid-restriction")
                            || e.contains("length-minlength-maxlength")
                    },
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::SchemaDefinition(
                                dfdl_core::SdeKind::InvalidFacetRestriction
                            ) | dfdl_core::ErrorClass::Validation(
                                dfdl_core::ValidationKind::FacetLength
                            )
                        )
                    },
                },
                // Packed decimal / BCD invalid nibble.
                DaffodilBridge {
                    matches_expectation: |e| {
                        e.contains("invalid high nibble") || e.contains("invalid low nibble")
                    },
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::Parse(dfdl_core::ParseKind::InvalidPackedNibble)
                        )
                    },
                },
                // Empty `dfdlx:repValues` list.
                DaffodilBridge {
                    matches_expectation: |e| e.contains("nonemptylistofdfdlstringliteral"),
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::SchemaDefinition(
                                dfdl_core::SdeKind::EmptyRepValues
                            )
                        )
                    },
                },
                // Lexical `xs:boolean` conversion failure.
                DaffodilBridge {
                    matches_expectation: |e| e.contains("is not a valid xs:boolean"),
                    matches_class: |c| {
                        matches!(
                            c,
                            dfdl_core::ErrorClass::Parse(
                                dfdl_core::ParseKind::InvalidBooleanLexical
                            ) | dfdl_core::ErrorClass::Unparse(
                                dfdl_core::UnparseKind::InvalidBooleanLexical
                            )
                        )
                    },
                },
            ];
            let _ = is_runtime_kind;
            DAFFODIL_BRIDGES
                .iter()
                .any(|b| (b.matches_expectation)(&exp_lower) && (b.matches_class)(class))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_rejects_limit_and_internal_invariant() {
        let lim = DFDLError::limit_static(dfdl_core::LimitKind::TunableLimit, "cap exceeded");
        let inv = DFDLError::internal_invariant_static("broken invariant");
        let sde =
            DFDLError::sde_static(dfdl_core::SdeKind::MissingRequiredProperty, "missing prop");
        let parse = DFDLError::parse_static(dfdl_core::ParseKind::ConversionFailed, "bad byte");
        for pat in ["Placeholder", "????"] {
            assert!(!TdmlRunner::matches_single_expected_error(&lim, pat, true));
            assert!(!TdmlRunner::matches_single_expected_error(&inv, pat, true));
            assert!(TdmlRunner::matches_single_expected_error(&sde, pat, true));
            assert!(TdmlRunner::matches_single_expected_error(&parse, pat, true));
        }
    }

    #[test]
    fn tier6_bridges_reject_unrelated_and_cross_class_errors() {
        // `length-valid-restriction` must match only `InvalidFacetRestriction` / `FacetLength`.
        let unrelated_len = DFDLError::sde_static(
            dfdl_core::SdeKind::InvalidPropertyValue,
            "lengthKind must be explicit",
        );
        let facet_len = DFDLError::validation_static(
            dfdl_core::ValidationKind::FacetLength,
            "facet length mismatch for field",
        );
        assert!(!TdmlRunner::matches_single_expected_error(
            &unrelated_len,
            "length-valid-restriction",
            true
        ));
        assert!(TdmlRunner::matches_single_expected_error(
            &facet_len,
            "length-valid-restriction",
            true
        ));

        // `minValidYear` must match only `CalendarYearOutOfRange` / `CalendarYearBounds`.
        let bad_sep = DFDLError::parse_static(
            dfdl_core::ParseKind::InvalidCalendarValue,
            "Unable to parse xs:dateTime: bad separator",
        );
        let year_oob = DFDLError::parse_static(
            dfdl_core::ParseKind::CalendarYearOutOfRange,
            "Year 10000 out of range",
        );
        assert!(!TdmlRunner::matches_single_expected_error(
            &bad_sep,
            "minValidYear",
            true
        ));
        assert!(TdmlRunner::matches_single_expected_error(
            &year_oob,
            "minValidYear",
            true
        ));

        // `zoned` and `textNumberPattern` must never cross-match SDE vs Parse.
        let zoned_parse = DFDLError::parse_static(
            dfdl_core::ParseKind::InvalidZonedData,
            "Invalid zoned sign overpunch byte",
        );
        let zoned_sde = DFDLError::sde_static(
            dfdl_core::SdeKind::InvalidZonedConfig,
            "zoned cannot be used with float",
        );
        assert!(!TdmlRunner::matches_single_expected_error(
            &zoned_parse,
            "zoned cannot be used with float",
            true
        ));
        assert!(!TdmlRunner::matches_single_expected_error(
            &zoned_sde,
            "zoned parse failure",
            true
        ));

        let tnp_parse = DFDLError::parse_static(
            dfdl_core::ParseKind::NumberPatternMismatch,
            "textNumberPattern parse mismatch",
        );
        assert!(!TdmlRunner::matches_single_expected_error(
            &tnp_parse,
            "invalid textNumberPattern syntax",
            true
        ));
    }

    #[test]
    fn tier1_and_tier4_and_tier6_reject_spurious_tokens() {
        // Tier 1 must NOT match Debug formatting tokens (`false`, `None`, `Some`, `kind`, `Allocated`).
        let plain_parse = DFDLError::parse_static(
            dfdl_core::ParseKind::ConversionFailed,
            "unexpected byte 0xFF",
        );
        for tok in ["false", "None", "Some", "kind", "Allocated"] {
            assert!(
                !TdmlRunner::matches_single_expected_error(&plain_parse, tok, true),
                "Debug token '{tok}' should not match plain parse error"
            );
        }

        // Tier 4 must NOT allow a SchemaDefinition error to match "Assertion failed".
        let sde_assert = DFDLError::sde_static(
            dfdl_core::SdeKind::ExpressionSyntax,
            "invalid assert expression syntax",
        );
        assert!(!TdmlRunner::matches_single_expected_error(
            &sde_assert,
            "Assertion failed: bad value",
            true
        ));
        let parse_assert = DFDLError::parse_static(
            dfdl_core::ParseKind::AssertionFailed,
            "Assertion failed: bad value",
        );
        assert!(TdmlRunner::matches_single_expected_error(
            &parse_assert,
            "assertion failed: bad value",
            true
        ));

        // Tier 6 must match only `CalendarYearOutOfRange` / `CalendarYearBounds` for `minValidYear`.
        let non_year_oob = DFDLError::parse_static(
            dfdl_core::ParseKind::ValueOutOfRange,
            "value 999 out of range",
        );
        assert!(!TdmlRunner::matches_single_expected_error(
            &non_year_oob,
            "minValidYear",
            true
        ));

        // Tier 6 must match only `UnorderedScalarMultiplicity` for `scalar element error`.
        let bare_scalar = DFDLError::parse_static(
            dfdl_core::ParseKind::ConversionFailed,
            "scalar value conversion failed",
        );
        assert!(!TdmlRunner::matches_single_expected_error(
            &bare_scalar,
            "scalar element error",
            true
        ));

        // Tier 6 must match only `InvalidFacetRestriction` / `FacetLength` for `length-valid-restriction`.
        let bare_restr = DFDLError::sde_static(
            dfdl_core::SdeKind::InvalidPropertyValue,
            "invalid restriction base",
        );
        assert!(!TdmlRunner::matches_single_expected_error(
            &bare_restr,
            "length-valid-restriction",
            true
        ));
    }
}
