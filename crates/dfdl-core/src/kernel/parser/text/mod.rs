//! Text parsing and character decoding logic for the DFDL parser engine.
//!
//! Normative reference: [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160), [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163), [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165).

mod delim_scan;
mod escape;
mod parse_scalar;
mod read_payload;
mod zoned;

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::DFDLResult;
use crate::infoset::{DfdlSimpleType, DfdlValue, InfosetBuilder};
use crate::schema::semantic::{SemanticSchema, SemanticTerm};

use super::ParserEngine;

/// Selects the effective text pad character property for `simple_type` (DFDL §13.2).
#[inline]
pub(super) fn pad_char_for_type<'s>(
    simple_type: DfdlSimpleType,
    schema: &'s SemanticSchema,
    term: &SemanticTerm,
) -> &'s str {
    let tf = term.text_format(schema);
    let fallback = tf.map_or(" ", |t| t.text_pad_char.as_str());
    if simple_type.is_numeric() {
        tf.and_then(|t| t.text_number_pad_character.as_deref())
            .unwrap_or(fallback)
    } else if matches!(
        simple_type,
        DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
    ) {
        term.calendar_plan(schema)
            .and_then(|c| c.text_calendar_pad_character.as_deref())
            .unwrap_or(fallback)
    } else if simple_type == DfdlSimpleType::Boolean {
        tf.and_then(|t| t.text_boolean_pad_character.as_deref())
            .unwrap_or(fallback)
    } else {
        fallback
    }
}

impl<'a> ParserEngine<'a> {
    /// Parses a text scalar value using the precomputed [`PhysicalCodecPlan`](crate::schema::semantic::PhysicalCodecPlan).
    pub(crate) fn parse_text_value_with_plan(
        &mut self,
        plan: &crate::schema::semantic::PhysicalCodecPlan,
        simple_type: DfdlSimpleType,
        term: &SemanticTerm,
        dynamic_len: Option<usize>,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<DfdlValue> {
        let (raw_val_string, bytes, already_trimmed): (String, Vec<u8>, bool) =
            self.read_text_payload(simple_type, term, dynamic_len, builder, elem_name)?;
        self.decode_text_scalar_value_with_plan(
            plan,
            simple_type,
            term,
            parse_scalar::TextScalarPayload {
                raw_val_string,
                bytes,
                already_trimmed,
            },
            builder,
            elem_name,
        )
    }
}
