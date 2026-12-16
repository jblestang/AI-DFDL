//! Element pattern and expression asserts, discriminators, `setVariable`, and `occursStopValue`.
//!
//! Normative reference: [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086), [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088), [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090), [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125).

extern crate alloc;

use super::OccurrenceFrameState;
use crate::error::{DFDLError, DFDLResult};
use crate::infoset::InfosetBuilder;
use crate::kernel::parser::ParserEngine;
use crate::schema::ir::ResolvedProperties;
use crate::schema::semantic::SemanticTerm;
use crate::schema::types::{Representation, TestKind};

impl<'a> ParserEngine<'a> {
    /// Evaluates `dfdl:discriminator` and `dfdl:assert` statements with `testKind="pattern"`
    /// prior to element left framing (`leadingSkip`, `alignment`, `bitOrder`) per DFDL §9.5.1.
    pub(crate) fn evaluate_element_pattern_statements(
        &mut self,
        term: &SemanticTerm,
        props: &ResolvedProperties,
        builder: &mut InfosetBuilder,
    ) -> DFDLResult<()> {
        let has_pattern_stmt = self.require_statement_plan(term.id)?.has_pattern_statements();
        if !has_pattern_stmt {
            return Ok(());
        }
        let prev_overrides = core::mem::take(&mut self.dynamic_overrides);
        let saved_delim_enc = if self.delim_encoding != props.encoding
            || props.encoding_prop.is_expression()
            || props.unsignaled_utf_bits() != 0
        {
            Some(core::mem::replace(
                &mut self.delim_encoding,
                props.encoding.clone(),
            ))
        } else {
            None
        };
        let saved_delim_case = if self.delim_ignore_case != props.ignore_case {
            Some(core::mem::replace(
                &mut self.delim_ignore_case,
                props.ignore_case,
            ))
        } else {
            None
        };
        let res = (|| -> DFDLResult<()> {
            let reads_byte_order = props.representation == Representation::Binary
                && term.simple_type().is_some_and(|st| {
                    !matches!(
                        st,
                        crate::infoset::DfdlSimpleType::HexBinary
                            | crate::infoset::DfdlSimpleType::String
                    )
                });
            self.evaluate_dynamic_bo_enc(
                props,
                builder,
                Some(&term.name.local_name),
                reads_byte_order,
            )?;
            if let Some(ref dyn_enc) = self.dynamic_overrides.encoding {
                self.delim_encoding = dyn_enc.clone();
            }
            if props.discriminator.is_some()
                && props.discriminator_test_kind == TestKind::Pattern
            {
                self.evaluate_discriminator(term, props, Some(&term.name.local_name), builder)?;
            }
            if !props.asserts.is_empty() {
                self.evaluate_pattern_asserts(term, props, Some(&term.name.local_name), builder)?;
            }
            Ok(())
        })();
        if let Some(prev_enc) = saved_delim_enc {
            self.delim_encoding = prev_enc;
        }
        if let Some(prev_case) = saved_delim_case {
            self.delim_ignore_case = prev_case;
        }
        self.dynamic_overrides = prev_overrides;
        res
    }

    /// Evaluates an expression-kind discriminator on an error path if present (§9.5.2).
    pub(super) fn run_on_error_expr_discriminator(
        &mut self,
        term: &SemanticTerm,
        props: &ResolvedProperties,
        elem_name: Option<&str>,
        orig_err: &DFDLError,
        builder: &InfosetBuilder,
    ) -> DFDLResult<()> {
        if !orig_err.is_fatal()
            && props.discriminator.is_some()
            && props.discriminator_test_kind != TestKind::Pattern
        {
            if let Err(disc_err) = self.evaluate_discriminator(term, props, elem_name, builder) {
                if disc_err.is_fatal() {
                    return Err(disc_err);
                }
            }
        }
        Ok(())
    }

    /// Executes `occursStopValue`, `dfdl:setVariable`, expression `dfdl:discriminator`, and
    /// expression `dfdl:assert` statements after an element occurrence (or nil) succeeds (§9.5, §16.1).
    pub(super) fn run_post_occurrence_statements(
        &mut self,
        term: &SemanticTerm,
        props: &ResolvedProperties,
        builder: &mut InfosetBuilder,
        state: &mut OccurrenceFrameState,
    ) -> DFDLResult<()> {
        let matched_stop_value = &mut state.matched_stop_value;
        let check_stop_value = state.check_stop_value;
        if check_stop_value {
            if let Some(raw_stop) = props.occurs_stop_value() {
                if builder.last_child_element().is_some_and(|last| {
                    crate::kernel::parser::element::stop_value_matches(
                        raw_stop,
                        last,
                        term.simple_type(),
                        props,
                    )
                }) {
                    *matched_stop_value = true;
                    return Ok(());
                }
            }
        }
        if !props.set_variables_compiled.is_empty() {
            if let Err(sv_err) =
                self.execute_set_variables(term, builder, Some(&term.name.local_name))
            {
                if !sv_err.is_fatal()
                    && props.discriminator.is_some()
                    && props.discriminator_test_kind != TestKind::Pattern
                {
                    if let Err(disc_err) = self.evaluate_discriminator(
                        term,
                        props,
                        Some(&term.name.local_name),
                        builder,
                    ) {
                        if disc_err.is_fatal() {
                            return Err(disc_err);
                        }
                    }
                }
                return Err(sv_err);
            }
        }
        // DFDL §9.5.1: Expression discriminators must run before expression asserts.
        if props.discriminator.is_some() && props.discriminator_test_kind != TestKind::Pattern {
            self.evaluate_discriminator(term, props, Some(&term.name.local_name), builder)?;
        }
        if !props.asserts.is_empty() {
            self.evaluate_asserts(term, props, Some(&term.name.local_name), builder)?;
        }
        Ok(())
    }
}
