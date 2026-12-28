//! Flat `DirectFramePlan` execution into a reusable `InfosetArena`, with direct fallback
//! to [`ParserEngine`] (`ArenaSink` / `InfosetBuilder`).
//!
//! # Architecture Role
//!
//! All DFDL 1.0 runtime parsing semantics live in **one** general engine ([`ParserEngine`]).
//! This module contains only the thin, zero-allocation flat executor for pre-compiled
//! [`DirectFramePlan`] schemas (byte-aligned MSB-first fixed records, `dfdlx:lookAhead(0, 8)`
//! choices, structured branches with nested implicit containers and `occursCount="{ ../<local> }"`,
//! and repeated-frame wrappers guarded solely by `<dfdl:discriminator testKind="pattern" testPattern="."/>`).
//!
//! Whenever a schema has no [`DirectFramePlan`], validation or dynamic overrides are active,
//! limits are tight, or wire data fails decoding, execution rolls back cleanly and delegates
//! straight to [`ParserEngine`] (`parse_into_sink(arena)` for expression-free schemas, or
//! `parse_document_with_diagnostics()` + `arena.ingest_document` otherwise).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing Overview)
//! - [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104) (Leftover Data Check)
//! - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Validation)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment)
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (Choice Dispatch Key)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCount`)

extern crate alloc;
use alloc::vec::Vec;

use super::{check_eof_leftover, ParserEngine};
use crate::ValidationMode;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::{ArenaNameId, ArenaNodeId, ArenaValue, BinaryTime, InfosetArena};
use dfdl_core::io::bitstream::BitReader;
use dfdl_core::io::traits::{BitOrder, ByteOrder, ByteSource};
use dfdl_core::limits::ResourceLimits;
use dfdl_kernel::shared::binary_scalar::{
    arena_value_to_usize, decode_aligned_raw_u64,
    decode_bcd_layout_arena_strict_with_reference_year, decode_binary_boolean_bits,
    trim_fixed_ascii_slice,
};
use dfdl_sir::semantic::{
    AlignedFieldKind, DirectBranchBody, DirectBranchPlan, DirectFramePlan, DirectFrameRepeat,
    FrameOp, SemanticSchema, FRAME_BRANCH_FALLBACK, MAX_FRAME_CONTAINER_DEPTH,
    MAX_FRAME_COUNT_REGS,
};
use dfdl_sir::types::NodeId;

/// Returns `true` when `schema` was statically precomputed as eligible for direct-arena
/// compilation during lowering.
#[cfg(test)]
#[inline]
#[must_use]
pub(crate) const fn schema_supports_direct_arena(schema: &SemanticSchema) -> bool {
    schema.capabilities().supports_direct_arena_parse()
}

/// Parses an entire input bitstream into a reusable [`InfosetArena`] without constructing a
/// full [`ParserEngine`] when the schema has a pre-compiled [`DirectFramePlan`].
///
/// Resets `arena` in-place (retaining allocated node and byte-slab capacity) so steady-state
/// iterations perform zero heap allocations. Ineligible schemas, non-default preconditions, or
/// malformed wire inputs delegate transparently to [`ParserEngine::parse_into_arena_checked`].
pub fn parse_into_arena<B: ByteSource, S: AsRef<SemanticSchema> + ?Sized>(
    schema: &S,
    reader: &mut BitReader<B>,
    arena: &mut InfosetArena,
) -> DFDLResult<()> {
    parse_into_arena_with_reference_year(schema, reader, arena, None)
}

/// Like [`parse_into_arena`], propagating an explicit deterministic `reference_year` for
/// DFDL 1.0 §13.11 `dfdl:calendarCenturyStart` two-digit year resolution (`AUD-10`).
pub fn parse_into_arena_with_reference_year<B: ByteSource, S: AsRef<SemanticSchema> + ?Sized>(
    schema: &S,
    reader: &mut BitReader<B>,
    arena: &mut InfosetArena,
    reference_year: Option<i32>,
) -> DFDLResult<()> {
    let schema = schema.as_ref();
    let root_id = schema.root_element_id();

    if reference_year.is_none()
        && reader.is_byte_aligned()
        && reader.bit_order() == BitOrder::MostSignificantBitFirst
        && schema.schema_uid() != 0
    {
        if let Some(plan) = schema.direct_frame_plan() {
            arena.reset();
            arena.bind_schema_names(schema.schema_uid(), schema.term_slot_count(), |i| {
                schema.term_qname(i)
            })?;
            let limits = ResourceLimits::default();
            let mut hits = 0usize;
            if try_parse_direct_frame_plan(schema, plan, reader, arena, &limits, &mut hits)? {
                if reader.available_bits() == 0 {
                    return Ok(());
                }
                return check_eof_leftover(schema, reader, root_id);
            }
        }
    }

    let mut engine = ParserEngine::new(schema, reader);
    if let Some(y) = reference_year {
        engine.set_reference_year(Some(y));
    }
    engine.parse_into_arena_checked(arena)
}

impl<'a> ParserEngine<'a> {
    /// Parses the entire input stream into a reusable [`InfosetArena`], returning validation
    /// diagnostics.
    ///
    /// Executes the flat [`DirectFramePlan`] fast path when validation is `Off`, no dynamic
    /// overrides are active, and preconditions match. Otherwise delegates directly to
    /// `self.parse_into_sink(arena)` (`ArenaSink`, zero `InfosetDocument` allocation) for
    /// expression-free schemas, or `parse_document_with_diagnostics` + `ingest_document`.
    pub fn parse_into_arena(&mut self, arena: &mut InfosetArena) -> DFDLResult<Vec<DFDLError>> {
        arena.reset();
        self.core.diagnostics.errors.clear();
        self.core.diagnostics.errors_dropped = 0;

        let root_id = self.core.schema.root_element_id();
        let has_calendar_overrides = self.dynamic_overrides.calendar_language.is_some()
            || self.dynamic_overrides.calendar_time_zone.is_some();

        // Fast path: 1-pass flat `DirectFramePlan` execution (`ValidationMode::Off` only).
        if !self.core.fused_telemetry.force_general_exec
            && self.core.validation_mode == ValidationMode::Off
            && !has_calendar_overrides
            && self.options.reference_year.is_none()
            && self.reader.is_byte_aligned()
            && self.reader.bit_order() == BitOrder::MostSignificantBitFirst
            && self.core.schema.schema_uid() != 0
        {
            if let Some(plan) = self.core.schema.direct_frame_plan() {
                arena.bind_schema_names(
                    self.core.schema.schema_uid(),
                    self.core.schema.term_slot_count(),
                    |i| self.core.schema.term_qname(i),
                )?;
                let saved_arena_limits = arena.limits();
                if self.core.limits.max_infoset_nodes < saved_arena_limits.max_infoset_nodes {
                    let mut eff_limits = saved_arena_limits;
                    eff_limits.max_infoset_nodes = self.core.limits.max_infoset_nodes;
                    arena.set_limits(eff_limits);
                }
                let fast_res = try_parse_direct_frame_plan(
                    self.core.schema,
                    plan,
                    self.reader,
                    arena,
                    &self.core.limits,
                    &mut self.core.fused_telemetry.hits,
                );
                arena.set_limits(saved_arena_limits);
                if fast_res? {
                    return self.finish_document_parse(root_id);
                }
                arena.reset();
            }
        }

        // General engine fallback: stream directly into `ArenaSink` when expression-free.
        if !super::schema_needs_tree_builder_for_sink(self.core.schema) {
            let saved_arena_limits = arena.limits();
            if self.core.limits.max_infoset_nodes < saved_arena_limits.max_infoset_nodes {
                let mut eff_limits = saved_arena_limits;
                eff_limits.max_infoset_nodes = self.core.limits.max_infoset_nodes;
                arena.set_limits(eff_limits);
            }
            let res = self.parse_into_sink(arena);
            arena.set_limits(saved_arena_limits);
            return res;
        }

        // Schemas using XPath expressions or `occursStopValue` execute via `InfosetBuilder`.
        let (doc, errs) = self.parse_document_with_diagnostics()?;
        arena.ingest_document(&doc)?;
        Ok(errs)
    }

    /// Parses into a reusable [`InfosetArena`] and promotes the first validation diagnostic
    /// to `Err` when `validation_mode != ValidationMode::Off`.
    pub fn parse_into_arena_checked(&mut self, arena: &mut InfosetArena) -> DFDLResult<()> {
        let errs = self.parse_into_arena(arena)?;
        if self.core.validation_mode != ValidationMode::Off {
            if let Some(first) = errs.into_iter().next() {
                return Err(first);
            }
        }
        Ok(())
    }
}

/// Checks whether `count` satisfies both `limits.max_array_occurrences` and schema `maxOccursBounds`.
#[inline]
fn array_bounds_ok(schema: &SemanticSchema, limits: &ResourceLimits, count: usize) -> bool {
    count <= limits.max_array_occurrences && schema.max_occurs_bounds().is_none_or(|b| count <= b)
}

/// Attempts 1-pass flat [`DirectFramePlan`] execution into `arena`.
///
/// Returns `Ok(true)` when the root element completed cleanly, or `Ok(false)` (leaving
/// `reader` and `arena` rolled back cleanly) so [`ParserEngine`] handles canonical diagnostics,
/// limits, or unsupported edge cases.
#[inline]
fn try_parse_direct_frame_plan<B: ByteSource + ?Sized>(
    schema: &SemanticSchema,
    plan: &DirectFramePlan,
    reader: &mut BitReader<B>,
    arena: &mut InfosetArena,
    limits: &ResourceLimits,
    fused_hits: &mut usize,
) -> DFDLResult<bool> {
    if let Some(repeat) = plan.frame_repeat {
        return exec_direct_repeated_frames(
            schema, plan, repeat, reader, arena, limits, fused_hits,
        );
    }

    // Topologies 1 & 2: single frame directly at root.
    let branch = if plan.byte_lut.is_none() {
        plan.branches.first()
    } else {
        reader
            .peek_bytes(1)
            .and_then(|b| b.first().copied())
            .and_then(|tag| {
                let slot = plan.lookup_branch_slot(tag);
                if slot >= FRAME_BRANCH_FALLBACK {
                    None
                } else {
                    plan.branches.get(usize::from(slot))
                }
            })
    };
    let Some(branch) = branch else {
        return Ok(false);
    };

    let base_depth = if plan.choice_term_id.is_some() {
        3usize
    } else {
        2usize
    };
    let req_depth = base_depth.saturating_add(usize::from(branch.extra_nesting_depth()));
    if limits.max_nesting_depth < req_depth {
        return Ok(false);
    }
    let max_rep = usize::from(branch.max_repeat_count());
    if max_rep > 1 && !array_bounds_ok(schema, limits, max_rep) {
        return Ok(false);
    }

    let wire = if let Some(fb) = plan.frame_bytes {
        reader.peek_bytes(fb).filter(|w| w.len() == fb)
    } else if let Some(wb) = plan.branch_wire_bytes(branch) {
        reader.peek_bytes(wb).filter(|w| w.len() == wb)
    } else {
        let avail = reader.available_bits() / 8;
        reader.peek_bytes(avail).filter(|w| w.len() == avail)
    };
    let Some(wire) = wire else {
        return Ok(false);
    };

    let base_bit = reader.position().0;
    let cp = arena.checkpoint();
    let Some(consumed_bytes) =
        parse_direct_branch_into_arena(schema, plan, branch, wire, base_bit, arena, limits)?
    else {
        arena.rollback(cp);
        return Ok(false);
    };

    reader.skip_bits(consumed_bytes.saturating_mul(8))?;
    *fused_hits = fused_hits.saturating_add(1);
    Ok(true)
}

/// Executes Topology 3 repeated-frame wrapper plans (`fakeTDLFile`) in a flat 1-pass loop.
///
/// Rolls back both `reader` and `arena` on any uncompiled branch, decode error, non-ASCII or
/// line-terminator `.` boundary, or limit breach so [`ParserEngine`] emits canonical errors.
fn exec_direct_repeated_frames<B: ByteSource + ?Sized>(
    schema: &SemanticSchema,
    plan: &DirectFramePlan,
    repeat: DirectFrameRepeat,
    reader: &mut BitReader<B>,
    arena: &mut InfosetArena,
    limits: &ResourceLimits,
    fused_hits: &mut usize,
) -> DFDLResult<bool> {
    if !plan.all_branches_covered {
        return Ok(false);
    }
    let Some(frame_bytes) = plan.frame_bytes else {
        return Ok(false);
    };
    let base_depth = if plan.choice_term_id.is_some() {
        4usize
    } else {
        3usize
    };
    if reader.available_bits() < 8 || limits.max_nesting_depth < base_depth {
        return Ok(false);
    }

    let max_iters = repeat.max_occurs.unwrap_or(usize::MAX);
    let file_start_bit = reader.position().0;
    let reader_cp = reader.checkpoint();
    let arena_cp = arena.checkpoint();
    let prev_hits = *fused_hits;

    let root_name_id = ArenaNameId(plan.root_term_id.0);
    let root_id = arena.start_element_id(root_name_id, false, None)?;
    let mut parsed_count: usize = 0;

    while parsed_count < max_iters && reader.available_bits() >= 8 {
        let Some(first_byte) = reader.peek_bytes(1).and_then(|s| s.first().copied()) else {
            reader.rollback(reader_cp)?;
            arena.rollback(arena_cp);
            *fused_hits = prev_hits;
            return Ok(false);
        };
        // Delegate non-ASCII UTF-8 and line-terminator `.` checks to `ParserEngine`.
        if first_byte >= 0x80 || first_byte == b'\n' || first_byte == b'\r' {
            reader.rollback(reader_cp)?;
            arena.rollback(arena_cp);
            *fused_hits = prev_hits;
            return Ok(false);
        }
        if !array_bounds_ok(schema, limits, parsed_count.saturating_add(1)) {
            reader.rollback(reader_cp)?;
            arena.rollback(arena_cp);
            *fused_hits = prev_hits;
            return Ok(false);
        }

        let slot = if plan.byte_lut.is_some() {
            plan.lookup_branch_slot(first_byte)
        } else {
            0
        };
        let branch = if slot < FRAME_BRANCH_FALLBACK {
            plan.branches.get(usize::from(slot))
        } else {
            None
        };
        let Some(branch) = branch else {
            reader.rollback(reader_cp)?;
            arena.rollback(arena_cp);
            *fused_hits = prev_hits;
            return Ok(false);
        };
        let req_depth = base_depth.saturating_add(usize::from(branch.extra_nesting_depth()));
        let max_rep = usize::from(branch.max_repeat_count());
        if limits.max_nesting_depth < req_depth
            || (max_rep > 1 && !array_bounds_ok(schema, limits, max_rep))
        {
            reader.rollback(reader_cp)?;
            arena.rollback(arena_cp);
            *fused_hits = prev_hits;
            return Ok(false);
        }
        let Some(wire) = reader
            .peek_bytes(frame_bytes)
            .filter(|w| w.len() == frame_bytes)
        else {
            reader.rollback(reader_cp)?;
            arena.rollback(arena_cp);
            *fused_hits = prev_hits;
            return Ok(false);
        };

        let base_bit = reader.position().0;
        let Some(consumed_bytes) =
            parse_direct_branch_into_arena(schema, plan, branch, wire, base_bit, arena, limits)?
        else {
            reader.rollback(reader_cp)?;
            arena.rollback(arena_cp);
            *fused_hits = prev_hits;
            return Ok(false);
        };
        reader.skip_bits(consumed_bytes.saturating_mul(8))?;
        *fused_hits = fused_hits.saturating_add(1);
        parsed_count = parsed_count.saturating_add(1);
    }

    if parsed_count < repeat.min_occurs || (parsed_count < max_iters && reader.available_bits() > 0)
    {
        reader.rollback(reader_cp)?;
        arena.rollback(arena_cp);
        *fused_hits = prev_hits;
        return Ok(false);
    }

    arena.end_element_id(root_name_id)?;
    let end_bit = reader.position().0;
    arena.set_node_location(
        root_id,
        file_start_bit,
        end_bit.saturating_sub(file_start_bit),
    );
    Ok(true)
}

/// Decodes one packed-BCD byte into `(high_digit, low_digit)` or `None` for nibbles `0xA..=0xF`.
#[inline(always)]
const fn decode_bcd_byte(b: u8) -> Option<(u8, u8)> {
    let hi = b >> 4;
    let lo = b & 0x0F;
    if hi <= 9 && lo <= 9 {
        Some((hi, lo))
    } else {
        None
    }
}

/// Decodes one byte-aligned scalar `kind` from `slice`, interning ASCII strings via `push_ascii`.
#[inline]
fn decode_aligned_field<F>(
    schema: &SemanticSchema,
    kind: AlignedFieldKind,
    slice: &[u8],
    occ_bits: usize,
    mut push_ascii: F,
) -> DFDLResult<Option<ArenaValue>>
where
    F: FnMut(&[u8]) -> DFDLResult<dfdl_core::infoset::ArenaBytesSpan>,
{
    let val = match kind {
        AlignedFieldKind::U8 => match slice {
            [b0] => ArenaValue::UnsignedByte(*b0),
            _ => return Ok(None),
        },
        AlignedFieldKind::I8 => match slice {
            [b0] => ArenaValue::Byte(*b0 as i8),
            _ => return Ok(None),
        },
        AlignedFieldKind::U16Be => match <[u8; 2]>::try_from(slice) {
            Ok(a) => ArenaValue::UnsignedShort(u16::from_be_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::U16Le => match <[u8; 2]>::try_from(slice) {
            Ok(a) => ArenaValue::UnsignedShort(u16::from_le_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::I16Be => match <[u8; 2]>::try_from(slice) {
            Ok(a) => ArenaValue::Short(i16::from_be_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::I16Le => match <[u8; 2]>::try_from(slice) {
            Ok(a) => ArenaValue::Short(i16::from_le_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::U32Be => match <[u8; 4]>::try_from(slice) {
            Ok(a) => ArenaValue::UnsignedInt(u32::from_be_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::U32Le => match <[u8; 4]>::try_from(slice) {
            Ok(a) => ArenaValue::UnsignedInt(u32::from_le_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::I32Be => match <[u8; 4]>::try_from(slice) {
            Ok(a) => ArenaValue::Int(i32::from_be_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::I32Le => match <[u8; 4]>::try_from(slice) {
            Ok(a) => ArenaValue::Int(i32::from_le_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::U64Be => match <[u8; 8]>::try_from(slice) {
            Ok(a) => ArenaValue::UnsignedLong(u64::from_be_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::U64Le => match <[u8; 8]>::try_from(slice) {
            Ok(a) => ArenaValue::UnsignedLong(u64::from_le_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::I64Be => match <[u8; 8]>::try_from(slice) {
            Ok(a) => ArenaValue::Long(i64::from_be_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::I64Le => match <[u8; 8]>::try_from(slice) {
            Ok(a) => ArenaValue::Long(i64::from_le_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::F32Be => match <[u8; 4]>::try_from(slice) {
            Ok(a) => ArenaValue::Float(f32::from_be_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::F32Le => match <[u8; 4]>::try_from(slice) {
            Ok(a) => ArenaValue::Float(f32::from_le_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::F64Be => match <[u8; 8]>::try_from(slice) {
            Ok(a) => ArenaValue::Double(f64::from_be_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::F64Le => match <[u8; 8]>::try_from(slice) {
            Ok(a) => ArenaValue::Double(f64::from_le_bytes(a)),
            Err(_) => return Ok(None),
        },
        AlignedFieldKind::Bool1 {
            true_rep,
            false_rep,
        } => {
            let Some(&b) = slice.first() else {
                return Ok(None);
            };
            let bval = match (true_rep, false_rep) {
                (Some(t), Some(_)) if b == t => true,
                (Some(_), Some(f)) if b == f => false,
                (Some(_), Some(_)) => return Ok(None),
                (Some(t), None) => b == t,
                (None, Some(f)) => b != f,
                (None, None) => b != 0,
            };
            ArenaValue::Boolean(bval)
        }
        AlignedFieldKind::BoolWide {
            little_endian,
            true_rep,
            false_rep,
            ..
        } => {
            let bo = if little_endian {
                ByteOrder::LittleEndian
            } else {
                ByteOrder::BigEndian
            };
            let Some(raw) = decode_aligned_raw_u64(slice, bo) else {
                return Ok(None);
            };
            match decode_binary_boolean_bits(
                raw,
                occ_bits,
                ByteOrder::BigEndian,
                true_rep,
                false_rep,
            ) {
                Ok(b) => ArenaValue::Boolean(b),
                Err(_) => return Ok(None),
            }
        }
        AlignedFieldKind::AsciiFixed {
            trim_pad_byte,
            justification,
            ..
        } => {
            let trimmed = trim_fixed_ascii_slice(slice, trim_pad_byte, justification);
            if !trimmed.is_ascii() {
                return Ok(None);
            }
            ArenaValue::String(push_ascii(trimmed)?)
        }
        AlignedFieldKind::BcdTimeHms3 { is_12h } => {
            let [b0, b1, b2] = *slice else {
                return Ok(None);
            };
            let (Some((h0, h1)), Some((m0, m1)), Some((s0, s1))) = (
                decode_bcd_byte(b0),
                decode_bcd_byte(b1),
                decode_bcd_byte(b2),
            ) else {
                return Ok(None);
            };
            let hh = h0.saturating_mul(10).saturating_add(h1);
            let mm = m0.saturating_mul(10).saturating_add(m1);
            let ss = s0.saturating_mul(10).saturating_add(s1);
            let hour = if is_12h {
                if !(1..=12).contains(&hh) {
                    return Ok(None);
                }
                if hh == 12 {
                    0
                } else {
                    hh
                }
            } else {
                if hh > 23 {
                    return Ok(None);
                }
                hh
            };
            if mm > 59 || ss > 59 {
                return Ok(None);
            }
            ArenaValue::Time(BinaryTime::from_hms(hour, mm, ss))
        }
        AlignedFieldKind::BcdCalendar { calendar_id, .. } => {
            let Some(layout) = schema.calendar(calendar_id).and_then(|c| c.bcd_layout) else {
                return Ok(None);
            };
            match decode_bcd_layout_arena_strict_with_reference_year(&layout, slice, None) {
                Ok(v) => v,
                Err(_) => return Ok(None),
            }
        }
    };
    Ok(Some(val))
}

/// Parses one compiled [`DirectBranchPlan`] directly from `wire` into `arena` in a single pass.
///
/// Returns `Ok(Some(consumed_frame_bytes))` on success, or `Ok(None)` so the caller rolls back
/// `arena` and delegates canonical error reporting to [`ParserEngine`].
#[inline]
fn parse_direct_branch_into_arena(
    schema: &SemanticSchema,
    plan: &DirectFramePlan,
    branch: &DirectBranchPlan,
    wire: &[u8],
    base_bit: usize,
    arena: &mut InfosetArena,
    limits: &ResourceLimits,
) -> DFDLResult<Option<usize>> {
    let init_len = usize::from(branch.initiator.is_some());
    if let Some(expected_init) = branch.initiator {
        if wire.first().copied() != Some(expected_init) {
            return Ok(None);
        }
    }
    let Some(avail_payload) = wire.get(init_len..) else {
        return Ok(None);
    };
    let payload_base_bit = base_bit.saturating_add(init_len.saturating_mul(8));

    let frame_name_id = ArenaNameId(plan.frame_term_id.0);
    let frame_id = arena.start_element_id(frame_name_id, false, None)?;
    let branch_name_id = ArenaNameId(branch.branch_term_id.0);
    let branch_id = if plan.choice_term_id.is_some() {
        Some(arena.start_element_id(branch_name_id, false, None)?)
    } else {
        None
    };

    let payload_used = match &branch.body {
        DirectBranchBody::Fixed {
            payload_bytes,
            total_occurrences,
            fields,
            ..
        } => {
            let Some(payload) = avail_payload.get(..*payload_bytes) else {
                return Ok(None);
            };
            let mut batch = arena.begin_child_batch(*total_occurrences, false)?;
            for field in fields {
                let name_id = ArenaNameId(field.term_id.0);
                let occ_bytes = usize::from(field.byte_len);
                let occ_bits = occ_bytes.saturating_mul(8);
                let mut off = usize::from(field.payload_offset);
                for _ in 0..field.repeat_count {
                    let end = off.saturating_add(occ_bytes);
                    let Some(slice) = payload.get(off..end) else {
                        drop(batch);
                        return Ok(None);
                    };
                    let loc = Some((
                        payload_base_bit.saturating_add(off.saturating_mul(8)),
                        occ_bits,
                    ));
                    let Some(val) =
                        decode_aligned_field(schema, field.kind, slice, occ_bits, |b| {
                            batch.push_bytes(b)
                        })?
                    else {
                        drop(batch);
                        return Ok(None);
                    };
                    batch.push_simple_id(name_id, val, loc)?;
                    off = end;
                }
            }
            batch.finish();
            *payload_bytes
        }
        DirectBranchBody::Program { ops, .. } => {
            let Some(used) = exec_branch_program_parse(
                schema,
                ops,
                avail_payload,
                payload_base_bit,
                arena,
                limits,
            )?
            else {
                return Ok(None);
            };
            used
        }
    };

    if let Some(bid) = branch_id {
        arena.end_element_id(branch_name_id)?;
        arena.set_node_location(bid, payload_base_bit, payload_used.saturating_mul(8));
    }
    arena.end_element_id(frame_name_id)?;
    let frame_total_bytes = plan
        .frame_bytes
        .unwrap_or_else(|| init_len.saturating_add(payload_used));
    arena.set_node_location(frame_id, base_bit, frame_total_bytes.saturating_mul(8));
    Ok(Some(frame_total_bytes))
}

/// Executes a structured [`DirectBranchBody::Program`] bytecode slice directly into `arena`.
fn exec_branch_program_parse(
    schema: &SemanticSchema,
    ops: &[FrameOp],
    payload: &[u8],
    payload_base_bit: usize,
    arena: &mut InfosetArena,
    limits: &ResourceLimits,
) -> DFDLResult<Option<usize>> {
    let mut regs = [0usize; MAX_FRAME_COUNT_REGS];
    let mut cstack = [(ArenaNodeId(0), NodeId(0), 0usize); MAX_FRAME_CONTAINER_DEPTH];
    let mut cdepth = 0usize;
    let mut off = 0usize;

    for op in ops {
        match *op {
            FrameOp::BeginContainer { term_id } => {
                let Some(slot) = cstack.get_mut(cdepth) else {
                    return Ok(None);
                };
                let start_bit = payload_base_bit.saturating_add(off.saturating_mul(8));
                let cid = arena.start_element_id(ArenaNameId(term_id.0), false, None)?;
                *slot = (cid, term_id, start_bit);
                cdepth = cdepth.saturating_add(1);
            }
            FrameOp::EndContainer { term_id } => {
                if cdepth == 0 {
                    return Ok(None);
                }
                cdepth = cdepth.saturating_sub(1);
                let Some(&(cid, open_id, start_bit)) = cstack.get(cdepth) else {
                    return Ok(None);
                };
                if open_id != term_id {
                    return Ok(None);
                }
                arena.end_element_id(ArenaNameId(term_id.0))?;
                let end_bit = payload_base_bit.saturating_add(off.saturating_mul(8));
                arena.set_node_location(cid, start_bit, end_bit.saturating_sub(start_bit));
            }
            FrameOp::ScalarField {
                term_id,
                kind,
                repeat_count,
                byte_len,
                store_count_reg,
                ..
            } => {
                let name_id = ArenaNameId(term_id.0);
                let occ_bytes = usize::from(byte_len);
                let occ_bits = occ_bytes.saturating_mul(8);
                let mut last_val: Option<ArenaValue> = None;
                for _ in 0..repeat_count {
                    let Some(end) = off.checked_add(occ_bytes) else {
                        return Ok(None);
                    };
                    let Some(slice) = payload.get(off..end) else {
                        return Ok(None);
                    };
                    let loc = Some((
                        payload_base_bit.saturating_add(off.saturating_mul(8)),
                        occ_bits,
                    ));
                    let Some(val) = decode_aligned_field(schema, kind, slice, occ_bits, |b| {
                        arena.push_bytes(b)
                    })?
                    else {
                        return Ok(None);
                    };
                    arena.push_simple_arena_value_id(name_id, val, false, loc)?;
                    last_val = Some(val);
                    off = end;
                }
                if let Some(reg) = store_count_reg {
                    let Some(val) = last_val else {
                        return Ok(None);
                    };
                    let Some(count) = arena_value_to_usize(val) else {
                        return Ok(None);
                    };
                    let Some(rslot) = regs.get_mut(usize::from(reg)) else {
                        return Ok(None);
                    };
                    *rslot = count;
                }
            }
            FrameOp::DynRepeatField {
                term_id,
                kind,
                byte_len,
                count_reg,
                ..
            } => {
                let Some(&count) = regs.get(usize::from(count_reg)) else {
                    return Ok(None);
                };
                if count > 0 && !array_bounds_ok(schema, limits, count) {
                    return Ok(None);
                }
                let occ_bytes = usize::from(byte_len);
                let occ_bits = occ_bytes.saturating_mul(8);
                let Some(total_bytes) = count.checked_mul(occ_bytes) else {
                    return Ok(None);
                };
                let Some(end_all) = off.checked_add(total_bytes) else {
                    return Ok(None);
                };
                if end_all > payload.len() {
                    return Ok(None);
                }
                let name_id = ArenaNameId(term_id.0);
                for _ in 0..count {
                    let end = off.saturating_add(occ_bytes);
                    let Some(slice) = payload.get(off..end) else {
                        return Ok(None);
                    };
                    let loc = Some((
                        payload_base_bit.saturating_add(off.saturating_mul(8)),
                        occ_bits,
                    ));
                    let Some(val) = decode_aligned_field(schema, kind, slice, occ_bits, |b| {
                        arena.push_bytes(b)
                    })?
                    else {
                        return Ok(None);
                    };
                    arena.push_simple_arena_value_id(name_id, val, false, loc)?;
                    off = end;
                }
            }
        }
    }
    if cdepth != 0 {
        return Ok(None);
    }
    Ok(Some(off))
}

/// Unit tests verifying flat `DirectFramePlan` parsing parity, capacity reuse,
/// `dfdlx:lookAhead` choice dispatch, `occursCount="{ ../count }"`, general-engine
/// delegation, and strict EOF/leftover error handling.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::{DfdlSimpleType, InfosetArena};
    use dfdl_core::io::{BitReader, ByteOrder, SliceByteSource};
    use dfdl_core::types::QName;
    use dfdl_hir::ir::{
        CompiledChoice, CompiledElement, CompiledSequence, CompiledType, ResolvedProperties,
        TermKind,
    };
    use dfdl_hir::SchemaBuilder;
    use dfdl_sir::types::{DfdlProp, LengthKind, LengthUnits, OccursCountKind, Representation};

    fn bin_props() -> ResolvedProperties {
        ResolvedProperties {
            representation: Representation::Binary,
            encoding: EncodingKind::Ascii,
            byte_order: ByteOrder::BigEndian,
            bit_order: BitOrder::MostSignificantBitFirst,
            length_kind: LengthKind::Implicit,
            length_units: LengthUnits::Bytes,
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        }
    }

    #[test]
    fn test_direct_arena_pad_entity_r00() {
        use dfdl_sir::semantic::arena_eligibility::decode_single_ascii_pad_byte;
        assert_eq!(decode_single_ascii_pad_byte("%#r00;"), Some(0));
        assert_eq!(decode_single_ascii_pad_byte("%SP;"), Some(b' '));
        assert_eq!(decode_single_ascii_pad_byte(" "), Some(b' '));
        assert_eq!(decode_single_ascii_pad_byte("%#r80;"), None);
    }

    #[test]
    fn test_direct_arena_parse_fixed_binary_parity_and_reuse() {
        let mut sb = SchemaBuilder::new();
        let props = bin_props();
        let elem_v = sb
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 4,
                    max_occurs: Some(4),
                    is_nillable: false,
                    default_value: None,
                }),
                props.clone(),
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![elem_v],
                }),
                props.clone(),
            )
            .unwrap();
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        assert!(schema_supports_direct_arena(&schema));
        assert!(schema.direct_frame_plan().is_some());

        let data: [u8; 16] = [0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4];
        let mut r1 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let expected = ParserEngine::new(&schema, &mut r1)
            .parse_document()
            .unwrap();

        let mut arena = InfosetArena::with_capacity(16, 64);
        let mut r2 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&schema, &mut r2)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        assert_eq!(arena.to_document().unwrap(), expected);

        let cap_nodes = arena.nodes_capacity();
        let cap_bytes = arena.bytes_capacity();
        let mut r3 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&schema, &mut r3)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        assert_eq!(arena.nodes_capacity(), cap_nodes);
        assert_eq!(arena.bytes_capacity(), cap_bytes);

        let mut r_bad = BitReader::new(
            SliceByteSource::new(&data[..12]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&schema, &mut r_bad)
            .parse_into_arena_checked(&mut arena)
            .is_err());
    }

    #[test]
    fn test_direct_arena_parse_choice_lookahead_initiator_and_expr_occurs() {
        let mut sb = SchemaBuilder::new();
        let base = bin_props();

        let count_el = sb
            .add_term_with_props(
                QName::local("count"),
                TermKind::Element(CompiledElement {
                    name: QName::local("count"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                base.clone(),
            )
            .unwrap();
        let mut item_props = base.clone();
        item_props.occurs_count_kind = OccursCountKind::Expression;
        item_props.occurs_count_prop = Some(DfdlProp::Expression(alloc::boxed::Box::new(
            dfdl_sir::types::DfdlPropExpr {
                raw: alloc::string::String::from("{ ../count }"),
                ast: dfdl_core::expr::parse_expr("../count").unwrap(),
            },
        )));
        let item_el = sb
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    min_occurs: 1,
                    max_occurs: Some(3),
                    is_nillable: false,
                    default_value: None,
                }),
                item_props,
            )
            .unwrap();
        let ack_seq = sb
            .add_term_with_props(
                QName::local("ack_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![count_el, item_el],
                }),
                base.clone(),
            )
            .unwrap();
        let mut branch_a_props = base.clone();
        branch_a_props.initiator_prop = Some(DfdlProp::Constant(alloc::string::String::from("A")));
        branch_a_props.choice_branch_key = Some(alloc::string::String::from("65"));
        let branch_a = sb
            .add_term_with_props(
                QName::local("ack"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ack"),
                    type_ir: CompiledType::Complex(ack_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                branch_a_props,
            )
            .unwrap();

        let mut choice_props = base.clone();
        choice_props.in_scope_namespaces = alloc::vec![(
            alloc::string::String::from("dfdlx"),
            alloc::string::String::from("http://www.ogf.org/dfdl/dfdl-1.0/extensions"),
        )];
        choice_props.choice_dispatch_key =
            Some(alloc::string::String::from("{ dfdlx:lookAhead(0, 8) }"));
        choice_props.choice_dispatch_key_ast = dfdl_core::expr::parse_expr("dfdlx:lookAhead(0, 8)")
            .ok()
            .map(alloc::boxed::Box::new);
        let ch = sb
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![branch_a],
                }),
                choice_props,
            )
            .unwrap();

        let mut frame_props = base;
        frame_props.length_kind = LengthKind::Explicit;
        frame_props.length_prop = Some(DfdlProp::Constant(8));
        let root = sb
            .add_term_with_props(
                QName::local("frame"),
                TermKind::Element(CompiledElement {
                    name: QName::local("frame"),
                    type_ir: CompiledType::Complex(ch),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                frame_props,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        assert!(schema_supports_direct_arena(&schema));
        let plan = schema.direct_frame_plan().unwrap();
        assert!(plan.all_branches_covered);

        let data: [u8; 8] = [b'A', 2, 0x01, 0x02, 0x03, 0x04, b'X', b'X'];
        let mut r1 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let expected = ParserEngine::new(&schema, &mut r1)
            .parse_document()
            .unwrap();

        let mut arena = InfosetArena::new();
        let mut r2 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&schema, &mut r2)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        assert_eq!(arena.to_document().unwrap(), expected);

        let mut r3 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        crate::parse_into_arena(&schema, &mut r3, &mut arena).unwrap();
        assert_eq!(arena.to_document().unwrap(), expected);

        let bad = [b'Z', 1, 0, 1, 0, 0, 0, 0];
        let mut r_bad = BitReader::new(
            SliceByteSource::new(&bad),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&schema, &mut r_bad)
            .parse_into_arena_checked(&mut arena)
            .is_err());
    }

    #[test]
    fn test_direct_arena_delegates_delimited_text_cleanly() {
        let mut sb = SchemaBuilder::new();
        let p = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        };
        let el_a = sb
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p.clone(),
            )
            .unwrap();
        let mut seq_p = p.clone();
        seq_p.separator_prop = Some(DfdlProp::Constant(alloc::string::String::from(",")));
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![el_a],
                }),
                seq_p,
            )
            .unwrap();
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        assert!(!schema_supports_direct_arena(&schema));

        let data = b"hello";
        let mut r1 = BitReader::new(
            SliceByteSource::new(data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let expected = ParserEngine::new(&schema, &mut r1)
            .parse_document()
            .unwrap();
        let mut arena = InfosetArena::new();
        let mut r2 = BitReader::new(
            SliceByteSource::new(data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&schema, &mut r2)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        assert_eq!(arena.to_document().unwrap(), expected);
    }

    #[test]
    fn test_stateless_parse_into_arena_layout_parity_and_leftover() {
        let mut sb = SchemaBuilder::new();
        let props = bin_props();
        let elem_v = sb
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props.clone(),
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![elem_v],
                }),
                props.clone(),
            )
            .unwrap();
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        let data: [u8; 4] = [0x01, 0x02, 0x03, 0x04];
        let mut r1 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let expected = ParserEngine::new(&schema, &mut r1)
            .parse_document()
            .unwrap();

        let mut arena = InfosetArena::new();
        let mut r2 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        crate::parse_into_arena(&schema, &mut r2, &mut arena).unwrap();
        assert_eq!(arena.to_document().unwrap(), expected);

        let extra: [u8; 5] = [0x01, 0x02, 0x03, 0x04, 0xFF];
        let mut r_extra = BitReader::new(
            SliceByteSource::new(&extra),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(crate::parse_into_arena(&schema, &mut r_extra, &mut arena).is_err());
    }

    #[test]
    fn test_aud10_parse_into_arena_with_reference_year() {
        let mut sb = SchemaBuilder::new();
        let p = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };
        let root = sb
            .add_term_with_props(
                QName::local("num"),
                TermKind::Element(CompiledElement {
                    name: QName::local("num"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        let mut reader = BitReader::new(
            SliceByteSource::new(&[0x2A]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut arena = InfosetArena::new();
        crate::parse_into_arena_with_reference_year(&schema, &mut reader, &mut arena, Some(2006))
            .unwrap();
        let doc = arena.to_document().unwrap();
        assert_eq!(doc.total_nodes, 1);
    }
}
