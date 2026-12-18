//! Serialization and validation of DFDL simple and complex elements.
//!
//! Normative reference: [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131), [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158).

extern crate alloc;

mod binary;
mod nil;
mod text;
mod validation;

pub(crate) use super::measure::collect_enclosing_group_chain;

pub(crate) use binary::{binary_value_fits_exact_bits, decimal_digits_to_twos_complement_bytes};
pub(crate) use text::{
    check_unmappable_text, convert_big_dec_to_radix, encode_pad_bytes_for_unparse,
    pad_char_for_value,
};
pub use super::measure::{measure_element_content_bits, measure_element_content_bits_with_cache};
pub(crate) use super::measure::{
    measure_element_content_bits_ex, measure_element_content_chars_ex,
};
pub(crate) use validation::validate_unparse_value_sir;
#[cfg(test)]
pub(crate) use validation::{validate_text_number_rounding, validate_unparse_value};

use super::UnparserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlValue;
use crate::schema::semantic::{ExprOrigin, PhysicalCodecPlan, SemanticTerm};
use crate::schema::types::{LengthKind, Representation};

impl<'a> UnparserEngine<'a> {
    /// Serializes a simple scalar element using its authoritative precomputed SIR
    /// [`PhysicalCodecPlan`] and constant bit-width metadata.
    pub(crate) fn unparse_simple_value_for_term(
        &mut self,
        term: &SemanticTerm,
        val: &DfdlValue,
        simple_type: Option<crate::infoset::DfdlSimpleType>,
    ) -> DFDLResult<()> {
        let plan_opt = match self.schema.codec_plan(term.id) {
            Some(p) => Some(match p {
                PhysicalCodecPlan::RepType { wire_plan, .. } => wire_plan.as_ref(),
                other => other,
            }),
            None => {
                if simple_type.is_some() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Internal Semantic IR invariant violation: missing PhysicalCodecPlan for simple element",
                    ));
                }
                None
            }
        };
        let exact_bits = self
            .schema
            .term_analysis(term.id)
            .and_then(crate::schema::semantic::TermAnalysis::constant_content_and_value_bits);
        self.unparse_simple_value_with_resolved_plan_and_exact(
            plan_opt,
            exact_bits,
            val,
            term,
            simple_type,
        )
    }

    /// Serializes a simple scalar element against a pre-resolved wire [`PhysicalCodecPlan`].
    pub(crate) fn unparse_simple_value_with_resolved_plan(
        &mut self,
        plan_opt: Option<&PhysicalCodecPlan>,
        val: &DfdlValue,
        term: &SemanticTerm,
        simple_type: Option<crate::infoset::DfdlSimpleType>,
    ) -> DFDLResult<()> {
        self.unparse_simple_value_with_resolved_plan_and_exact(
            plan_opt,
            None,
            val,
            term,
            simple_type,
        )
    }

    fn unparse_simple_value_with_resolved_plan_and_exact(
        &mut self,
        plan_opt: Option<&PhysicalCodecPlan>,
        exact_bits: Option<usize>,
        val: &DfdlValue,
        term: &SemanticTerm,
        simple_type: Option<crate::infoset::DfdlSimpleType>,
    ) -> DFDLResult<()> {
        if self.eff_length_kind(term) == LengthKind::Prefixed {
            let is_eff_text = plan_opt
                .filter(|_| simple_type.is_some())
                .map_or_else(
                    || super::is_effective_text_simple(val, simple_type, term),
                    |p| p.effective_representation() == Representation::Text,
                );
            return self.unparse_with_prefix_length_exact(term, is_eff_text, exact_bits, |sub| {
                sub.unparse_simple_payload_with_plan(plan_opt, val, term, simple_type, true)
            });
        }

        self.unparse_simple_payload_with_plan(plan_opt, val, term, simple_type, true)
    }

    pub(crate) fn unparse_simple_payload_with_plan(
        &mut self,
        codec_plan: Option<&PhysicalCodecPlan>,
        val: &DfdlValue,
        term: &SemanticTerm,
        simple_type: Option<crate::infoset::DfdlSimpleType>,
        allow_truncate: bool,
    ) -> DFDLResult<()> {
        if let Some(raw_bytes) = self.raw_stop_bytes_override.take() {
            let dummy = DfdlValue::String(alloc::string::String::new());
            return self.unparse_bounded_nil_bytes(
                &raw_bytes,
                &dummy,
                term.framing.representation,
                term,
                Some(false),
            );
        }
        let eff_rep = match (codec_plan, simple_type, val) {
            (Some(plan), Some(_), _) => plan.effective_representation(),
            (_, Some(crate::infoset::DfdlSimpleType::String), _) => Representation::Text,
            (_, None, DfdlValue::String(_)) => Representation::Text,
            (_, _, DfdlValue::HexBinary(_)) => Representation::Binary,
            (Some(plan), _, _) => plan.effective_representation(),
            (None, _, _) => term.framing.representation,
        };
        match eff_rep {
            Representation::Binary => {
                self.unparse_binary_value_with_plan(codec_plan, val, term, simple_type)
            }
            Representation::Text => self.unparse_text_value_for_type_with_trunc(
                val,
                term,
                simple_type,
                allow_truncate,
            ),
        }
    }

    pub(crate) fn resolve_explicit_length(&mut self, term: &SemanticTerm) -> DFDLResult<Option<usize>> {
        if self.eff_length_kind(term) != LengthKind::Explicit {
            return Ok(None);
        }
        if let Some(ast) = self.schema.term_expr_ast(term.id, ExprOrigin::Length) {
            let schema = self.schema;
            let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
            ctx.in_scope_namespaces = schema.term_origin_namespaces(term.id, ExprOrigin::Length);
            ctx = ctx.with_evaluating_length_expr(true);
            let val = crate::expr::eval_expr(ast, &mut ctx)?;
            return crate::kernel::shared::coercion::coerce_length_expr_value(&val).map(Some);
        }
        Ok(self.eff_explicit_length_const(term))
    }

}
