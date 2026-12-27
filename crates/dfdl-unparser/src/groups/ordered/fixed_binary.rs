//! Fused fixed-binary ordered sequence unparsing fast path (read-only cursor adapter over
//! `dfdl_kernel::shared::fixed_binary::exec_fixed_binary_unparse`).

use dfdl_core::error::DFDLResult;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::InfosetNode;
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
use dfdl_kernel::shared::binary_scalar::extract_binary_int_raw_u64;
use dfdl_kernel::shared::fixed_binary::{
    exec_fixed_binary_unparse, signed_int_fits_bits, unsigned_int_fits_bits,
    FixedBinaryUnparseCursor, FixedBinaryUnparseMode, FixedUnparseValue,
};
use dfdl_sir::semantic::{FixedBinaryFieldStep, FixedBinaryScalarCodec};
use dfdl_sir::types::TextJustification;

use super::super::SequenceUnparseArgs;
use crate::UnparserEngine;

struct TreeUnparseCursor<'c> {
    children: &'c [InfosetNode],
}

impl FixedBinaryUnparseCursor for TreeUnparseCursor<'_> {
    #[inline]
    fn read_fallback_at(
        &self,
        offset: usize,
        step: &FixedBinaryFieldStep,
    ) -> Option<FixedUnparseValue<'_>> {
        let Some(InfosetNode::Element(ch)) = self.children.get(offset) else {
            return None;
        };
        if ch.name != step.name || !ch.children.is_empty() {
            return None;
        }
        let ElementState::Value(ref val) = ch.state else {
            return None;
        };
        map_tree_value_if_fits(&step.codec, val)
    }
}

impl<'a> UnparserEngine<'a> {
    /// Executes the fused Phase B fixed-binary sequence unparser when eligible and all child
    /// infoset values match the compiled steps cleanly.
    pub(super) fn try_unparse_fixed_binary_sequence(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        total_element_count: &mut usize,
    ) -> DFDLResult<bool> {
        if self.core.fused_telemetry.force_general_exec {
            self.core.fused_telemetry.record_fallback();
            return Ok(false);
        }
        let Some(fb) = self
            .core
            .schema
            .sequence_plan(eval_ctx.term.id)
            .and_then(|sp| sp.fixed_binary.as_ref())
        else {
            self.core.fused_telemetry.record_fallback();
            return Ok(false);
        };
        if self.core.schema.needs_unparsed_start_bits()
            || (self.core.validation_mode != dfdl_core::kernel::ValidationMode::Off
                && fb.any_step_has_facets)
        {
            self.core.fused_telemetry.record_fallback();
            return Ok(false);
        }
        // `calendarCheckPolicy` (`Strict` vs `Lax`) is parse-only; unparsing works for any
        // compiled `bcd_layout` (requiring `byte_len <= 8` on the unbuffered fallback path).
        let needs_unbuffered_bcd = !fb.all_byte_aligned || fb.total_bits / 8 > 256;
        let unsupported_bcd = fb.steps.iter().any(|s| match s.codec {
            FixedBinaryScalarCodec::BinaryBcdCalendar {
                calendar_id,
                byte_len,
                ..
            } => {
                self.core
                    .schema
                    .calendar(calendar_id)
                    .and_then(|c| c.bcd_layout.as_ref())
                    .is_none()
                    || (needs_unbuffered_bcd && byte_len > 8)
            }
            _ => false,
        });
        if unsupported_bcd {
            self.core.fused_telemetry.record_fallback();
            return Ok(false);
        }
        let Some(children) = eval_ctx.parent_elem.children.get(self.child_cursor..) else {
            self.core.fused_telemetry.record_fallback();
            return Ok(false);
        };
        let mut cursor = TreeUnparseCursor { children };
        match exec_fixed_binary_unparse(
            self.core.schema,
            self.writer,
            fb,
            FixedBinaryUnparseMode::Fallback,
            false,
            &mut cursor,
        )? {
            Some(written) => {
                self.core.fused_telemetry.record_hit();
                self.child_cursor = self.child_cursor.saturating_add(written);
                *total_element_count = total_element_count.saturating_add(written);
                Ok(true)
            }
            None => {
                self.core.fused_telemetry.record_fallback();
                Ok(false)
            }
        }
    }
}

/// Validates `val` against `codec` and maps it into a borrowed [`FixedUnparseValue`].
#[inline]
fn map_tree_value_if_fits<'v>(
    codec: &FixedBinaryScalarCodec,
    val: &'v DfdlValue,
) -> Option<FixedUnparseValue<'v>> {
    match *codec {
        FixedBinaryScalarCodec::Int {
            simple_type, bits, ..
        } => {
            let fits = match (simple_type, val) {
                (DfdlSimpleType::Byte, DfdlValue::Byte(v)) => {
                    signed_int_fits_bits(i128::from(*v), bits)
                }
                (DfdlSimpleType::Short, DfdlValue::Short(v)) => {
                    signed_int_fits_bits(i128::from(*v), bits)
                }
                (DfdlSimpleType::Int, DfdlValue::Int(v)) => {
                    signed_int_fits_bits(i128::from(*v), bits)
                }
                (DfdlSimpleType::Long, DfdlValue::Long(v)) => {
                    signed_int_fits_bits(i128::from(*v), bits)
                }
                (DfdlSimpleType::UnsignedByte, DfdlValue::UnsignedByte(v)) => {
                    unsigned_int_fits_bits(u64::from(*v), bits)
                }
                (DfdlSimpleType::UnsignedShort, DfdlValue::UnsignedShort(v)) => {
                    unsigned_int_fits_bits(u64::from(*v), bits)
                }
                (DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedInt(v)) => {
                    unsigned_int_fits_bits(u64::from(*v), bits)
                }
                (DfdlSimpleType::UnsignedLong, DfdlValue::UnsignedLong(v)) => {
                    unsigned_int_fits_bits(*v, bits)
                }
                _ => false,
            };
            fits.then(|| FixedUnparseValue::Int(extract_binary_int_raw_u64(val).unwrap_or(0)))
        }
        FixedBinaryScalarCodec::Float32 { .. } => match val {
            DfdlValue::Float(f) => Some(FixedUnparseValue::Float(*f)),
            _ => None,
        },
        FixedBinaryScalarCodec::Float64 { .. } => match val {
            DfdlValue::Double(d) => Some(FixedUnparseValue::Double(*d)),
            _ => None,
        },
        FixedBinaryScalarCodec::Bool { .. } => match val {
            DfdlValue::Boolean(b) => Some(FixedUnparseValue::Bool(*b)),
            _ => None,
        },
        FixedBinaryScalarCodec::FixedAsciiString {
            byte_len,
            pad_byte,
            justification,
            ..
        } => match val {
            DfdlValue::String(s)
                if s.is_ascii()
                    && usize::try_from(byte_len).ok().is_some_and(|len| {
                        s.len() == len
                            || (pad_byte.is_some()
                                && justification != TextJustification::None
                                && s.len() < len)
                    }) =>
            {
                Some(FixedUnparseValue::Str(s))
            }
            _ => None,
        },
        FixedBinaryScalarCodec::BinaryBcdCalendar { simple_type, .. } => matches!(
            (simple_type, val),
            (DfdlSimpleType::DateTime, DfdlValue::DateTime(_))
                | (DfdlSimpleType::Date, DfdlValue::Date(_))
                | (DfdlSimpleType::Time, DfdlValue::Time(_))
        )
        .then_some(FixedUnparseValue::TreeCalendar(val)),
    }
}
