//! Serialization and validation of DFDL simple and complex elements.
//!
//! Normative reference: [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131), [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158).

extern crate alloc;

mod binary;
mod nil;
mod text;
mod validation;

pub(crate) use super::measure::collect_enclosing_group_chain;

pub(crate) use binary::decimal_digits_to_twos_complement_bytes;
pub(crate) use text::{
    check_unmappable_text, convert_big_dec_to_radix, encode_pad_bytes_for_unparse,
    pad_char_for_value,
};
pub use super::measure::{measure_element_content_bits, measure_element_content_bits_with_cache};
pub(crate) use super::measure::{
    measure_element_content_bits_ex, measure_element_content_chars_ex,
};
pub(crate) use validation::validate_unparse_value;
#[cfg(test)]
pub(crate) use validation::validate_text_number_rounding;

use super::UnparserEngine;
use crate::error::DFDLResult;
use crate::infoset::value::DfdlValue;
use crate::schema::ir::{Representation, ResolvedProperties};

impl<'a> UnparserEngine<'a> {
    #[cfg(test)]
    pub(crate) fn unparse_simple_value(
        &mut self,
        val: &DfdlValue,
        props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        self.unparse_simple_value_for_type(val, props, None)
    }

    pub(crate) fn unparse_simple_value_for_type(
        &mut self,
        val: &DfdlValue,
        props: &ResolvedProperties,
        simple_type: Option<crate::infoset::DfdlSimpleType>,
    ) -> DFDLResult<()> {
        if props.length_kind == crate::schema::ir::LengthKind::Prefixed {
            let is_eff_text = super::is_effective_text_simple(val, simple_type, props);
            return self.unparse_with_prefix_length(props, is_eff_text, |sub| {
                sub.unparse_simple_payload(val, props, simple_type)
            });
        }

        self.unparse_simple_payload(val, props, simple_type)
    }

    pub(crate) fn unparse_simple_payload(
        &mut self,
        val: &DfdlValue,
        props: &ResolvedProperties,
        simple_type: Option<crate::infoset::DfdlSimpleType>,
    ) -> DFDLResult<()> {
        self.unparse_simple_payload_with_trunc(val, props, simple_type, true)
    }

    pub(crate) fn unparse_simple_payload_with_trunc(
        &mut self,
        val: &DfdlValue,
        props: &ResolvedProperties,
        simple_type: Option<crate::infoset::DfdlSimpleType>,
        allow_truncate: bool,
    ) -> DFDLResult<()> {
        if let Some(raw_bytes) = self.raw_stop_bytes_override.take() {
            let dummy = DfdlValue::String(alloc::string::String::new());
            return self.unparse_bounded_nil_bytes(
                &raw_bytes,
                &dummy,
                props.representation,
                None,
                props,
            );
        }
        if simple_type == Some(crate::infoset::DfdlSimpleType::String)
            || (simple_type.is_none() && matches!(val, DfdlValue::String(_)))
        {
            return self.unparse_text_value_for_type_with_trunc(
                val,
                props,
                simple_type,
                allow_truncate,
            );
        }
        match props.representation {
            Representation::Binary => self.unparse_binary_value_for_type(val, props, simple_type),
            Representation::Text => {
                // DFDL 1.0 §13.7: Raw binary data (xs:hexBinary or blob bytes) must always
                // be unparsed using binary byte output even if representation defaulted to text.
                if let DfdlValue::HexBinary(_) = val {
                    self.unparse_binary_value_for_type(val, props, simple_type)
                } else {
                    self.unparse_text_value_for_type_with_trunc(
                        val,
                        props,
                        simple_type,
                        allow_truncate,
                    )
                }
            }
        }
    }

    pub(crate) fn resolve_explicit_length(&mut self, props: &ResolvedProperties) -> DFDLResult<Option<usize>> {
        if props.length_kind != crate::schema::ir::LengthKind::Explicit {
            return Ok(None);
        }
        if let Some(ref prop) = props.length_prop {
            match prop {
                crate::schema::ir::DfdlProp::Constant(l) => return Ok(Some(*l)),
                crate::schema::ir::DfdlProp::Expression(expr) => {
                    let mut ctx = self.make_expr_context().with_evaluating_length_expr(true);
                    let val = crate::expr::eval_expr(&expr.ast, &mut ctx)?;
                    return crate::kernel::shared::coercion::coerce_length_expr_value(&val).map(Some);
                }
            }
        } else if let Some(l) = props.length {
            return Ok(Some(l));
        }
        Ok(None)
    }

}
