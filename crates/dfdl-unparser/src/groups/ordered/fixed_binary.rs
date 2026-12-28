//! Fused fixed-binary ordered sequence unparsing fast path (read-only cursor adapter over
//! `dfdl_kernel::shared::fixed_binary::exec_fixed_binary_unparse`).

use dfdl_core::error::DFDLResult;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::InfosetNode;
use dfdl_core::infoset::{
    ArenaElementState, ArenaNodeId, ArenaValue, DfdlSimpleType, DfdlValue, InfosetArena,
    InfosetNodeRef, ARENA_NONE,
};
use dfdl_kernel::shared::binary_scalar::{extract_bcd_parts_arena, extract_binary_int_raw_u64};
use dfdl_kernel::shared::fixed_binary::{
    exec_fixed_binary_unparse, signed_int_fits_bits, unsigned_int_fits_bits,
    FixedBinaryUnparseCursor, FixedUnparseValue,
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
        &mut self,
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

/// Zero-copy sequential cursor over direct children of an [`InfosetArena`] node.
struct ArenaUnparseCursor<'c> {
    arena: &'c InfosetArena,
    parent_id: ArenaNodeId,
    start_cursor: usize,
    /// `true` when `arena` is bound to the active schema's non-zero `schema_uid`,
    /// enabling O(1) `ArenaNameId(step.term_id.0)` matching without QName comparison.
    schema_bound: bool,
    /// Plain register-friendly sequential cursor `(cur_idx, cur_raw)` (no `Cell` indirection).
    cur_idx: usize,
    cur_raw: u32,
}

impl<'c> ArenaUnparseCursor<'c> {
    #[inline]
    fn new(
        arena: &'c InfosetArena,
        parent_id: ArenaNodeId,
        start_cursor: usize,
        schema_bound: bool,
    ) -> Self {
        Self {
            arena,
            parent_id,
            start_cursor,
            schema_bound,
            cur_idx: usize::MAX,
            cur_raw: ARENA_NONE,
        }
    }

    #[inline]
    fn child_node_at(&mut self, offset: usize) -> Option<&'c dfdl_core::infoset::ArenaNode> {
        let target_idx = self.start_cursor.checked_add(offset)?;
        if self.cur_raw != ARENA_NONE {
            if target_idx == self.cur_idx {
                return self.arena.node(ArenaNodeId(self.cur_raw));
            }
            if target_idx == self.cur_idx.saturating_add(1) {
                let next_raw = self.arena.node(ArenaNodeId(self.cur_raw))?.next_sibling;
                if next_raw == ARENA_NONE {
                    return None;
                }
                self.cur_idx = target_idx;
                self.cur_raw = next_raw;
                return self.arena.node(ArenaNodeId(next_raw));
            }
        }
        let mut cur = self.arena.node(self.parent_id)?.first_child;
        let mut pos = 0usize;
        while pos < target_idx && cur != ARENA_NONE {
            cur = self.arena.node(ArenaNodeId(cur))?.next_sibling;
            pos = pos.saturating_add(1);
        }
        if cur == ARENA_NONE {
            return None;
        }
        self.cur_idx = target_idx;
        self.cur_raw = cur;
        self.arena.node(ArenaNodeId(cur))
    }
}

impl FixedBinaryUnparseCursor for ArenaUnparseCursor<'_> {
    #[inline]
    fn read_fallback_at(
        &mut self,
        offset: usize,
        step: &FixedBinaryFieldStep,
    ) -> Option<FixedUnparseValue<'_>> {
        let node = self.child_node_at(offset)?;
        if node.child_count != 0 {
            return None;
        }
        let name_ok = if self.schema_bound {
            node.name_id.0 == step.term_id.0
        } else {
            self.arena.node_name(node).is_some_and(|n| n == &step.name)
        };
        if !name_ok {
            return None;
        }
        let ArenaElementState::Value(ref val) = node.state else {
            return None;
        };
        map_arena_value_if_fits(&step.codec, val, self.arena.bytes_slab())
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
        // Precomputed at SIR lowering time: every BCD calendar step has a compiled layout
        // and fits the active buffered/unbuffered unparse path.
        if !fb.all_bcd_unparse_ready {
            self.core.fused_telemetry.record_fallback();
            return Ok(false);
        }
        let res = match eval_ctx.parent_elem {
            InfosetNodeRef::Tree(parent) => {
                let Some(children) = parent.children.get(self.child_cursor..) else {
                    self.core.fused_telemetry.record_fallback();
                    return Ok(false);
                };
                let mut cursor = TreeUnparseCursor { children };
                exec_fixed_binary_unparse(self.core.schema, self.writer, fb, &mut cursor)?
            }
            InfosetNodeRef::Arena { arena, id } => {
                let uid = self.core.schema.schema_uid();
                let schema_bound = uid != 0 && arena.schema_uid() == uid;
                let mut cursor =
                    ArenaUnparseCursor::new(arena, id, self.child_cursor, schema_bound);
                exec_fixed_binary_unparse(self.core.schema, self.writer, fb, &mut cursor)?
            }
        };
        match res {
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

/// Validates an [`ArenaValue`] against `codec` and maps it into a borrowed [`FixedUnparseValue`].
#[inline]
fn map_arena_value_if_fits<'v>(
    codec: &FixedBinaryScalarCodec,
    val: &ArenaValue,
    bytes_slab: &'v [u8],
) -> Option<FixedUnparseValue<'v>> {
    match *codec {
        FixedBinaryScalarCodec::Int {
            simple_type, bits, ..
        } => {
            let raw_opt = match (simple_type, *val) {
                (DfdlSimpleType::Byte, ArenaValue::Byte(v)) => {
                    signed_int_fits_bits(i128::from(v), bits).then_some(u64::from(v as u8))
                }
                (DfdlSimpleType::Short, ArenaValue::Short(v)) => {
                    signed_int_fits_bits(i128::from(v), bits).then_some(u64::from(v as u16))
                }
                (DfdlSimpleType::Int, ArenaValue::Int(v)) => {
                    signed_int_fits_bits(i128::from(v), bits).then_some(u64::from(v as u32))
                }
                (DfdlSimpleType::Long, ArenaValue::Long(v)) => {
                    signed_int_fits_bits(i128::from(v), bits).then_some(v as u64)
                }
                (DfdlSimpleType::UnsignedByte, ArenaValue::UnsignedByte(v)) => {
                    unsigned_int_fits_bits(u64::from(v), bits).then_some(u64::from(v))
                }
                (DfdlSimpleType::UnsignedShort, ArenaValue::UnsignedShort(v)) => {
                    unsigned_int_fits_bits(u64::from(v), bits).then_some(u64::from(v))
                }
                (DfdlSimpleType::UnsignedInt, ArenaValue::UnsignedInt(v)) => {
                    unsigned_int_fits_bits(u64::from(v), bits).then_some(u64::from(v))
                }
                (DfdlSimpleType::UnsignedLong, ArenaValue::UnsignedLong(v)) => {
                    unsigned_int_fits_bits(v, bits).then_some(v)
                }
                _ => None,
            };
            raw_opt.map(FixedUnparseValue::Int)
        }
        FixedBinaryScalarCodec::Float32 { .. } => match *val {
            ArenaValue::Float(f) => Some(FixedUnparseValue::Float(f)),
            _ => None,
        },
        FixedBinaryScalarCodec::Float64 { .. } => match *val {
            ArenaValue::Double(d) => Some(FixedUnparseValue::Double(d)),
            _ => None,
        },
        FixedBinaryScalarCodec::Bool { .. } => match *val {
            ArenaValue::Boolean(b) => Some(FixedUnparseValue::Bool(b)),
            _ => None,
        },
        FixedBinaryScalarCodec::FixedAsciiString {
            byte_len,
            pad_byte,
            justification,
            ..
        } => match *val {
            ArenaValue::String(span) => {
                let start = span.offset as usize;
                let end = start.checked_add(span.len as usize)?;
                let s = core::str::from_utf8(bytes_slab.get(start..end)?).ok()?;
                let len = usize::try_from(byte_len).ok()?;
                (s.is_ascii()
                    && (s.len() == len
                        || (pad_byte.is_some()
                            && justification != TextJustification::None
                            && s.len() < len)))
                    .then_some(FixedUnparseValue::Str(s))
            }
            _ => None,
        },
        FixedBinaryScalarCodec::BinaryBcdCalendar { simple_type, .. } => {
            extract_bcd_parts_arena(simple_type, val, bytes_slab).map(FixedUnparseValue::BcdParts)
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
