//! Element pattern and expression asserts, discriminators, `dfdl:setVariable`, and
//! `dfdl:occursStopValue` evaluation.
//!
//! # Architecture Role
//!
//! This module groups the three statement-execution entry points on `ParserEngine` used across
//! element occurrence parsing (`occurrence/mod.rs`, `occurrence/nil.rs`, `element/mod.rs`, and
//! `element/unordered.rs`):
//!
//! 1. Pre-framing `testKind="pattern"` statements (`evaluate_element_pattern_statements`).
//! 2. Error-path expression discriminators (`run_on_error_expr_discriminator`).
//! 3. Post-occurrence `occursStopValue`, `setVariable`, expression `discriminator`, and
//!    expression `assert` statements (`run_post_occurrence_statements`).
//!
//! # Key Invariants
//!
//! - Pattern statements run before left framing (`leadingSkip`, `alignment`, `bitOrder`) and
//!   `newVariableInstance` scoping using an isolated snapshot of `dynamic_overrides`,
//!   `delim_encoding`, and `delim_ignore_case` that is always restored upon exit.
//! - Matching `dfdl:occursStopValue` short-circuits `setVariable`, expression `discriminator`, and
//!   expression `assert` statements because the occurrence serves only as an array-termination
//!   sentinel.
//! - Expression `dfdl:discriminator` executes before expression `dfdl:assert` on success and is
//!   also invoked on non-fatal errors (including `setVariable` failures) so an affirmative
//!   discriminator resolves the enclosing point of uncertainty before unwinding.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) — `dfdl:assert`
//! - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) — `dfdl:discriminator`
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variables
//! - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093) — `dfdl:setVariable`
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) — Evaluation order for statement annotations
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) — `dfdl:encoding` and `dfdl:byteOrder`
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `dfdl:occursStopValue`

extern crate alloc;

use super::OccurrenceFrameState;
use crate::ParserEngine;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::ParseInfosetSink;
use dfdl_sir::semantic::SemanticTerm;
use dfdl_sir::types::Representation;

impl<'a> ParserEngine<'a> {
    /// Evaluates `dfdl:discriminator` and `dfdl:assert` statements with `testKind="pattern"`
    /// prior to element left framing (`leadingSkip`, `alignment`, `bitOrder`) and
    /// `newVariableInstance` scoping.
    ///
    /// Because pattern statements execute before normal occurrence framing setup, this method
    /// temporarily installs the element's encoding, `ignoreCase`, and dynamic `byteOrder`/
    /// `encoding` SIR overrides, runs pattern discriminators before pattern asserts, and
    /// unconditionally restores the caller's delimiter/override state before returning.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic descriptor for the element whose pattern statements are evaluated.
    /// * `builder` - Current `InfosetBuilder` providing expression context for dynamic
    ///   `byteOrder`/`encoding` properties.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when the element has no pattern statements or all pattern statements pass.
    ///
    /// # Errors
    ///
    /// Returns `Err(DFDLError)` if statement-plan lookup fails, dynamic `byteOrder`/`encoding`
    /// evaluation fails, or a pattern `discriminator` / `assert` fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) — `dfdl:assert`
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) — `dfdl:discriminator`
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) — Statement evaluation order
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) — Dynamic `encoding` / `byteOrder`
    pub(crate) fn evaluate_element_pattern_statements(
        &mut self,
        term: &SemanticTerm,
        builder: &mut dyn ParseInfosetSink,
    ) -> DFDLResult<()> {
        // Fast path: skip override/delimiter state save when no pattern statements exist.
        let has_pattern_stmt = self
            .require_statement_plan(term.id)?
            .has_pattern_statements();
        if !has_pattern_stmt {
            return Ok(());
        }
        // Save the caller's dynamic overrides and delimiter settings so pre-framing pattern
        // evaluation never leaks term-specific encoding or case sensitivity outward.
        let prev_overrides = core::mem::take(&mut self.dynamic_overrides);
        let term_enc = self.core.schema.encoding(term.framing.encoding_id);
        let saved_delim_enc =
            if self.delim_scope.encoding != *term_enc || term.framing.has_dynamic_encoding {
                Some(core::mem::replace(
                    &mut self.delim_scope.encoding,
                    *term_enc,
                ))
            } else {
                None
            };
        let saved_delim_case = if self.delim_scope.ignore_case != term.framing.ignore_case {
            Some(core::mem::replace(
                &mut self.delim_scope.ignore_case,
                term.framing.ignore_case,
            ))
        } else {
            None
        };
        // Evaluate dynamic framing properties and pattern statements inside a closure so cleanup
        // runs unconditionally on both success and error paths.
        let res = (|| -> DFDLResult<()> {
            // Only binary non-string, non-hexBinary simple elements inspect `dfdl:byteOrder`.
            let reads_byte_order = term.framing.representation == Representation::Binary
                && term.simple_type().is_some_and(|st| {
                    !matches!(
                        st,
                        dfdl_core::infoset::DfdlSimpleType::HexBinary
                            | dfdl_core::infoset::DfdlSimpleType::String
                    )
                });
            // Resolve any expression-valued `byteOrder` or `encoding` before pattern matching.
            self.evaluate_dynamic_bo_enc_sir(
                term,
                builder,
                Some(&term.name.local_name),
                reads_byte_order,
            )?;
            if let Some(ref dyn_enc) = self.dynamic_overrides.encoding {
                self.delim_scope.encoding = *dyn_enc;
            }
            // Per DFDL §9.5, pattern discriminators execute before pattern asserts.
            if term.stmt_flags.has_pattern_discriminator() {
                self.evaluate_discriminator(term, Some(&term.name.local_name), builder)?;
            }
            if term.stmt_flags.has_pattern_asserts() {
                self.evaluate_pattern_asserts(term, Some(&term.name.local_name), builder)?;
            }
            Ok(())
        })();
        // Restore delimiter encoding, case sensitivity, and dynamic overrides unconditionally.
        if let Some(prev_enc) = saved_delim_enc {
            self.delim_scope.encoding = prev_enc;
        }
        if let Some(prev_case) = saved_delim_case {
            self.delim_scope.ignore_case = prev_case;
        }
        self.dynamic_overrides = prev_overrides;
        res
    }

    /// Evaluates an expression-kind `dfdl:discriminator` on a failing occurrence path when
    /// `orig_err` is non-fatal.
    ///
    /// If the discriminator succeeds, it resolves the enclosing point of uncertainty before the
    /// caller propagates `orig_err`. Non-fatal discriminator evaluation failures are ignored so
    /// the caller's original parse error remains primary, whereas fatal discriminator errors
    /// propagate immediately.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic descriptor for the element whose expression discriminator is checked.
    /// * `elem_name` - Local element name for expression context (`None` when a complex element
    ///   is already open on `builder`).
    /// * `orig_err` - The parse/framing error that triggered the error path.
    /// * `builder` - Current `InfosetBuilder` used during discriminator expression evaluation.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when `orig_err` is fatal, no expression discriminator is present, or the
    /// discriminator evaluates without a fatal error.
    ///
    /// # Errors
    ///
    /// Returns `Err(disc_err)` only when evaluating the discriminator itself raises a fatal
    /// `DFDLError` (such as `SchemaDefinition`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) — `dfdl:discriminator`
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) — Discriminator evaluation on failure
    pub(super) fn run_on_error_expr_discriminator(
        &mut self,
        term: &SemanticTerm,
        elem_name: Option<&str>,
        orig_err: &DFDLError,
        builder: &dyn ParseInfosetSink,
    ) -> DFDLResult<()> {
        // Skip on fatal errors or when no expression discriminator is attached; ignore non-fatal
        // discriminator failures so the original error `orig_err` stays intact.
        if !orig_err.is_fatal() && term.stmt_flags.has_expr_discriminator() {
            if let Err(disc_err) = self.evaluate_discriminator(term, elem_name, builder) {
                if disc_err.is_fatal() {
                    return Err(disc_err);
                }
            }
        }
        Ok(())
    }

    /// Executes post-occurrence `dfdl:occursStopValue` matching, `dfdl:setVariable`, expression
    /// `dfdl:discriminator`, and expression `dfdl:assert` statements after an element (or nil)
    /// occurrence succeeds.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic descriptor for the parsed element occurrence.
    /// * `builder` - `InfosetBuilder` whose latest child element is inspected for
    ///   `occursStopValue` and serves as the XPath evaluation context for statements.
    /// * `state` - Per-occurrence state; reads `check_stop_value` and sets `matched_stop_value`
    ///   if `occursStopValue` matches.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when `occursStopValue` matches (short-circuiting remaining statements) or
    /// when all post-occurrence statements succeed.
    ///
    /// # Errors
    ///
    /// Returns `Err(DFDLError)` if `setVariable`, expression `discriminator`, or expression
    /// `assert` fails (with any fatal error from an on-error discriminator taking precedence on
    /// non-fatal `setVariable` failures).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) — `dfdl:assert`
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) — `dfdl:discriminator`
    /// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093) — `dfdl:setVariable`
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) — Statement evaluation order
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `dfdl:occursStopValue`
    pub(super) fn run_post_occurrence_statements(
        &mut self,
        term: &SemanticTerm,
        builder: &mut dyn ParseInfosetSink,
        state: &mut OccurrenceFrameState,
    ) -> DFDLResult<()> {
        let matched_stop_value = &mut state.matched_stop_value;
        let check_stop_value = state.check_stop_value;
        // Check `dfdl:occursStopValue` before running element statements: a matched stop-value
        // occurrence terminates an unbounded array without firing `setVariable`/discriminators/asserts.
        if check_stop_value {
            if let Some(stop_plan) = term
                .extended_framing(self.core.schema)
                .and_then(|fe| fe.occurs_stop_value_plan.as_deref())
            {
                if builder
                    .as_tree_builder()
                    .and_then(|b| b.last_child_element())
                    .is_some_and(|last| {
                        crate::element::stop_value_matches(
                            stop_plan,
                            last,
                            term.simple_type(),
                            term,
                        )
                    })
                {
                    *matched_stop_value = true;
                    return Ok(());
                }
            }
        }
        // Run `dfdl:setVariable` statements first; on a non-fatal failure, still evaluate any
        // expression discriminator so it can lock in the current PoU before returning `sv_err`.
        if term.stmt_flags.has_set_variables() {
            if let Err(sv_err) =
                self.execute_set_variables(term, builder, Some(&term.name.local_name))
            {
                if !sv_err.is_fatal() && term.stmt_flags.has_expr_discriminator() {
                    if let Err(disc_err) =
                        self.evaluate_discriminator(term, Some(&term.name.local_name), builder)
                    {
                        if disc_err.is_fatal() {
                            return Err(disc_err);
                        }
                    }
                }
                return Err(sv_err);
            }
        }
        // DFDL §9.5: Expression discriminators must run before expression asserts.
        if term.stmt_flags.has_expr_discriminator() {
            self.evaluate_discriminator(term, Some(&term.name.local_name), builder)?;
        }
        // Run expression asserts after discriminators have resolved the PoU.
        if term.stmt_flags.has_expr_asserts() {
            self.evaluate_asserts(term, Some(&term.name.local_name), builder)?;
        }
        Ok(())
    }
}
