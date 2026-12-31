//! Schema-to-`ValidatorOp` lowering pass for static fixed-binary validation plans.
//!
//! # Architecture Role
//!
//! Walks a `SemanticSchema` tree in wire order, resolving static bit offsets, coalescing
//! unreferenced/unconstrained fields into `SkipCheckedBits`, and lowering fixed-count
//! arrays and `choiceDispatchKey` choices.
//!
//! # Key Invariants
//!
//! - **Conservative slot retention**: `collect_live_dispatch_slots` assigns dense
//!   `ValueSlotId` indices strictly to elements referenced by downstream `choiceDispatchKey`
//!   expressions.
//! - **Complete bit verification**: `LowerCtx::sync_trailing_cursor` emits explicit
//!   `SkipCheckedBits` ops for any trailing alignment or skip gap so runtime `LeftoverData`
//!   checks reflect the full wire layout.
//! - **Overflow-safe wire bounds**: `compute_wire_bounds` tracks `(min_bits, exact_bits)`
//!   using checked/saturating arithmetic across sequences, arrays, and choice branches.
//! - **Strict static framing**: dynamic lengths, non-constant occurrence counts, and
//!   unsupported manual alignment produce structured `CapabilityDiagnostic` rejections.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and Skip)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Optional Elements)

extern crate alloc;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use dfdl_core::io::traits::BitOrder;
use dfdl_core::kernel::state::ValueSlotId;
use dfdl_sir::semantic::{
    BackendProfile, CapabilityDiagnostic, CapabilityReport, CapabilityStatus, ChoiceParseDispatch,
    ContentBoundary, ExprOrigin, FramingPlan, PhysicalCodecPlan, SemanticSchema, SemanticTermKind,
    UnsupportedReason,
};
use dfdl_sir::types::{AlignmentKind, NodeId, OccursCountKind};

use super::scalar::build_scalar_op;
use super::{ChoiceBranchOps, ChoiceTagSource, ValidatorOp, WireKind};

/// Builds a single-diagnostic `CapabilityReport` marking `term_id` unsupported under
/// `BackendProfile::PortableBinaryValidator`.
///
/// Used for top-level structural errors detected before or outside `lower_term`.
///
/// # Arguments
///
/// * `term_id` - Schema `NodeId` of the failing term (also recorded as `root_term_id`).
/// * `name` - Local schema name of the term (or `"<missing>"` if unresolved).
/// * `reason` - Specific `UnsupportedReason` explaining why compilation failed.
///
/// # Returns
///
/// A `CapabilityReport` with `status: CapabilityStatus::Unsupported` and one diagnostic.
pub(crate) fn single_reason_report(
    term_id: NodeId,
    name: &str,
    reason: UnsupportedReason,
) -> CapabilityReport {
    CapabilityReport {
        profile: BackendProfile::PortableBinaryValidator,
        root_term_id: term_id,
        status: CapabilityStatus::Unsupported,
        supported_term_count: 0,
        guards: alloc::vec::Vec::new(),
        reasons: alloc::vec![CapabilityDiagnostic {
            term_id,
            term_name: alloc::string::String::from(name),
            reason,
        }],
    }
}

/// Scans the schema expression inventory and assigns dense `ValueSlotId` indices to all
/// scalar target nodes referenced by parsed `choiceDispatchKey` expressions.
///
/// # Arguments
///
/// * `schema` - Lowered `SemanticSchema` whose `expr_inventory()` lists all expressions
///   and resolved path dependencies.
///
/// # Returns
///
/// A `BTreeMap` mapping target `NodeId.0` (`u32`) to dense 0-based `ValueSlotId`s in
/// first-seen inventory order.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceDispatchKey`)
pub(crate) fn collect_live_dispatch_slots(schema: &SemanticSchema) -> BTreeMap<u32, ValueSlotId> {
    let mut map = BTreeMap::new();
    // Iterate deterministically over the schema's expression inventory.
    for entry in schema.expr_inventory() {
        // Only parsed choiceDispatchKey expressions require runtime slot retention;
        // unparsed/constant or non-choice expressions do not allocate slots.
        if entry.origin == ExprOrigin::ChoiceDispatchKey && entry.parsed {
            for pref in &entry.deps.path_refs {
                for &tid in &pref.target_nodes {
                    // Deduplicate shared targets so a node read by multiple choices gets
                    // a single stable ValueSlotId.
                    if !map.contains_key(&tid.0) {
                        let slot = ValueSlotId(map.len() as u32);
                        map.insert(tid.0, slot);
                    }
                }
            }
        }
    }
    map
}

/// Computes `(min_wire_bits, exact_wire_bits)` from the lowered top-level `ops` and
/// final `exit_cursor`.
///
/// Scans top-level `ValidatorOp::TaggedChoice` operations to detect whether any choice
/// branch exits at a different bit offset than `exit_cursor` or another sibling branch.
///
/// # Arguments
///
/// * `ops` - Top-level lowered `ValidatorOp` slice.
/// * `exit_cursor` - Cumulative bit offset reached after lowering the root model group.
///
/// # Returns
///
/// `(min_bits, exact_bits)` in bits, where `exact_bits` is `Some(min_bits)` if there
/// are no choices or every branch ends at `exit_cursor`, and `None` otherwise.
/// Computes `(min_bits, exact_bits)` recursively across `ops`, descending into nested
/// `TaggedChoice` branch op lists so variable-length inner choices never yield a false
/// `exact_wire_bits = Some(...)` (`AUD-F12`).
pub(crate) fn compute_wire_bounds(
    ops: &[ValidatorOp],
    exit_cursor: usize,
) -> (usize, Option<usize>) {
    let mut min_bits = exit_cursor;
    let mut has_choice = false;
    let mut all_equal = true;
    for op in ops {
        if let ValidatorOp::TaggedChoice { branches, .. } = op {
            has_choice = true;
            let mut b_min = usize::MAX;
            let mut b_max = 0usize;
            // Recurse into each branch's op list to capture nested variable-length choices.
            for br in branches {
                let (br_min, br_exact) = compute_wire_bounds(&br.ops, br.end_bit_offset);
                b_min = b_min.min(br_min);
                b_max = b_max.max(br.end_bit_offset);
                if br_exact != Some(exit_cursor) {
                    all_equal = false;
                }
            }
            // Empty branch lists leave bounds untouched; non-empty choices narrow
            // min_bits and invalidate exact_wire_bits if branch lengths diverge.
            if !branches.is_empty() {
                min_bits = min_bits.min(b_min);
                if b_min != b_max || b_min != exit_cursor {
                    all_equal = false;
                }
            }
        }
    }
    // Exact length exists only when no choice exists or all branches align with exit_cursor.
    let exact = if !has_choice || all_equal {
        Some(min_bits)
    } else {
        None
    };
    (min_bits, exact)
}

/// Applies `dfdl:alignment` / `dfdl:alignmentKind` rules to the running bit `cursor`.
///
/// Under `AlignmentKind::Automatic`, advances `cursor` by `alignment_pad_bits(*cursor)`
/// bits. Under `AlignmentKind::Manual`, verifies that `*cursor` is already a multiple
/// of `framing.alignment_bits`, rejecting unaligned layouts at compile time.
///
/// # Arguments
///
/// * `cursor` - Mutable 0-based bit offset updated in place on automatic alignment.
/// * `framing` - Term `FramingPlan` providing `alignment_bits` and `alignment_kind`.
/// * `term_id` - Owning `NodeId` for error reporting.
/// * `name` - Local schema name for error diagnostics.
///
/// # Returns
///
/// `Ok(())` when alignment is satisfied or padding was applied.
///
/// # Errors
///
/// Returns `CapabilityDiagnostic` with `UnsupportedReason::UnalignedFramingOrSkip` when
/// `AlignmentKind::Manual` encounters an unaligned bit cursor.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and `alignmentKind`)
pub(crate) fn apply_alignment(
    cursor: &mut usize,
    framing: &FramingPlan,
    term_id: NodeId,
    name: &str,
) -> Result<(), CapabilityDiagnostic> {
    // 1-bit alignment is always trivially satisfied at any bit boundary.
    if framing.alignment_bits <= 1 {
        return Ok(());
    }
    match framing.alignment_kind {
        AlignmentKind::Manual => {
            // Manual alignment asserts the preceding layout already landed on the boundary;
            // fail compilation rather than emitting runtime alignment errors.
            if framing.is_aligned(*cursor) {
                Ok(())
            } else {
                Err(CapabilityDiagnostic {
                    term_id,
                    term_name: alloc::string::String::from(name),
                    reason: UnsupportedReason::UnalignedFramingOrSkip,
                })
            }
        }
        AlignmentKind::Automatic => {
            // Advance the bit cursor by the deterministic alignment pad bits.
            let pad = framing.alignment_pad_bits(*cursor);
            *cursor = cursor.saturating_add(pad);
            Ok(())
        }
    }
}

/// Mutable lowering state threaded through recursive `lower_term` calls.
///
/// Bundles the immutable semantic schema reference, live choice-dispatch slot map,
/// current bit cursor, emitted validator instructions, and skipped/checked counters
/// to keep `lower_term`'s signature compact and panic-free.
pub(crate) struct LowerCtx<'a> {
    /// Source semantic schema IR being lowered.
    pub(crate) schema: &'a SemanticSchema,
    /// Map from `NodeId.0` to retained `ValueSlotId` for downstream `choiceDispatchKey`.
    pub(crate) live_slots: &'a BTreeMap<u32, ValueSlotId>,
    /// Current static bit offset within the input stream.
    pub(crate) cursor: usize,
    /// Furthest bit offset covered by emitted `ValidatorOp` instructions on the active path (`AUD-C01`).
    pub(crate) verified_cursor: usize,
    /// Active `dfdl:bitOrder` for GFD.240 §11.4 byte-boundary change validation (`AUD-02`).
    pub(crate) current_bit_order: BitOrder,
    /// Accumulated `ValidatorOp` instruction sequence.
    pub(crate) out_ops: Vec<ValidatorOp>,
    /// Count of unreferenced fields lowered to `SkipCheckedBits`.
    pub(crate) skipped_count: usize,
    /// Count of fields/arrays lowered to `CheckScalar` or `FixedArrayLoop`.
    pub(crate) checked_count: usize,
}

impl LowerCtx<'_> {
    /// Emits a `SkipCheckedBits` op covering any unverified framing/skip/alignment gap between
    /// `self.verified_cursor` and `self.cursor` so every execution path verifies every bit (`AUD-C01`).
    pub(super) fn sync_trailing_cursor(&mut self, term_id: NodeId) {
        if self.cursor > self.verified_cursor {
            let bit_length = self.cursor.saturating_sub(self.verified_cursor);
            self.out_ops.push(ValidatorOp::SkipCheckedBits {
                term_id,
                bit_offset: self.verified_cursor,
                bit_length,
            });
            self.skipped_count = self.skipped_count.saturating_add(1);
            self.verified_cursor = self.cursor;
        }
    }
}

/// Recursively lowers a semantic term (`Sequence`, `GroupRef`, `ComplexElement`,
/// `SimpleElement`, or `Choice`) into flat `ValidatorOp` instructions.
///
/// Advances `ctx.cursor` (0-based bit offset) as framing skips, alignment padding, scalar
/// fields, arrays, and choice branches are lowered. Unreferenced, unconstrained
/// fixed integer/`xs:hexBinary` scalars (and aligned arrays thereof) are collapsed into
/// `ValidatorOp::SkipCheckedBits`.
///
/// # Arguments
///
/// * `ctx` - Mutable [`LowerCtx`] carrying schema IR, dispatch slots, cursor, and output ops.
/// * `node_id` - `NodeId` of the term currently being lowered.
/// * `has_trailing_siblings` - `true` when subsequent siblings exist in an enclosing sequence.
///
/// # Returns
///
/// `Ok(())` once `node_id` and its descendants have been lowered into `ctx.out_ops`.
///
/// # Errors
///
/// Returns `CapabilityDiagnostic` if a term is missing, has dynamic occurrence bounds,
/// violates manual alignment, uses unsupported choice dispatch, or has an unsupported
/// simple type / facet / dynamic property.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`leadingSkip`, alignment)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Group references)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Fixed-count arrays)
pub(crate) fn lower_term(
    ctx: &mut LowerCtx<'_>,
    node_id: NodeId,
    has_trailing_siblings: bool,
) -> Result<(), CapabilityDiagnostic> {
    let schema = ctx.schema;
    let term = schema
        .semantic_term(node_id)
        .ok_or_else(|| CapabilityDiagnostic {
            term_id: node_id,
            term_name: alloc::string::String::from("<missing>"),
            reason: UnsupportedReason::MissingTerm(node_id),
        })?;
    let framing = &term.framing;

    // Resolve static occurrence count: only required singletons (1..=1) and fixed-count
    // arrays (min == max > 1 with Fixed or Implicit occursCountKind) are supported.
    let count_for_occ =
        |occ: &dfdl_sir::semantic::OccurrencePlan| -> Result<usize, CapabilityDiagnostic> {
            if occ.min_occurs == 1 && occ.max_occurs == Some(1) {
                Ok(1usize)
            } else if occ.min_occurs > 1
                && occ.max_occurs == Some(occ.min_occurs)
                && matches!(
                    occ.occurs_count_kind,
                    OccursCountKind::Fixed | OccursCountKind::Implicit
                )
            {
                Ok(occ.min_occurs)
            } else {
                Err(CapabilityDiagnostic {
                    term_id: node_id,
                    term_name: term.name.local_name.clone(),
                    reason: UnsupportedReason::VariableOrDynamicOccurs,
                })
            }
        };

    // Helper enforcing GFD.240 §11.4 byte-boundary check AFTER leadingSkip + alignment (`AUD-H04`).
    let check_bit_order_switch = |ctx: &mut LowerCtx<'_>| -> Result<(), CapabilityDiagnostic> {
        if framing.bit_order != ctx.current_bit_order {
            if !ctx.cursor.is_multiple_of(8) {
                return Err(CapabilityDiagnostic {
                    term_id: node_id,
                    term_name: term.name.local_name.clone(),
                    reason: UnsupportedReason::UnsupportedByteOrBitOrder,
                });
            }
            ctx.current_bit_order = framing.bit_order;
        }
        Ok(())
    };

    match &term.kind {
        SemanticTermKind::Sequence(seq_plan) => {
            // Apply sequence-level alignment before checking bitOrder switch and lowering members.
            apply_alignment(&mut ctx.cursor, framing, node_id, &term.name.local_name)?;
            check_bit_order_switch(ctx)?;
            let last_idx = seq_plan.members.len().saturating_sub(1);
            for (idx, mp) in seq_plan.members.iter().enumerate() {
                let member_has_trailing = has_trailing_siblings || idx < last_idx;
                lower_term(ctx, mp.member_id, member_has_trailing)?;
            }
            Ok(())
        }
        SemanticTermKind::GroupRef(gref) => {
            // Transparent group references bypass intermediate wrapper alignment and jump
            // directly to `ultimate_target`; non-transparent refs align first.
            let target = if gref.is_transparent {
                gref.ultimate_target
            } else {
                gref.immediate_target
            };
            if !gref.is_transparent {
                apply_alignment(&mut ctx.cursor, framing, node_id, &term.name.local_name)?;
            }
            check_bit_order_switch(ctx)?;
            lower_term(ctx, target, has_trailing_siblings)
        }
        SemanticTermKind::ComplexElement {
            child_id,
            occurrence,
            ..
        } => {
            // Fail-closed on explicit-length complex elements (`FixedBits`, `FixedChars`, `ExplicitExpr`, etc.):
            // allow `Implicit` and inherited `ExplicitUnspecified` (`AUD-02`).
            if !matches!(
                framing.content_boundary,
                ContentBoundary::Implicit | ContentBoundary::ExplicitUnspecified
            ) {
                return Err(CapabilityDiagnostic {
                    term_id: node_id,
                    term_name: term.name.local_name.clone(),
                    reason: UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
                });
            }
            // Unroll fixed-count complex elements in place so each occurrence applies
            // its own leadingSkip, alignment, and child offsets statically.
            let count = count_for_occ(occurrence)?;
            for i in 0..count {
                // DFDL §12.1: leadingSkip precedes alignment fill on each element.
                if framing.leading_skip_bits > 0 {
                    ctx.cursor = ctx.cursor.saturating_add(framing.leading_skip_bits);
                }
                apply_alignment(&mut ctx.cursor, framing, node_id, &term.name.local_name)?;
                check_bit_order_switch(ctx)?;
                let occ_has_trailing = has_trailing_siblings || i.saturating_add(1) < count;
                lower_term(ctx, *child_id, occ_has_trailing)?;
            }
            Ok(())
        }
        SemanticTermKind::SimpleElement {
            simple_type,
            codec,
            occurrence,
            validation,
            ..
        } => {
            let count = count_for_occ(occurrence)?;
            // Reject fixed simple arrays with `leadingSkip > 0` (avoids dropping skip on
            // occurrences `1..count`, `AUD-02`).
            if count > 1 && framing.leading_skip_bits > 0 {
                return Err(CapabilityDiagnostic {
                    term_id: node_id,
                    term_name: term.name.local_name.clone(),
                    reason: UnsupportedReason::UnalignedFramingOrSkip,
                });
            }
            // Apply leadingSkip and alignment before checking bitOrder switch and occurrence 0.
            if framing.leading_skip_bits > 0 {
                ctx.cursor = ctx.cursor.saturating_add(framing.leading_skip_bits);
            }
            apply_alignment(&mut ctx.cursor, framing, node_id, &term.name.local_name)?;
            check_bit_order_switch(ctx)?;

            // Enforce 8-bit Mandatory Text Alignment before ASCII strings (`AUD-02`).
            let is_ascii_codec = matches!(codec, PhysicalCodecPlan::TextString { .. })
                || matches!(
                    codec,
                    PhysicalCodecPlan::RepType { wire_plan, .. }
                        if matches!(wire_plan.as_ref(), PhysicalCodecPlan::TextString { .. })
                );
            if is_ascii_codec && !ctx.cursor.is_multiple_of(8) {
                if framing.alignment_kind == dfdl_sir::types::AlignmentKind::Automatic {
                    let rem = ctx.cursor % 8;
                    ctx.cursor = ctx.cursor.saturating_add(8usize.saturating_sub(rem));
                } else {
                    return Err(CapabilityDiagnostic {
                        term_id: node_id,
                        term_name: term.name.local_name.clone(),
                        reason: UnsupportedReason::UnalignedFramingOrSkip,
                    });
                }
            }

            // Check whether a downstream choiceDispatchKey requires retaining this field.
            let retain_slot = ctx.live_slots.get(&node_id.0).copied();
            let scalar_template = build_scalar_op(
                ctx,
                term,
                *simple_type,
                framing,
                codec,
                validation,
                retain_slot,
            )?;
            let bit_len = scalar_template.bit_length;
            // `HexBinary` and `AsciiString` slice `input` by `abs_start / 8`, so require exact
            // byte alignment (`AUD-02`).
            if matches!(
                scalar_template.wire_kind,
                WireKind::HexBinary | WireKind::AsciiString
            ) && !ctx.cursor.is_multiple_of(8)
            {
                return Err(CapabilityDiagnostic {
                    term_id: node_id,
                    term_name: term.name.local_name.clone(),
                    reason: UnsupportedReason::UnalignedFramingOrSkip,
                });
            }
            // Only unreferenced, unconstrained Int and HexBinary scalars can be skipped
            // safely; Float/Bool/AsciiString have bit-pattern/encoding invariants to check.
            let can_skip = retain_slot.is_none()
                && matches!(
                    scalar_template.wire_kind,
                    WireKind::Int { .. } | WireKind::HexBinary
                )
                && scalar_template.fixed.is_none()
                && scalar_template.enumeration.is_none()
                && scalar_template.range.is_none()
                && scalar_template.rep_values.is_none();

            if count == 1 {
                // Singleton scalar: emit SkipCheckedBits if skip-eligible, else CheckScalar.
                if can_skip {
                    ctx.out_ops.push(ValidatorOp::SkipCheckedBits {
                        term_id: node_id,
                        bit_offset: ctx.cursor,
                        bit_length: bit_len,
                    });
                    ctx.skipped_count = ctx.skipped_count.saturating_add(1);
                } else {
                    ctx.out_ops.push(ValidatorOp::CheckScalar(scalar_template));
                    ctx.checked_count = ctx.checked_count.saturating_add(1);
                }
                ctx.cursor = ctx.cursor.saturating_add(bit_len);
                ctx.verified_cursor = ctx.verified_cursor.max(ctx.cursor);
                Ok(())
            } else if can_skip && framing.is_aligned(ctx.cursor.saturating_add(bit_len)) {
                // Fixed array where every element is skip-eligible and has zero inter-element
                // padding: collapse the entire array into one contiguous SkipCheckedBits op.
                let total_bits = bit_len.saturating_mul(count);
                ctx.out_ops.push(ValidatorOp::SkipCheckedBits {
                    term_id: node_id,
                    bit_offset: ctx.cursor,
                    bit_length: total_bits,
                });
                ctx.skipped_count = ctx.skipped_count.saturating_add(1);
                ctx.cursor = ctx.cursor.saturating_add(total_bits);
                ctx.verified_cursor = ctx.verified_cursor.max(ctx.cursor);
                Ok(())
            } else {
                // Fixed array requiring per-element checks or inter-element alignment padding.
                // Compute uniform per-element stride matching alignment if automatic.
                let mut elem_end = ctx.cursor.saturating_add(bit_len);
                apply_alignment(&mut elem_end, framing, node_id, &term.name.local_name)?;
                let elem_stride = elem_end.saturating_sub(ctx.cursor);
                if matches!(
                    scalar_template.wire_kind,
                    WireKind::HexBinary | WireKind::AsciiString
                ) && !elem_stride.is_multiple_of(8)
                {
                    return Err(CapabilityDiagnostic {
                        term_id: node_id,
                        term_name: term.name.local_name.clone(),
                        reason: UnsupportedReason::UnalignedFramingOrSkip,
                    });
                }
                // Store 0 as the relative offset in elem_op; the runtime adds i * elem_stride
                // to start_bit_offset on each iteration.
                let mut rel_template = scalar_template;
                rel_template.bit_offset = 0;
                ctx.out_ops.push(ValidatorOp::FixedArrayLoop {
                    term_id: node_id,
                    count,
                    start_bit_offset: ctx.cursor,
                    elem_bit_stride: elem_stride,
                    elem_op: rel_template,
                });
                ctx.checked_count = ctx.checked_count.saturating_add(1);
                // Do NOT add trailing alignment after the last array element (DFDL §12.1).
                ctx.cursor = ctx
                    .cursor
                    .saturating_add(elem_stride.saturating_mul(count.saturating_sub(1)))
                    .saturating_add(bit_len);
                ctx.verified_cursor = ctx.verified_cursor.max(ctx.cursor);
                Ok(())
            }
        }
        SemanticTermKind::Choice(choice_plan) => {
            // Align the cursor before checking bitOrder switch, lookahead offsets, or branch starts.
            apply_alignment(&mut ctx.cursor, framing, node_id, &term.name.local_name)?;
            check_bit_order_switch(ctx)?;

            let disallow_coercion = schema.tunables().disallow_expression_result_coercion;
            // Resolve the integer discriminator source: either a bounded lookahead or a
            // previously retained scalar slot referenced by choiceDispatchKey.
            let tag_source = match &choice_plan.parse_dispatch {
                ChoiceParseDispatch::Direct {
                    lookahead: Some(la),
                    ..
                } => {
                    if disallow_coercion && !la.cast_to_string {
                        return Err(CapabilityDiagnostic {
                            term_id: node_id,
                            term_name: term.name.local_name.clone(),
                            reason: UnsupportedReason::UnsupportedChoiceDispatch,
                        });
                    }
                    ChoiceTagSource::LookAheadBits {
                        bit_offset: ctx.cursor.saturating_add(la.offset_bits),
                        bit_count: la.bit_count,
                        bit_order: la.bit_order,
                        byte_order: la.byte_order,
                    }
                }
                ChoiceParseDispatch::Direct { .. } => {
                    // Locate the parsed ChoiceDispatchKey entry and ensure its AST is a direct
                    // path or `xs:string(<path>)` with no arithmetic/operator wrapper (`VAL-2`).
                    let entry = schema
                        .expr_plan(node_id)
                        .into_iter()
                        .flat_map(|ep| ep.expr_ids.iter().copied())
                        .filter_map(|eid| schema.expr_entry(eid))
                        .find(|e| e.origin == ExprOrigin::ChoiceDispatchKey && e.parsed)
                        .ok_or_else(|| CapabilityDiagnostic {
                            term_id: node_id,
                            term_name: term.name.local_name.clone(),
                            reason: UnsupportedReason::UnsupportedChoiceDispatch,
                        })?;
                    let is_direct_ast = entry.ast.as_ref().is_some_and(|ast| {
                        if disallow_coercion {
                            dfdl_sir::semantic::capability::is_string_wrapped_dispatch_key_ast(ast)
                        } else {
                            dfdl_sir::semantic::capability::is_direct_dispatch_key_ast(ast)
                        }
                    });
                    if !is_direct_ast {
                        return Err(CapabilityDiagnostic {
                            term_id: node_id,
                            term_name: term.name.local_name.clone(),
                            reason: UnsupportedReason::UnsupportedChoiceDispatch,
                        });
                    }
                    let target_id = entry
                        .deps
                        .path_refs
                        .first()
                        .and_then(|pr| pr.target_nodes.first().copied())
                        .ok_or_else(|| CapabilityDiagnostic {
                            term_id: node_id,
                            term_name: term.name.local_name.clone(),
                            reason: UnsupportedReason::UnsupportedChoiceDispatch,
                        })?;
                    // Fail closed on `dfdlx:repType` dispatch targets: validator retains raw wire
                    // codes rather than mapped logical enum values (`AUD-H02`).
                    let target_is_direct_int = schema.semantic_term(target_id).is_some_and(|t| {
                        matches!(
                            &t.kind,
                            SemanticTermKind::SimpleElement {
                                codec: PhysicalCodecPlan::BinaryStandardInt { .. },
                                ..
                            }
                        )
                    });
                    if !target_is_direct_int {
                        return Err(CapabilityDiagnostic {
                            term_id: node_id,
                            term_name: term.name.local_name.clone(),
                            reason: UnsupportedReason::UnsupportedChoiceDispatch,
                        });
                    }
                    let slot = ctx.live_slots.get(&target_id.0).copied().ok_or_else(|| {
                        CapabilityDiagnostic {
                            term_id: node_id,
                            term_name: term.name.local_name.clone(),
                            reason: UnsupportedReason::UnsupportedChoiceDispatch,
                        }
                    })?;
                    ChoiceTagSource::Slot(slot)
                }
                ChoiceParseDispatch::Sequential { .. } => {
                    // Speculative sequential choice backtracking is not supported by this plan.
                    return Err(CapabilityDiagnostic {
                        term_id: node_id,
                        term_name: term.name.local_name.clone(),
                        reason: UnsupportedReason::UnsupportedChoiceDispatch,
                    });
                }
            };

            // Extract the direct-dispatch key map and key-range list.
            let mut branch_ops = Vec::with_capacity(choice_plan.branches.len());
            let (exact_key_map, key_ranges_list) = match &choice_plan.parse_dispatch {
                ChoiceParseDispatch::Direct {
                    exact_keys,
                    key_ranges,
                    ..
                } => (exact_keys, key_ranges),
                ChoiceParseDispatch::Sequential { .. } => {
                    return Err(CapabilityDiagnostic {
                        term_id: node_id,
                        term_name: term.name.local_name.clone(),
                        reason: UnsupportedReason::UnsupportedChoiceDispatch,
                    });
                }
            };

            for bp in &choice_plan.branches {
                // Collect and parse every exact integer key targeting this branch.
                let mut exact_keys = Vec::new();
                for (k_str, &target_bid) in exact_key_map {
                    if target_bid == bp.branch_id {
                        let trimmed = k_str.trim();
                        let parsed = trimmed.parse::<i128>().map_err(|_| CapabilityDiagnostic {
                            term_id: node_id,
                            term_name: term.name.local_name.clone(),
                            reason: UnsupportedReason::UnsupportedChoiceDispatch,
                        })?;
                        // Require canonical decimal string so `"01"` / `"+1"` are never conflated
                        // with `"1"` during integer dispatch (`AUD-H04`).
                        if trimmed != alloc::format!("{parsed}") {
                            return Err(CapabilityDiagnostic {
                                term_id: node_id,
                                term_name: term.name.local_name.clone(),
                                reason: UnsupportedReason::UnsupportedChoiceDispatch,
                            });
                        }
                        if !exact_keys.contains(&parsed) {
                            exact_keys.push(parsed);
                        }
                    }
                }
                // Fall back to the pre-extracted single-byte tag if no exact_keys matched.
                if exact_keys.is_empty() {
                    if let Some(tag) = bp.single_byte_tag {
                        exact_keys.push(i128::from(tag));
                    }
                }
                // Gather inclusive [min, max] integer key ranges targeting this branch.
                let mut key_ranges = Vec::new();
                for kr in key_ranges_list {
                    if kr.branch_id == bp.branch_id {
                        key_ranges.push((kr.min, kr.max));
                    }
                }

                // Lower each branch in an isolated cursor/op buffer starting at the shared
                // choice entry cursor, preserving accumulated skipped/checked counts and bitOrder.
                let mut branch_ctx = LowerCtx {
                    schema,
                    live_slots: ctx.live_slots,
                    cursor: ctx.cursor,
                    verified_cursor: ctx.verified_cursor,
                    current_bit_order: ctx.current_bit_order,
                    out_ops: Vec::new(),
                    skipped_count: ctx.skipped_count,
                    checked_count: ctx.checked_count,
                };
                lower_term(&mut branch_ctx, bp.branch_id, has_trailing_siblings)?;
                // Verify any trailing skip/alignment bits at the end of this branch (`AUD-C01`).
                branch_ctx.sync_trailing_cursor(bp.branch_id);
                if has_trailing_siblings && branch_ctx.current_bit_order != ctx.current_bit_order {
                    return Err(CapabilityDiagnostic {
                        term_id: node_id,
                        term_name: term.name.local_name.clone(),
                        reason: UnsupportedReason::UnsupportedByteOrBitOrder,
                    });
                }
                ctx.skipped_count = branch_ctx.skipped_count;
                ctx.checked_count = branch_ctx.checked_count;
                branch_ops.push(ChoiceBranchOps {
                    exact_keys,
                    key_ranges,
                    ops: branch_ctx.out_ops,
                    end_bit_offset: branch_ctx.cursor,
                });
            }

            // Variable-length choices (including nested choices) with trailing siblings cannot be
            // represented with a single static cursor offset (`VAL-1` / `AUD-F12`).
            let mut min_end = usize::MAX;
            let mut max_end = 0usize;
            let mut has_nested_var = false;
            for b in &branch_ops {
                let (b_min, b_exact) = compute_wire_bounds(&b.ops, b.end_bit_offset);
                min_end = min_end.min(b_min);
                max_end = max_end.max(b.end_bit_offset);
                if b_exact.is_none() {
                    has_nested_var = true;
                }
            }
            if branch_ops.is_empty() {
                min_end = ctx.cursor;
                max_end = ctx.cursor;
            }
            if has_trailing_siblings && (min_end != max_end || has_nested_var) {
                return Err(CapabilityDiagnostic {
                    term_id: node_id,
                    term_name: term.name.local_name.clone(),
                    reason: UnsupportedReason::UnsupportedChoiceDispatch,
                });
            }
            ctx.cursor = min_end;
            ctx.verified_cursor = min_end;
            ctx.out_ops.push(ValidatorOp::TaggedChoice {
                choice_term_id: node_id,
                tag_source,
                branches: branch_ops,
            });
            Ok(())
        }
    }
}
