//! Flat `DirectFramePlan` unparsing from a reusable `InfosetArena`, with direct fallback
//! to [`UnparserEngine`] via [`InfosetArenaSource`].
//!
//! # Architecture Role
//!
//! All DFDL 1.0 runtime unparsing semantics live in **one** general engine ([`UnparserEngine`]).
//! This module contains only the thin, stack-staged (`[0u8; 256]`) zero-allocation executor for
//! pre-compiled [`DirectFramePlan`] schemas (byte-aligned MSB-first fixed records,
//! `dfdlx:lookAhead(0, 8)` choices, structured branches with nested implicit containers,
//! `occursCountKind="expression"` arrays, and `outputValueCalc="{ fn:count(../<local>) }"`
//! header counts, plus repeated-frame wrappers).
//!
//! Whenever a schema has no [`DirectFramePlan`], validation or side-effect suppression is
//! active, or an arena node requires canonical diagnostics, zero bytes are committed and
//! execution delegates straight to [`UnparserEngine::unparse_from_source_with_diagnostics`]
//! over [`InfosetArenaSource`].
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Unparsing)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`fillByte`)
//! - [DFDL 1.0 §16.1.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind="expression"`)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)

extern crate alloc;
use alloc::vec::Vec;

use super::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::{
    ArenaElementState, ArenaNodeId, ArenaValue, InfosetArena, InfosetArenaSource, ARENA_NONE,
};
use dfdl_core::io::bitstream::BitWriter;
use dfdl_core::io::traits::{BitOrder, ByteOrder, ByteSink};
use dfdl_core::kernel::ValidationMode;
use dfdl_core::UnparseKind;
use dfdl_kernel::shared::binary_scalar::{
    encode_aligned_int_slice, encode_bcd_layout_arena, encode_binary_boolean_bits,
    encode_fixed_ascii_padded,
};
use dfdl_sir::semantic::{
    AlignedFieldKind, DirectBranchBody, DirectFramePlan, FrameOp, SemanticSchema,
    MAX_FRAME_CONTAINER_DEPTH, MAX_STACK_FRAME_BYTES,
};

/// Returns `true` when `schema` was statically precomputed as eligible for direct-arena
/// compilation during lowering.
#[cfg(test)]
#[inline]
#[must_use]
pub(crate) const fn schema_supports_direct_arena_unparse(schema: &SemanticSchema) -> bool {
    schema.capabilities().supports_direct_arena_unparse()
}

/// Unparses directly from a populated [`InfosetArena`] into `writer` without constructing a
/// full [`UnparserEngine`] when the schema has a pre-compiled [`DirectFramePlan`].
///
/// Falls back transparently to [`UnparserEngine::unparse_arena`] whenever no plan applies,
/// preconditions are unmet, or the fast path cannot commit cleanly.
pub fn unparse_arena<BS: ByteSink, S: AsRef<SemanticSchema> + ?Sized>(
    schema: &S,
    writer: &mut BitWriter<BS>,
    arena: &InfosetArena,
) -> DFDLResult<()> {
    let schema = schema.as_ref();
    let Some(root_arena_id) = arena.root() else {
        return Err(DFDLError::unparse_static(
            UnparseKind::MissingInfosetElement,
            "Unparse Error: InfosetArena is empty (no root element)",
        ));
    };

    if writer.is_byte_aligned()
        && writer.bit_order() == BitOrder::MostSignificantBitFirst
        && schema.schema_uid() != 0
        && arena.schema_uid() == schema.schema_uid()
    {
        if let Some(plan) = schema.direct_frame_plan() {
            let mut hits = 0usize;
            if try_unparse_direct_frame_plan(schema, plan, writer, arena, root_arena_id, &mut hits)?
            {
                return writer.flush();
            }
        }
    }

    let mut engine = UnparserEngine::new(schema, writer);
    engine.unparse_arena(arena)
}

impl<'a> UnparserEngine<'a> {
    /// Unparses directly from a reusable [`InfosetArena`], returning validation diagnostics.
    ///
    /// Executes the flat stack-staged [`DirectFramePlan`] fast path when validation is `Off`,
    /// side-effect suppression is inactive, and preconditions match. Otherwise streams events
    /// directly through [`InfosetArenaSource`] into [`Self::unparse_from_source_with_diagnostics`].
    pub fn unparse_arena_with_diagnostics(
        &mut self,
        arena: &InfosetArena,
    ) -> DFDLResult<Vec<DFDLError>> {
        self.core.diagnostics.errors.clear();
        self.core.diagnostics.errors_dropped = 0;

        let Some(root_arena_id) = arena.root() else {
            return Err(DFDLError::unparse_static(
                UnparseKind::MissingInfosetElement,
                "Unparse Error: InfosetArena is empty (no root element)",
            ));
        };

        if !self.core.fused_telemetry.force_general_exec
            && self.core.validation_mode == ValidationMode::Off
            && !self.control.suppress_stop_value_side_effects
            && self.writer.is_byte_aligned()
            && self.writer.bit_order() == BitOrder::MostSignificantBitFirst
            && self.core.schema.schema_uid() != 0
            && arena.schema_uid() == self.core.schema.schema_uid()
        {
            if let Some(plan) = self.core.schema.direct_frame_plan() {
                if try_unparse_direct_frame_plan(
                    self.core.schema,
                    plan,
                    self.writer,
                    arena,
                    root_arena_id,
                    &mut self.core.fused_telemetry.hits,
                )? {
                    self.writer.flush()?;
                    return Ok(Vec::new());
                }
            }
        }

        let mut src = InfosetArenaSource::from_arena(arena);
        let (_, val_errs) = self.unparse_from_source_with_diagnostics(&mut src)?;
        Ok(val_errs)
    }

    /// Unparses directly from a reusable [`InfosetArena`], failing on the first validation
    /// error when [`ValidationMode`] is `Limited` or `Full`.
    pub fn unparse_arena(&mut self, arena: &InfosetArena) -> DFDLResult<()> {
        let mut errs = self.unparse_arena_with_diagnostics(arena)?;
        if !errs.is_empty() {
            return Err(errs.remove(0));
        }
        Ok(())
    }
}

/// Attempts 1-pass stack-buffered [`DirectFramePlan`] unparsing into `[0u8; 256]`.
///
/// Returns `Ok(false)` (rolling back or writing zero bytes) when preconditions fail or any
/// value requires canonical [`UnparserEngine`] diagnostics.
#[inline]
fn try_unparse_direct_frame_plan<BS: ByteSink + ?Sized>(
    schema: &SemanticSchema,
    plan: &DirectFramePlan,
    writer: &mut BitWriter<BS>,
    arena: &InfosetArena,
    root_arena_id: ArenaNodeId,
    fused_hits: &mut usize,
) -> DFDLResult<bool> {
    if !plan.unparse_stack_eligible {
        return Ok(false);
    }
    let Some(root_node) = arena.node(root_arena_id) else {
        return Ok(false);
    };
    if root_node.name_id.0 != plan.root_term_id.0
        || !matches!(root_node.state, ArenaElementState::NoValue)
    {
        return Ok(false);
    }

    let mut stage = [0u8; MAX_STACK_FRAME_BYTES];

    // Topology 3: repeated-frame wrapper (`fakeTDLFile`).
    if let Some(repeat) = plan.frame_repeat {
        if !plan.all_branches_covered {
            return Ok(false);
        }
        let child_count = root_node.child_count as usize;
        if child_count < repeat.min_occurs || repeat.max_occurs.is_some_and(|m| child_count > m) {
            return Ok(false);
        }
        let writer_cp = writer.checkpoint();
        let prev_hits = *fused_hits;
        let mut cur = root_node.first_child;
        let mut count: usize = 0;

        while cur != ARENA_NONE {
            let Some(frame_node) = arena.node(ArenaNodeId(cur)) else {
                if writer.rollback(writer_cp).is_ok() {
                    *fused_hits = prev_hits;
                    return Ok(false);
                }
                return Err(DFDLError::unparse_static(
                    UnparseKind::General,
                    "Unparse Error: Invalid frame node in DirectFramePlan repeated unparse",
                ));
            };
            let next = frame_node.next_sibling;
            if matches!(frame_node.state, ArenaElementState::Absent) {
                cur = next;
                continue;
            }
            if frame_node.name_id.0 == plan.frame_term_id.0 {
                if let Some(total_bytes) = unparse_single_frame_into_stage(
                    schema,
                    plan,
                    arena,
                    ArenaNodeId(cur),
                    &mut stage,
                ) {
                    if let Some(out) = stage.get(..total_bytes) {
                        writer.write_bytes(out)?;
                        *fused_hits = fused_hits.saturating_add(1);
                        count = count.saturating_add(1);
                        cur = next;
                        continue;
                    }
                }
            }
            if writer.rollback(writer_cp).is_ok() {
                *fused_hits = prev_hits;
                return Ok(false);
            }
            return Err(DFDLError::unparse_static(
                UnparseKind::General,
                "Unparse Error: Invalid frame in DirectFramePlan repeated unparse",
            ));
        }
        if count < repeat.min_occurs {
            if writer.rollback(writer_cp).is_ok() {
                *fused_hits = prev_hits;
                return Ok(false);
            }
            return Err(DFDLError::unparse_static(
                UnparseKind::MissingInfosetElement,
                "Unparse Error: Fewer frame occurrences than minOccurs",
            ));
        }
        return Ok(true);
    }

    // Topologies 1 & 2: single frame directly at root.
    let Some(total_bytes) =
        unparse_single_frame_into_stage(schema, plan, arena, root_arena_id, &mut stage)
    else {
        return Ok(false);
    };
    let Some(out) = stage.get(..total_bytes) else {
        return Ok(false);
    };
    writer.write_bytes(out)?;
    *fused_hits = fused_hits.saturating_add(1);
    Ok(true)
}

/// Packs a two-digit decimal integer (`0..=99`) into one big-endian packed-BCD byte.
#[inline(always)]
const fn pack_bcd_2(val: u8) -> u8 {
    ((val / 10) << 4) | (val % 10)
}

/// Encodes one compiled frame element from `arena` directly into `stage`, returning byte count.
#[inline]
fn unparse_single_frame_into_stage(
    schema: &SemanticSchema,
    plan: &DirectFramePlan,
    arena: &InfosetArena,
    frame_arena_id: ArenaNodeId,
    stage: &mut [u8; MAX_STACK_FRAME_BYTES],
) -> Option<usize> {
    let frame_node = arena.node(frame_arena_id)?;
    if frame_node.name_id.0 != plan.frame_term_id.0
        || !matches!(frame_node.state, ArenaElementState::NoValue)
    {
        return None;
    }

    let (branch, branch_arena_id) = if plan.choice_term_id.is_some() {
        let first_id = frame_node.first_child;
        if first_id == ARENA_NONE {
            return None;
        }
        let child_node = arena.node(ArenaNodeId(first_id))?;
        if child_node.next_sibling != ARENA_NONE
            || !matches!(child_node.state, ArenaElementState::NoValue)
        {
            return None;
        }
        let branch = plan
            .branches
            .iter()
            .find(|b| b.branch_term_id.0 == child_node.name_id.0)?;
        (branch, ArenaNodeId(first_id))
    } else {
        (plan.branches.first()?, frame_arena_id)
    };

    let branch_node = arena.node(branch_arena_id)?;
    let init_len = usize::from(branch.initiator.is_some());
    if let Some(init_b) = branch.initiator {
        *stage.first_mut()? = init_b;
    }

    let payload_len = match &branch.body {
        DirectBranchBody::Fixed {
            payload_bytes,
            fields,
            ..
        } => {
            let wire_bytes = init_len.saturating_add(*payload_bytes);
            let total_bytes = plan.frame_bytes.unwrap_or(wire_bytes);
            if total_bytes > stage.len() || wire_bytes > total_bytes {
                return None;
            }
            let bytes_slab = arena.bytes_slab();
            let payload = stage.get_mut(init_len..wire_bytes)?;
            let mut cur_child = branch_node.first_child;

            for field in fields {
                let occ_bytes = usize::from(field.byte_len);
                let mut off = usize::from(field.payload_offset);
                for _ in 0..field.repeat_count {
                    if cur_child == ARENA_NONE {
                        return None;
                    }
                    let node = arena.node(ArenaNodeId(cur_child))?;
                    if node.name_id.0 != field.term_id.0 {
                        return None;
                    }
                    let ArenaElementState::Value(val) = node.state else {
                        return None;
                    };
                    let end = off.saturating_add(occ_bytes);
                    let dst = payload.get_mut(off..end)?;
                    if !encode_aligned_field(schema, field.kind, val, bytes_slab, dst) {
                        return None;
                    }
                    cur_child = node.next_sibling;
                    off = end;
                }
            }
            if cur_child != ARENA_NONE {
                return None;
            }
            *payload_bytes
        }
        DirectBranchBody::Program { ops, .. } => {
            let max_payload = plan
                .frame_bytes
                .unwrap_or(stage.len())
                .checked_sub(init_len)?;
            let end_payload = init_len.checked_add(max_payload)?;
            let payload = stage.get_mut(init_len..end_payload)?;
            exec_branch_program_unparse(schema, ops, arena, branch_arena_id, branch_node, payload)?
        }
    };

    let wire_bytes = init_len.saturating_add(payload_len);
    let total_bytes = plan.frame_bytes.unwrap_or(wire_bytes);
    if wire_bytes > total_bytes || total_bytes > stage.len() {
        return None;
    }
    if wire_bytes < total_bytes {
        if let Some(pad) = stage.get_mut(wire_bytes..total_bytes) {
            pad.fill(plan.fill_byte);
        }
    }
    Some(total_bytes)
}

/// Counts visible non-`Absent` direct children of `parent_id` matching `target_name_id`.
#[inline]
fn count_direct_children_by_name_id(
    arena: &InfosetArena,
    parent_id: ArenaNodeId,
    target_name_id: u32,
) -> usize {
    let Some(parent) = arena.node(parent_id) else {
        return 0;
    };
    let mut cur = parent.first_child;
    let mut count = 0usize;
    while cur != ARENA_NONE {
        let Some(node) = arena.node(ArenaNodeId(cur)) else {
            break;
        };
        if !node.is_hidden()
            && !matches!(node.state, ArenaElementState::Absent)
            && node.name_id.0 == target_name_id
        {
            count = count.saturating_add(1);
        }
        cur = node.next_sibling;
    }
    count
}

/// Encodes an OVC `fn:count(..)` integer result into `dst`, checking target range strictly.
#[inline]
fn encode_ovc_count_int(kind: AlignedFieldKind, count: usize, dst: &mut [u8]) -> bool {
    match kind {
        AlignedFieldKind::U8 => match (u8::try_from(count), dst) {
            (Ok(v), [b0]) => {
                *b0 = v;
                true
            }
            _ => false,
        },
        AlignedFieldKind::I8 => match (i8::try_from(count), dst) {
            (Ok(v), [b0]) => {
                *b0 = v as u8;
                true
            }
            _ => false,
        },
        AlignedFieldKind::U16Be => u16::try_from(count)
            .ok()
            .is_some_and(|v| copy_exact(dst, &v.to_be_bytes())),
        AlignedFieldKind::U16Le => u16::try_from(count)
            .ok()
            .is_some_and(|v| copy_exact(dst, &v.to_le_bytes())),
        AlignedFieldKind::I16Be => i16::try_from(count)
            .ok()
            .is_some_and(|v| copy_exact(dst, &v.to_be_bytes())),
        AlignedFieldKind::I16Le => i16::try_from(count)
            .ok()
            .is_some_and(|v| copy_exact(dst, &v.to_le_bytes())),
        AlignedFieldKind::U32Be => u32::try_from(count)
            .ok()
            .is_some_and(|v| copy_exact(dst, &v.to_be_bytes())),
        AlignedFieldKind::U32Le => u32::try_from(count)
            .ok()
            .is_some_and(|v| copy_exact(dst, &v.to_le_bytes())),
        AlignedFieldKind::I32Be => i32::try_from(count)
            .ok()
            .is_some_and(|v| copy_exact(dst, &v.to_be_bytes())),
        AlignedFieldKind::I32Le => i32::try_from(count)
            .ok()
            .is_some_and(|v| copy_exact(dst, &v.to_le_bytes())),
        AlignedFieldKind::U64Be => u64::try_from(count)
            .ok()
            .is_some_and(|v| copy_exact(dst, &v.to_be_bytes())),
        AlignedFieldKind::U64Le => u64::try_from(count)
            .ok()
            .is_some_and(|v| copy_exact(dst, &v.to_le_bytes())),
        AlignedFieldKind::I64Be => i64::try_from(count)
            .ok()
            .is_some_and(|v| copy_exact(dst, &v.to_be_bytes())),
        AlignedFieldKind::I64Le => i64::try_from(count)
            .ok()
            .is_some_and(|v| copy_exact(dst, &v.to_le_bytes())),
        _ => false,
    }
}

/// Executes a structured [`DirectBranchBody::Program`] bytecode slice into `payload`.
fn exec_branch_program_unparse(
    schema: &SemanticSchema,
    ops: &[FrameOp],
    arena: &InfosetArena,
    branch_arena_id: ArenaNodeId,
    branch_node: &dfdl_core::infoset::ArenaNode,
    payload: &mut [u8],
) -> Option<usize> {
    let bytes_slab = arena.bytes_slab();
    let mut cstack = [(ArenaNodeId(0), ARENA_NONE); MAX_FRAME_CONTAINER_DEPTH + 1];
    let mut cdepth = 0usize;
    *cstack.first_mut()? = (branch_arena_id, branch_node.first_child);
    let mut off = 0usize;

    for op in ops {
        match *op {
            FrameOp::BeginContainer { term_id } => {
                let (_, cur_child) = *cstack.get(cdepth)?;
                if cur_child == ARENA_NONE {
                    return None;
                }
                let node = arena.node(ArenaNodeId(cur_child))?;
                if node.name_id.0 != term_id.0 || !matches!(node.state, ArenaElementState::NoValue)
                {
                    return None;
                }
                cstack.get_mut(cdepth)?.1 = node.next_sibling;
                let next_depth = cdepth.checked_add(1)?;
                *cstack.get_mut(next_depth)? = (ArenaNodeId(cur_child), node.first_child);
                cdepth = next_depth;
            }
            FrameOp::EndContainer { .. } => {
                if cdepth == 0 || cstack.get(cdepth)?.1 != ARENA_NONE {
                    return None;
                }
                cdepth = cdepth.saturating_sub(1);
            }
            FrameOp::ScalarField {
                term_id,
                kind,
                repeat_count,
                byte_len,
                ovc_count_target,
                ..
            } => {
                let occ_bytes = usize::from(byte_len);
                if let Some(target_id) = ovc_count_target {
                    let (parent_id, cur_child) = *cstack.get(cdepth)?;
                    let counted = count_direct_children_by_name_id(arena, parent_id, target_id.0);
                    // Consume pre-existing OVC placeholder/parsed node if present; omitted nodes are valid too.
                    if cur_child != ARENA_NONE {
                        let node = arena.node(ArenaNodeId(cur_child))?;
                        if node.name_id.0 == term_id.0 {
                            cstack.get_mut(cdepth)?.1 = node.next_sibling;
                        }
                    }
                    let end = off.checked_add(occ_bytes)?;
                    let dst = payload.get_mut(off..end)?;
                    if !encode_ovc_count_int(kind, counted, dst) {
                        return None;
                    }
                    off = end;
                } else {
                    for _ in 0..repeat_count {
                        let cur_child = cstack.get(cdepth)?.1;
                        if cur_child == ARENA_NONE {
                            return None;
                        }
                        let node = arena.node(ArenaNodeId(cur_child))?;
                        if node.name_id.0 != term_id.0 {
                            return None;
                        }
                        let ArenaElementState::Value(val) = node.state else {
                            return None;
                        };
                        let end = off.checked_add(occ_bytes)?;
                        let dst = payload.get_mut(off..end)?;
                        if !encode_aligned_field(schema, kind, val, bytes_slab, dst) {
                            return None;
                        }
                        cstack.get_mut(cdepth)?.1 = node.next_sibling;
                        off = end;
                    }
                }
            }
            FrameOp::DynRepeatField {
                term_id,
                kind,
                byte_len,
                min_occurs,
                ..
            } => {
                let occ_bytes = usize::from(byte_len);
                let mut unparsed: usize = 0;
                loop {
                    let cur_child = cstack.get(cdepth)?.1;
                    if cur_child == ARENA_NONE {
                        break;
                    }
                    let node = arena.node(ArenaNodeId(cur_child))?;
                    if node.name_id.0 != term_id.0 {
                        break;
                    }
                    if matches!(node.state, ArenaElementState::Absent) {
                        cstack.get_mut(cdepth)?.1 = node.next_sibling;
                        break;
                    }
                    let ArenaElementState::Value(val) = node.state else {
                        return None;
                    };
                    let end = off.checked_add(occ_bytes)?;
                    let dst = payload.get_mut(off..end)?;
                    if !encode_aligned_field(schema, kind, val, bytes_slab, dst) {
                        return None;
                    }
                    cstack.get_mut(cdepth)?.1 = node.next_sibling;
                    off = end;
                    unparsed = unparsed.saturating_add(1);
                }
                if unparsed == 0 && min_occurs > 0 {
                    return None;
                }
            }
        }
    }

    if cdepth != 0 || cstack.first()?.1 != ARENA_NONE {
        return None;
    }
    Some(off)
}

/// Encodes one [`ArenaValue`] directly into `dst` according to `kind`.
#[inline]
fn encode_aligned_field(
    schema: &SemanticSchema,
    kind: AlignedFieldKind,
    val: ArenaValue,
    bytes_slab: &[u8],
    dst: &mut [u8],
) -> bool {
    match (kind, val) {
        (AlignedFieldKind::U8, ArenaValue::UnsignedByte(v)) => match dst {
            [b0] => {
                *b0 = v;
                true
            }
            _ => false,
        },
        (AlignedFieldKind::I8, ArenaValue::Byte(v)) => match dst {
            [b0] => {
                *b0 = v as u8;
                true
            }
            _ => false,
        },
        (AlignedFieldKind::U16Be, ArenaValue::UnsignedShort(v)) => {
            copy_exact(dst, &v.to_be_bytes())
        }
        (AlignedFieldKind::U16Le, ArenaValue::UnsignedShort(v)) => {
            copy_exact(dst, &v.to_le_bytes())
        }
        (AlignedFieldKind::I16Be, ArenaValue::Short(v)) => copy_exact(dst, &v.to_be_bytes()),
        (AlignedFieldKind::I16Le, ArenaValue::Short(v)) => copy_exact(dst, &v.to_le_bytes()),
        (AlignedFieldKind::U32Be, ArenaValue::UnsignedInt(v)) => copy_exact(dst, &v.to_be_bytes()),
        (AlignedFieldKind::U32Le, ArenaValue::UnsignedInt(v)) => copy_exact(dst, &v.to_le_bytes()),
        (AlignedFieldKind::I32Be, ArenaValue::Int(v)) => copy_exact(dst, &v.to_be_bytes()),
        (AlignedFieldKind::I32Le, ArenaValue::Int(v)) => copy_exact(dst, &v.to_le_bytes()),
        (AlignedFieldKind::U64Be, ArenaValue::UnsignedLong(v)) => copy_exact(dst, &v.to_be_bytes()),
        (AlignedFieldKind::U64Le, ArenaValue::UnsignedLong(v)) => copy_exact(dst, &v.to_le_bytes()),
        (AlignedFieldKind::I64Be, ArenaValue::Long(v)) => copy_exact(dst, &v.to_be_bytes()),
        (AlignedFieldKind::I64Le, ArenaValue::Long(v)) => copy_exact(dst, &v.to_le_bytes()),
        (AlignedFieldKind::F32Be, ArenaValue::Float(v)) => copy_exact(dst, &v.to_be_bytes()),
        (AlignedFieldKind::F32Le, ArenaValue::Float(v)) => copy_exact(dst, &v.to_le_bytes()),
        (AlignedFieldKind::F64Be, ArenaValue::Double(v)) => copy_exact(dst, &v.to_be_bytes()),
        (AlignedFieldKind::F64Le, ArenaValue::Double(v)) => copy_exact(dst, &v.to_le_bytes()),
        (
            AlignedFieldKind::Bool1 {
                true_rep,
                false_rep,
            },
            ArenaValue::Boolean(b),
        ) => {
            let raw =
                encode_binary_boolean_bits(b, 8, true_rep.map(u64::from), false_rep.map(u64::from));
            match dst {
                [b0] => {
                    *b0 = raw as u8;
                    true
                }
                _ => false,
            }
        }
        (
            AlignedFieldKind::BoolWide {
                byte_len,
                little_endian,
                true_rep,
                false_rep,
            },
            ArenaValue::Boolean(b),
        ) => {
            let raw = encode_binary_boolean_bits(
                b,
                usize::from(byte_len).saturating_mul(8),
                true_rep,
                false_rep,
            );
            let bo = if little_endian {
                ByteOrder::LittleEndian
            } else {
                ByteOrder::BigEndian
            };
            encode_aligned_int_slice(dst, raw, bo)
        }
        (
            AlignedFieldKind::AsciiFixed {
                byte_len,
                pad_byte,
                justification,
                ..
            },
            ArenaValue::String(span),
        ) => {
            if dst.len() != usize::from(byte_len) {
                return false;
            }
            let start = span.offset as usize;
            let end = start.saturating_add(span.len as usize);
            let Some(slice) = bytes_slab.get(start..end) else {
                return false;
            };
            if !slice.is_ascii() {
                return false;
            }
            let Ok(s) = core::str::from_utf8(slice) else {
                return false;
            };
            encode_fixed_ascii_padded(dst, s, pad_byte, justification)
        }
        (AlignedFieldKind::BcdTimeHms3 { is_12h }, ArenaValue::Time(t)) => {
            if !t.tz.is_none()
                || t.frac_digits != 0
                || t.hour >= 24
                || t.minute >= 60
                || t.second >= 60
            {
                return false;
            }
            let h = if is_12h {
                match t.hour.checked_rem(12) {
                    Some(0) | None => 12u8,
                    Some(v) => v,
                }
            } else {
                t.hour
            };
            match dst {
                [b0, b1, b2] => {
                    *b0 = pack_bcd_2(h);
                    *b1 = pack_bcd_2(t.minute);
                    *b2 = pack_bcd_2(t.second);
                    true
                }
                _ => false,
            }
        }
        (AlignedFieldKind::BcdCalendar { calendar_id, .. }, v) => {
            let Some(layout) = schema.calendar(calendar_id).and_then(|c| c.bcd_layout) else {
                return false;
            };
            encode_bcd_layout_arena(&layout, &v, bytes_slab, dst)
        }
        _ => false,
    }
}

/// Copies `src` into `dst` when their lengths match exactly.
#[inline(always)]
fn copy_exact(dst: &mut [u8], src: &[u8]) -> bool {
    if dst.len() != src.len() {
        return false;
    }
    dst.copy_from_slice(src);
    true
}

/// Unit tests verifying flat `DirectFramePlan` unparsing parity, OVC `fn:count(../item)`
/// recomputation, explicit `fillByte` padding, and general-engine delegation.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::{DfdlSimpleType, InfosetArena};
    use dfdl_core::io::{BitWriter, ByteOrder, VecByteSink};
    use dfdl_core::types::QName;
    use dfdl_hir::ir::{
        CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind,
    };
    use dfdl_hir::SchemaBuilder;
    use dfdl_sir::types::{
        DfdlProp, DfdlPropExpr, LengthKind, LengthUnits, OccursCountKind, Representation,
    };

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
    fn test_wave9_unparser_conformance_fixes() {
        let mut sb_bool = SchemaBuilder::new();
        let b_id = sb_bool
            .add_term_with_props(
                QName::local("flag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("flag"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props(),
            )
            .unwrap();
        sb_bool.set_root(b_id);
        let bool_sch = sb_bool.build_semantic().unwrap();
        assert_eq!(
            crate::UnparserEngine::fixed_term_bit_width(&bool_sch, b_id),
            Some(32)
        );

        let mut sb_hex = SchemaBuilder::new();
        let mut hex_props = bin_props();
        hex_props.length_kind = LengthKind::Explicit;
        hex_props.length = Some(4);
        hex_props.length_units = LengthUnits::Bytes;
        hex_props.fill_byte = 0xFF;
        hex_props.fill_byte_defined = true;
        let h_id = sb_hex
            .add_term_with_props(
                QName::local("hex"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hex"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                hex_props,
            )
            .unwrap();
        sb_hex.set_root(h_id);
        let hex_sch = sb_hex.build_semantic().unwrap();
        let mut arena = InfosetArena::new();
        let span = arena.push_bytes(&[0xAB, 0xCD]).unwrap();
        arena
            .push_simple_arena_value(
                QName::local("hex"),
                ArenaValue::HexBinary(span),
                false,
                None,
            )
            .unwrap();
        let mut sink = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            crate::unparse_arena(&hex_sch, &mut w, &arena).unwrap();
        }
        assert_eq!(sink.as_slice(), &[0xAB, 0xCD, 0xFF, 0xFF]);

        assert_eq!(
            dfdl_core::encoding::encoding_char_width_bits(
                dfdl_core::encoding::EncodingKind::Ucs2Be
            ) / 8,
            2
        );
        assert_eq!(
            dfdl_core::encoding::encoding_char_width_bits(
                dfdl_core::encoding::EncodingKind::Ucs2Le
            ) / 8,
            2
        );
    }

    #[test]
    fn test_schema_supports_direct_arena_unparse_eligibility() {
        let mut sb = SchemaBuilder::new();
        let id = sb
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
                bin_props(),
            )
            .unwrap();
        sb.set_root(id);
        let bin_schema = sb.build_semantic().unwrap();
        assert!(schema_supports_direct_arena_unparse(&bin_schema));

        let mut sb2 = SchemaBuilder::new();
        let text_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        let tid = sb2
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                text_props,
            )
            .unwrap();
        sb2.set_root(tid);
        let text_schema = sb2.build_semantic().unwrap();
        assert!(!schema_supports_direct_arena_unparse(&text_schema));
    }

    #[test]
    fn test_direct_frame_plan_ovc_count_present_and_omitted() {
        let mut sb = SchemaBuilder::new();
        let base = bin_props();

        let mut count_props = base.clone();
        count_props.output_value_calc_prop =
            Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
                raw: alloc::string::String::from("{ fn:count(../item) }"),
                ast: dfdl_core::expr::parse_expr("fn:count(../item)").unwrap(),
            })));
        let count_el = sb
            .add_term_with_props(
                QName::local("count"),
                TermKind::Element(CompiledElement {
                    name: QName::local("count"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                count_props,
            )
            .unwrap();
        let mut item_props = base.clone();
        item_props.occurs_count_kind = OccursCountKind::Expression;
        item_props.occurs_count_prop =
            Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
                raw: alloc::string::String::from("{ ../count }"),
                ast: dfdl_core::expr::parse_expr("../count").unwrap(),
            })));
        let item_el = sb
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(8),
                    is_nillable: false,
                    default_value: None,
                }),
                item_props,
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![count_el, item_el],
                }),
                base.clone(),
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
                base,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        assert!(schema.direct_frame_plan().is_some());

        // Case 1: stale `<count>99</count>` present — OVC must emit `2`.
        let mut a1 = InfosetArena::new();
        a1.bind_schema_names(schema.schema_uid(), schema.term_slot_count(), |i| {
            schema.term_qname(i)
        })
        .unwrap();
        a1.start_element(QName::local("root"), false, None).unwrap();
        a1.push_simple_arena_value(
            QName::local("count"),
            ArenaValue::UnsignedShort(99),
            false,
            None,
        )
        .unwrap();
        a1.push_simple_arena_value(
            QName::local("item"),
            ArenaValue::UnsignedInt(0x11223344),
            false,
            None,
        )
        .unwrap();
        a1.push_simple_arena_value(
            QName::local("item"),
            ArenaValue::UnsignedInt(0x55667788),
            false,
            None,
        )
        .unwrap();
        a1.end_element(&QName::local("root")).unwrap();

        let mut sink1 = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut sink1,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            crate::unparse_arena(&schema, &mut w, &a1).unwrap();
        }
        let expected = [0x00, 0x02, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        assert_eq!(sink1.as_slice(), &expected);

        // Case 2: `<count>` omitted completely — OVC must still emit `2`.
        let mut a2 = InfosetArena::new();
        a2.bind_schema_names(schema.schema_uid(), schema.term_slot_count(), |i| {
            schema.term_qname(i)
        })
        .unwrap();
        a2.start_element(QName::local("root"), false, None).unwrap();
        a2.push_simple_arena_value(
            QName::local("item"),
            ArenaValue::UnsignedInt(0x11223344),
            false,
            None,
        )
        .unwrap();
        a2.push_simple_arena_value(
            QName::local("item"),
            ArenaValue::UnsignedInt(0x55667788),
            false,
            None,
        )
        .unwrap();
        a2.end_element(&QName::local("root")).unwrap();

        let mut sink2 = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut sink2,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            crate::unparse_arena(&schema, &mut w, &a2).unwrap();
        }
        assert_eq!(sink2.as_slice(), &expected);
        // Verify general engine parity via `unparse_document`.
        let doc = a1.to_document().unwrap();
        let mut sink_gen = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut sink_gen,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&schema, &mut w)
                .unparse_document(&doc)
                .unwrap();
        }
        assert_eq!(sink2.as_slice(), sink_gen.as_slice());
    }
}
