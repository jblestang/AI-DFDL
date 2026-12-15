//! Validator execution plan compiler ([`ValidatorPlan`]) lowered from Semantic IR.
//!
//! Enforces [`BackendProfile::PortableBinaryValidator`] before planning, assigns dense
//! [`ValueSlotId`] indices solely to scalar elements needed by downstream `choiceDispatchKey`
//! expressions, and safely skips decoding unconstrained, unreferenced fixed binary fields
//! while still bounds-checking every skipped bit.

extern crate alloc;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::infoset::{DfdlSimpleType, DfdlValue};
use crate::io::traits::{BitOrder, ByteOrder};
use crate::kernel::state::ValueSlotId;
use crate::schema::ir::{
    AlignmentKind, BinaryBooleanRep, CompiledSchema, CompiledTerm, CompiledType, DfdlProp,
    NodeId, OccursCountKind, TermKind,
};
use crate::schema::semantic::{
    BackendProfile, CapabilityDiagnostic, CapabilityReport, CapabilityStatus, ChoiceParseDispatch,
    CompiledValidationPlan, ExprOrigin, FramingPlan, LoweredValidationConstraints,
    PhysicalCodecPlan, UnsupportedReason,
};

/// Wire decoding strategy for a validated scalar field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireKind {
    /// Two's-complement (`signed: true`) or unsigned binary integer (1..=64 bits).
    Int {
        /// Whether the physical wire value uses two's-complement sign extension.
        signed: bool,
    },
    /// IEEE 754 32-bit binary float.
    Float32,
    /// IEEE 754 64-bit binary double.
    Float64,
    /// Fixed-width binary boolean with configured true/false integer reps.
    Bool {
        /// Representation value(s) interpreted as `true`.
        true_rep: BinaryBooleanRep,
        /// Representation value(s) interpreted as `false`.
        false_rep: BinaryBooleanRep,
    },
    /// Byte-aligned fixed-length opaque `xs:hexBinary`.
    HexBinary,
    /// Byte-aligned fixed-length `US-ASCII` string (validates 7-bit ASCII invariant).
    AsciiString,
}

/// Precompiled scalar constant used for `fixed`, `enumeration`, and `repValues` checks.
#[derive(Debug, Clone, PartialEq)]
pub enum ScalarConst {
    /// Integer or bit-pattern constant.
    Int(i128),
    /// IEEE 754 floating-point constant.
    Float(f64),
    /// Boolean constant.
    Bool(bool),
    /// Exact byte constant for fixed `xs:hexBinary`.
    Bytes(Vec<u8>),
    /// Exact ASCII byte constant for fixed `xs:string`.
    Text(Vec<u8>),
}

/// Precompiled inclusive/exclusive numeric bounds extracted from XSD restriction facets.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScalarRange {
    /// Integer inclusive lower bound (`xs:minInclusive`).
    pub min_i128_inc: Option<i128>,
    /// Integer inclusive upper bound (`xs:maxInclusive`).
    pub max_i128_inc: Option<i128>,
    /// Integer exclusive lower bound (`xs:minExclusive`).
    pub min_i128_exc: Option<i128>,
    /// Integer exclusive upper bound (`xs:maxExclusive`).
    pub max_i128_exc: Option<i128>,
    /// Float inclusive lower bound (`xs:minInclusive`).
    pub min_f64_inc: Option<f64>,
    /// Float inclusive upper bound (`xs:maxInclusive`).
    pub max_f64_inc: Option<f64>,
    /// Float exclusive lower bound (`xs:minExclusive`).
    pub min_f64_exc: Option<f64>,
    /// Float exclusive upper bound (`xs:maxExclusive`).
    pub max_f64_exc: Option<f64>,
}

impl ScalarRange {
    /// Returns `true` when at least one numeric bound is active.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.min_i128_inc.is_some()
            || self.max_i128_inc.is_some()
            || self.min_i128_exc.is_some()
            || self.max_i128_exc.is_some()
            || self.min_f64_inc.is_some()
            || self.max_f64_inc.is_some()
            || self.min_f64_exc.is_some()
            || self.max_f64_exc.is_some()
    }
}

/// Self-contained scalar extraction and constraint check plan.
#[derive(Debug, Clone, PartialEq)]
pub struct ScalarCheckOp {
    /// Owning schema element `NodeId`.
    pub term_id: NodeId,
    /// Exact 0-based start bit offset in the active layout.
    pub bit_offset: usize,
    /// Fixed wire width in bits.
    pub bit_length: usize,
    /// Wire byte order (`BigEndian` or `LittleEndian`).
    pub byte_order: ByteOrder,
    /// Wire bit order (`MostSignificantBitFirst` or `LeastSignificantBitFirst`).
    pub bit_order: BitOrder,
    /// Physical wire representation decoder kind.
    pub wire_kind: WireKind,
    /// Optional slot where decoded value must be retained for downstream `choiceDispatchKey`.
    pub retain_slot: Option<ValueSlotId>,
    /// Precompiled `xs:element/@fixed` constraint.
    pub fixed: Option<ScalarConst>,
    /// Precompiled `xs:enumeration` allowed values.
    pub enumeration: Option<Vec<ScalarConst>>,
    /// Precompiled numeric range facet constraints.
    pub range: Option<ScalarRange>,
    /// Normative `dfdlx:repValues` allowed integer wire codes (`InvalidRepValue` processing error).
    pub rep_values: Option<Vec<i128>>,
}

/// Choice discriminator value source for [`ValidatorOp::TaggedChoice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceTagSource {
    /// Tag read from a retained prior scalar element's [`ValueSlotId`].
    Slot(ValueSlotId),
    /// 8-bit unsigned lookahead tag at `bit_offset` (`dfdlx:lookAhead(0, 8)`).
    LookAheadByte(usize),
}

/// One statically planned choice branch in a [`ValidatorOp::TaggedChoice`].
#[derive(Debug, Clone, PartialEq)]
pub struct ChoiceBranchOps {
    /// Exact integer dispatch keys mapped to this branch.
    pub exact_keys: Vec<i128>,
    /// Inclusive integer key ranges (`[min, max]`) mapped to this branch.
    pub key_ranges: Vec<(i128, i128)>,
    /// Sequential operations validating this branch.
    pub ops: Vec<ValidatorOp>,
    /// Total consumed wire bit cursor at branch exit (before alignment/skip beyond branch).
    pub end_bit_offset: usize,
}

/// High-speed validation instruction generated by [`ValidatorPlan::compile_subtree`].
#[derive(Debug, Clone, PartialEq)]
pub enum ValidatorOp {
    /// Unreferenced, unconstrained fixed binary integer/hex field: verify wire bounds only.
    SkipCheckedBits {
        /// Owning element `NodeId`.
        term_id: NodeId,
        /// Exact 0-based start bit offset.
        bit_offset: usize,
        /// Exact bit span checked against input buffer length.
        bit_length: usize,
    },
    /// Decode/check one scalar field and optionally store it into `retain_slot`.
    CheckScalar(ScalarCheckOp),
    /// Validate a fixed-count scalar array in a tight loop.
    FixedArrayLoop {
        /// Owning element `NodeId`.
        term_id: NodeId,
        /// Exact fixed occurrence count (`>= 2`).
        count: usize,
        /// Starting 0-based bit offset of element 0.
        start_bit_offset: usize,
        /// Fixed stride in bits between consecutive array occurrences.
        elem_bit_stride: usize,
        /// Per-element check template (`bit_offset` relative to occurrence start).
        elem_op: ScalarCheckOp,
    },
    /// Dispatch across statically analyzed choice branches via retained slot or 1-byte lookahead.
    TaggedChoice {
        /// Owning choice `NodeId`.
        choice_term_id: NodeId,
        /// Source of integer branch discriminator tag.
        tag_source: ChoiceTagSource,
        /// Candidate branches evaluated for key match.
        branches: Vec<ChoiceBranchOps>,
    },
}

/// Compiled fixed-binary validation plan derived from validated Semantic IR.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatorPlan {
    root_term_id: NodeId,
    ops: Vec<ValidatorOp>,
    min_wire_bits: usize,
    exact_wire_bits: Option<usize>,
    slot_count: usize,
    skipped_field_count: usize,
    checked_field_count: usize,
}

impl ValidatorPlan {
    /// Compiles a validation plan for the schema's root element.
    ///
    /// # Errors
    /// Returns [`CapabilityReport`] if the root subtree uses constructs outside the
    /// [`BackendProfile::PortableBinaryValidator`] capability subset.
    pub fn compile(schema: &CompiledSchema) -> Result<Self, CapabilityReport> {
        Self::compile_subtree(schema, schema.root_element_id())
    }

    /// Compiles a validation plan for the complex element subtree rooted at `root_id`.
    ///
    /// # Errors
    /// Returns [`CapabilityReport`] if `root_id` or its descendants cannot be lowered safely.
    pub fn compile_subtree(
        schema: &CompiledSchema,
        root_id: NodeId,
    ) -> Result<Self, CapabilityReport> {
        let report = schema.check_subtree_capability(root_id, BackendProfile::PortableBinaryValidator);
        if !report.is_supported() {
            return Err(report);
        }

        let live_slots = collect_live_dispatch_slots(schema);
        let root_term = schema
            .get_term(root_id)
            .ok_or_else(|| single_reason_report(root_id, "<missing>", UnsupportedReason::MissingTerm(root_id)))?;
        let child_id = match &root_term.kind {
            TermKind::Element(el) => match el.type_ir {
                CompiledType::Complex(cid) => cid,
                CompiledType::Simple(_) => {
                    let root_len_kind = schema
                        .framing_plan(root_id)
                        .map_or(crate::schema::ir::LengthKind::Implicit, |f| f.length_kind);
                    return Err(single_reason_report(
                        root_id,
                        &el.name.local_name,
                        UnsupportedReason::UnsupportedLengthKind(root_len_kind),
                    ));
                }
            },
            _ => {
                return Err(single_reason_report(
                    root_id,
                    &root_term.name.local_name,
                    UnsupportedReason::MissingSemanticPlan(root_id),
                ));
            }
        };

        let mut ops = Vec::new();
        let mut cursor = 0usize;
        let mut skipped_field_count = 0usize;
        let mut checked_field_count = 0usize;

        lower_term(
            schema,
            child_id,
            &live_slots,
            &mut cursor,
            &mut ops,
            &mut skipped_field_count,
            &mut checked_field_count,
        )
        .map_err(|diag| CapabilityReport {
            profile: BackendProfile::PortableBinaryValidator,
            root_term_id: root_id,
            status: CapabilityStatus::Unsupported,
            supported_term_count: 0,
            guards: alloc::vec::Vec::new(),
            reasons: alloc::vec![diag],
        })?;

        let (min_wire_bits, exact_wire_bits) = compute_wire_bounds(&ops, cursor);

        Ok(Self {
            root_term_id: root_id,
            ops,
            min_wire_bits,
            exact_wire_bits,
            slot_count: live_slots.len(),
            skipped_field_count,
            checked_field_count,
        })
    }

    /// Root complex element `NodeId` of this validation plan.
    #[inline]
    #[must_use]
    pub const fn root_term_id(&self) -> NodeId {
        self.root_term_id
    }

    /// Compiled top-level validation operations.
    #[inline]
    #[must_use]
    pub fn ops(&self) -> &[ValidatorOp] {
        &self.ops
    }

    /// Minimum number of bits required across all execution paths.
    #[inline]
    #[must_use]
    pub const fn min_wire_bits(&self) -> usize {
        self.min_wire_bits
    }

    /// Exact bit length when the message has fixed layout across every path.
    #[inline]
    #[must_use]
    pub const fn exact_wire_bits(&self) -> Option<usize> {
        self.exact_wire_bits
    }

    /// Number of runtime [`ValueSlotId`] slots needed by `choiceDispatchKey` consumers.
    #[inline]
    #[must_use]
    pub const fn slot_count(&self) -> usize {
        self.slot_count
    }

    /// Number of scalar/array operations compiled to skip-only bounds checks (`SkipCheckedBits`).
    #[inline]
    #[must_use]
    pub const fn skipped_field_count(&self) -> usize {
        self.skipped_field_count
    }

    /// Number of scalar/array operations requiring value extraction or validation.
    #[inline]
    #[must_use]
    pub const fn checked_field_count(&self) -> usize {
        self.checked_field_count
    }
}

fn single_reason_report(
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

fn collect_live_dispatch_slots(schema: &CompiledSchema) -> BTreeMap<u32, ValueSlotId> {
    let mut map = BTreeMap::new();
    for entry in schema.expr_inventory() {
        if entry.origin == ExprOrigin::ChoiceDispatchKey && entry.parsed {
            for pref in &entry.deps.path_refs {
                for &tid in &pref.target_nodes {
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

fn compute_wire_bounds(ops: &[ValidatorOp], exit_cursor: usize) -> (usize, Option<usize>) {
    let mut min_bits = exit_cursor;
    let mut has_choice = false;
    let mut all_equal = true;
    for op in ops {
        if let ValidatorOp::TaggedChoice { branches, .. } = op {
            has_choice = true;
            let mut b_min = usize::MAX;
            let mut b_max = 0usize;
            for br in branches {
                b_min = b_min.min(br.end_bit_offset);
                b_max = b_max.max(br.end_bit_offset);
            }
            if !branches.is_empty() {
                min_bits = min_bits.min(b_min);
                if b_min != b_max || b_min != exit_cursor {
                    all_equal = false;
                }
            }
        }
    }
    let exact = if !has_choice || all_equal {
        Some(min_bits)
    } else {
        None
    };
    (min_bits, exact)
}

fn apply_alignment(
    cursor: &mut usize,
    framing: &FramingPlan,
    term_id: NodeId,
    name: &str,
) -> Result<(), CapabilityDiagnostic> {
    if framing.alignment_bits <= 1 {
        return Ok(());
    }
    match framing.alignment_kind {
        AlignmentKind::Manual => {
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
            let pad = framing.alignment_pad_bits(*cursor);
            *cursor = cursor.saturating_add(pad);
            Ok(())
        }
    }
}

fn lower_term(
    schema: &CompiledSchema,
    node_id: NodeId,
    live_slots: &BTreeMap<u32, ValueSlotId>,
    cursor: &mut usize,
    out_ops: &mut Vec<ValidatorOp>,
    skipped_count: &mut usize,
    checked_count: &mut usize,
) -> Result<(), CapabilityDiagnostic> {
    let term = schema.get_term(node_id).ok_or_else(|| CapabilityDiagnostic {
        term_id: node_id,
        term_name: alloc::string::String::from("<missing>"),
        reason: UnsupportedReason::MissingTerm(node_id),
    })?;
    let framing = schema.framing_plan(node_id).ok_or_else(|| CapabilityDiagnostic {
        term_id: node_id,
        term_name: term.name.local_name.clone(),
        reason: UnsupportedReason::MissingSemanticPlan(node_id),
    })?;

    match &term.kind {
        TermKind::Sequence(seq) => {
            apply_alignment(cursor, framing, node_id, &term.name.local_name)?;
            for &member_id in &seq.members {
                lower_term(
                    schema,
                    member_id,
                    live_slots,
                    cursor,
                    out_ops,
                    skipped_count,
                    checked_count,
                )?;
            }
            Ok(())
        }
        TermKind::GroupRef(tid) => {
            let target = schema
                .group_ref_plan(node_id)
                .filter(|g| g.is_transparent)
                .map_or(*tid, |g| g.ultimate_target);
            if !schema
                .group_ref_plan(node_id)
                .is_some_and(|g| g.is_transparent)
            {
                apply_alignment(cursor, framing, node_id, &term.name.local_name)?;
            }
            lower_term(
                schema,
                target,
                live_slots,
                cursor,
                out_ops,
                skipped_count,
                checked_count,
            )
        }
        TermKind::Element(elem) => {
            let count = if let Some(occ) = schema.occurrence_plan(node_id) {
                if occ.min_occurs == 1 && occ.max_occurs == Some(1) {
                    1usize
                } else if occ.min_occurs > 1
                    && occ.max_occurs == Some(occ.min_occurs)
                    && matches!(
                        occ.occurs_count_kind,
                        OccursCountKind::Fixed | OccursCountKind::Implicit
                    )
                {
                    occ.min_occurs
                } else {
                    return Err(CapabilityDiagnostic {
                        term_id: node_id,
                        term_name: elem.name.local_name.clone(),
                        reason: UnsupportedReason::VariableOrDynamicOccurs,
                    });
                }
            } else {
                elem.min_occurs.max(1)
            };

            match &elem.type_ir {
                CompiledType::Complex(cid) => {
                    for _ in 0..count {
                        if framing.leading_skip_bits > 0 {
                            *cursor = cursor.saturating_add(framing.leading_skip_bits);
                        }
                        apply_alignment(cursor, framing, node_id, &elem.name.local_name)?;
                        lower_term(
                            schema,
                            *cid,
                            live_slots,
                            cursor,
                            out_ops,
                            skipped_count,
                            checked_count,
                        )?;
                    }
                    Ok(())
                }
                CompiledType::Simple(st) => {
                    if framing.leading_skip_bits > 0 {
                        *cursor = cursor.saturating_add(framing.leading_skip_bits);
                    }
                    apply_alignment(cursor, framing, node_id, &elem.name.local_name)?;

                    let codec = schema.codec_plan(node_id).ok_or_else(|| CapabilityDiagnostic {
                        term_id: node_id,
                        term_name: elem.name.local_name.clone(),
                        reason: UnsupportedReason::MissingSemanticPlan(node_id),
                    })?;
                    let vplan = schema.validation_plan(node_id).ok_or_else(|| CapabilityDiagnostic {
                        term_id: node_id,
                        term_name: elem.name.local_name.clone(),
                        reason: UnsupportedReason::MissingSemanticPlan(node_id),
                    })?;
                    let retain_slot = live_slots.get(&node_id.0).copied();
                    let scalar_template =
                        build_scalar_op(term, *st, framing, codec, vplan, *cursor, retain_slot)?;
                    let bit_len = scalar_template.bit_length;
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
                        if can_skip {
                            out_ops.push(ValidatorOp::SkipCheckedBits {
                                term_id: node_id,
                                bit_offset: *cursor,
                                bit_length: bit_len,
                            });
                            *skipped_count = skipped_count.saturating_add(1);
                        } else {
                            out_ops.push(ValidatorOp::CheckScalar(scalar_template));
                            *checked_count = checked_count.saturating_add(1);
                        }
                        *cursor = cursor.saturating_add(bit_len);
                        Ok(())
                    } else if can_skip && framing.is_aligned((*cursor).saturating_add(bit_len)) {
                        let total_bits = bit_len.saturating_mul(count);
                        out_ops.push(ValidatorOp::SkipCheckedBits {
                            term_id: node_id,
                            bit_offset: *cursor,
                            bit_length: total_bits,
                        });
                        *skipped_count = skipped_count.saturating_add(1);
                        *cursor = cursor.saturating_add(total_bits);
                        Ok(())
                    } else {
                        // Compute uniform per-element stride matching alignment if automatic.
                        let mut elem_end = (*cursor).saturating_add(bit_len);
                        apply_alignment(&mut elem_end, framing, node_id, &elem.name.local_name)?;
                        let elem_stride = elem_end.saturating_sub(*cursor);
                        let mut rel_template = scalar_template;
                        rel_template.bit_offset = 0;
                        out_ops.push(ValidatorOp::FixedArrayLoop {
                            term_id: node_id,
                            count,
                            start_bit_offset: *cursor,
                            elem_bit_stride: elem_stride,
                            elem_op: rel_template,
                        });
                        *checked_count = checked_count.saturating_add(1);
                        *cursor = (*cursor).saturating_add(elem_stride.saturating_mul(count));
                        Ok(())
                    }
                }
            }
        }
        TermKind::Choice(_) => {
            apply_alignment(cursor, framing, node_id, &term.name.local_name)?;
            let choice_plan = schema.choice_plan(node_id).ok_or_else(|| CapabilityDiagnostic {
                term_id: node_id,
                term_name: term.name.local_name.clone(),
                reason: UnsupportedReason::MissingSemanticPlan(node_id),
            })?;

            let tag_source = match &choice_plan.parse_dispatch {
                ChoiceParseDispatch::Direct {
                    is_jit_single_byte_lookahead: true,
                    ..
                } => ChoiceTagSource::LookAheadByte(*cursor),
                ChoiceParseDispatch::Direct { .. } => {
                    let target_id = schema
                        .expr_plan(node_id)
                        .into_iter()
                        .flat_map(|ep| ep.expr_ids.iter().copied())
                        .filter_map(|eid| schema.expr_entry(eid))
                        .find(|e| e.origin == ExprOrigin::ChoiceDispatchKey && e.parsed)
                        .and_then(|e| e.deps.path_refs.first())
                        .and_then(|pr| pr.target_nodes.first().copied())
                        .ok_or_else(|| CapabilityDiagnostic {
                            term_id: node_id,
                            term_name: term.name.local_name.clone(),
                            reason: UnsupportedReason::UnsupportedChoiceDispatch,
                        })?;
                    let slot = live_slots.get(&target_id.0).copied().ok_or_else(|| {
                        CapabilityDiagnostic {
                            term_id: node_id,
                            term_name: term.name.local_name.clone(),
                            reason: UnsupportedReason::UnsupportedChoiceDispatch,
                        }
                    })?;
                    ChoiceTagSource::Slot(slot)
                }
                ChoiceParseDispatch::Sequential { .. } => {
                    return Err(CapabilityDiagnostic {
                        term_id: node_id,
                        term_name: term.name.local_name.clone(),
                        reason: UnsupportedReason::UnsupportedChoiceDispatch,
                    });
                }
            };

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
                let mut exact_keys = Vec::new();
                for (k_str, &target_bid) in exact_key_map {
                    if target_bid == bp.branch_id {
                        let parsed = k_str.trim().parse::<i128>().map_err(|_| CapabilityDiagnostic {
                            term_id: node_id,
                            term_name: term.name.local_name.clone(),
                            reason: UnsupportedReason::UnsupportedChoiceDispatch,
                        })?;
                        if !exact_keys.contains(&parsed) {
                            exact_keys.push(parsed);
                        }
                    }
                }
                if exact_keys.is_empty() {
                    if let Some(tag) = bp.single_byte_tag {
                        exact_keys.push(i128::from(tag));
                    }
                }
                let mut key_ranges = Vec::new();
                for kr in key_ranges_list {
                    if kr.branch_id == bp.branch_id {
                        key_ranges.push((kr.min, kr.max));
                    }
                }

                let mut sub_ops = Vec::new();
                let mut branch_cursor = *cursor;
                lower_term(
                    schema,
                    bp.branch_id,
                    live_slots,
                    &mut branch_cursor,
                    &mut sub_ops,
                    skipped_count,
                    checked_count,
                )?;
                branch_ops.push(ChoiceBranchOps {
                    exact_keys,
                    key_ranges,
                    ops: sub_ops,
                    end_bit_offset: branch_cursor,
                });
            }

            let common_end = branch_ops
                .iter()
                .map(|b| b.end_bit_offset)
                .min()
                .unwrap_or(*cursor);
            *cursor = common_end;
            out_ops.push(ValidatorOp::TaggedChoice {
                choice_term_id: node_id,
                tag_source,
                branches: branch_ops,
            });
            Ok(())
        }
    }
}

fn build_scalar_op(
    term: &CompiledTerm,
    logical_type: DfdlSimpleType,
    framing: &FramingPlan,
    codec: &PhysicalCodecPlan,
    vplan: &CompiledValidationPlan,
    bit_offset: usize,
    retain_slot: Option<ValueSlotId>,
) -> Result<ScalarCheckOp, CapabilityDiagnostic> {
    let label = term.name.local_name.as_str();
    let (wire_plan, wire_st) = match codec {
        PhysicalCodecPlan::RepType {
            rep_simple_type,
            wire_plan,
            ..
        } => (wire_plan.as_ref(), rep_simple_type.unwrap_or(logical_type)),
        other => (other, logical_type),
    };

    let (bit_length, byte_order, bit_order, wire_kind) = match wire_plan {
        PhysicalCodecPlan::BinaryStandardInt {
            simple_type,
            signed,
            implicit_bits,
            explicit_bits,
            byte_order,
            bit_order,
            ..
        } => {
            let DfdlProp::Constant(bo) = *byte_order else {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::DynamicPropertyOrExpression("byteOrder"),
                });
            };
            let _ = simple_type;
            (
                explicit_bits.unwrap_or(usize::from(*implicit_bits)),
                bo,
                *bit_order,
                WireKind::Int { signed: *signed },
            )
        }
        PhysicalCodecPlan::BinaryFloat {
            is_double,
            byte_order,
            bit_order,
            ..
        } => {
            let DfdlProp::Constant(bo) = *byte_order else {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::DynamicPropertyOrExpression("byteOrder"),
                });
            };
            let (bits, wk) = if *is_double {
                (64usize, WireKind::Float64)
            } else {
                (32usize, WireKind::Float32)
            };
            (bits, bo, *bit_order, wk)
        }
        PhysicalCodecPlan::BinaryBoolean {
            true_rep,
            false_rep,
            explicit_bits,
            byte_order,
            bit_order,
            ..
        } => {
            let DfdlProp::Constant(bo) = *byte_order else {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::DynamicPropertyOrExpression("byteOrder"),
                });
            };
            (
                explicit_bits.unwrap_or(32),
                bo,
                *bit_order,
                WireKind::Bool {
                    true_rep: *true_rep,
                    false_rep: *false_rep,
                },
            )
        }
        PhysicalCodecPlan::BinaryHex {
            explicit_bits,
            byte_order,
            ..
        } => {
            let bits = explicit_bits.ok_or_else(|| CapabilityDiagnostic {
                term_id: term.id,
                term_name: alloc::string::String::from(label),
                reason: UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
            })?;
            let DfdlProp::Constant(bo) = *byte_order else {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::DynamicPropertyOrExpression("byteOrder"),
                });
            };
            (bits, bo, framing.bit_order, WireKind::HexBinary)
        }
        PhysicalCodecPlan::TextString {
            fixed_bit_length, ..
        } => {
            let bits = fixed_bit_length.ok_or_else(|| CapabilityDiagnostic {
                term_id: term.id,
                term_name: alloc::string::String::from(label),
                reason: UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
            })?;
            (
                bits,
                framing.byte_order,
                framing.bit_order,
                WireKind::AsciiString,
            )
        }
        _ => {
            return Err(CapabilityDiagnostic {
                term_id: term.id,
                term_name: alloc::string::String::from(label),
                reason: UnsupportedReason::UnsupportedSimpleType(wire_st),
            });
        }
    };

    let constraints = vplan.constraints.as_deref();
    let fixed = constraints
        .and_then(|c| c.fixed_value.as_ref())
        .map(|dv| dfdl_val_to_scalar_const(dv, wire_kind))
        .transpose()
        .map_err(|()| CapabilityDiagnostic {
            term_id: term.id,
            term_name: alloc::string::String::from(label),
            reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
        })?;

    let rep_values = if matches!(codec, PhysicalCodecPlan::RepType { .. }) {
        let mut rv = Vec::new();
        if let Some(c) = constraints {
            if !c.rep_values_numeric.is_empty() {
                rv.reserve(c.rep_values_numeric.len());
                for &(wire_i, _) in &c.rep_values_numeric {
                    rv.push(i128::from(wire_i));
                }
            } else {
                rv.reserve(c.rep_values.len());
                for (_, rep_str) in &c.rep_values {
                    let parsed = rep_str.trim().parse::<i128>().map_err(|_| CapabilityDiagnostic {
                        term_id: term.id,
                        term_name: alloc::string::String::from(label),
                        reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
                    })?;
                    rv.push(parsed);
                }
            }
        }
        Some(rv)
    } else {
        None
    };

    // Logical enumeration applies directly against parsed logical/wire representation when not RepType
    // (for RepType without separate logical enum restriction, enumeration mirrors rep_values).
    let enumeration = if !matches!(codec, PhysicalCodecPlan::RepType { .. }) {
        if let Some(c) = constraints.filter(|c| !c.enumeration.is_empty()) {
            let mut enums = Vec::with_capacity(c.enumeration.len());
            for raw in &c.enumeration {
                enums.push(parse_facet_const(raw, wire_kind).map_err(|()| CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
                })?);
            }
            Some(enums)
        } else {
            None
        }
    } else {
        None
    };

    let range = constraints
        .map(|c| compile_scalar_range(c, wire_kind))
        .transpose()
        .map_err(|()| CapabilityDiagnostic {
            term_id: term.id,
            term_name: alloc::string::String::from(label),
            reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
        })?
        .flatten();

    Ok(ScalarCheckOp {
        term_id: term.id,
        bit_offset,
        bit_length,
        byte_order,
        bit_order,
        wire_kind,
        retain_slot,
        fixed,
        enumeration,
        range,
        rep_values,
    })
}

fn dfdl_val_to_scalar_const(val: &DfdlValue, wire_kind: WireKind) -> Result<ScalarConst, ()> {
    match wire_kind {
        WireKind::Int { .. } => match val {
            DfdlValue::Byte(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::UnsignedByte(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::Short(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::UnsignedShort(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::Int(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::UnsignedInt(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::Long(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::UnsignedLong(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::String(s) => s.trim().parse::<i128>().map(ScalarConst::Int).map_err(|_| ()),
            _ => Err(()),
        },
        WireKind::Float32 | WireKind::Float64 => match val {
            DfdlValue::Float(v) => Ok(ScalarConst::Float(f64::from(*v))),
            DfdlValue::Double(v) => Ok(ScalarConst::Float(*v)),
            DfdlValue::String(s) => s.trim().parse::<f64>().map(ScalarConst::Float).map_err(|_| ()),
            _ => Err(()),
        },
        WireKind::Bool { .. } => match val {
            DfdlValue::Boolean(b) => Ok(ScalarConst::Bool(*b)),
            DfdlValue::String(s) => match s.trim() {
                "true" | "1" => Ok(ScalarConst::Bool(true)),
                "false" | "0" => Ok(ScalarConst::Bool(false)),
                _ => Err(()),
            },
            _ => Err(()),
        },
        WireKind::HexBinary => match val {
            DfdlValue::HexBinary(bytes) => Ok(ScalarConst::Bytes(bytes.clone())),
            DfdlValue::String(s) => decode_hex_str(s.trim()).map(ScalarConst::Bytes),
            _ => Err(()),
        },
        WireKind::AsciiString => match val {
            DfdlValue::String(s) => Ok(ScalarConst::Text(s.as_bytes().to_vec())),
            _ => Err(()),
        },
    }
}

fn parse_facet_const(raw: &str, wire_kind: WireKind) -> Result<ScalarConst, ()> {
    let s = raw.trim();
    match wire_kind {
        WireKind::Int { .. } => s.parse::<i128>().map(ScalarConst::Int).map_err(|_| ()),
        WireKind::Float32 | WireKind::Float64 => s.parse::<f64>().map(ScalarConst::Float).map_err(|_| ()),
        WireKind::Bool { .. } => match s {
            "true" | "1" => Ok(ScalarConst::Bool(true)),
            "false" | "0" => Ok(ScalarConst::Bool(false)),
            _ => Err(()),
        },
        WireKind::HexBinary => decode_hex_str(s).map(ScalarConst::Bytes),
        WireKind::AsciiString => Ok(ScalarConst::Text(raw.as_bytes().to_vec())),
    }
}

fn compile_scalar_range(
    facets: &LoweredValidationConstraints,
    wire_kind: WireKind,
) -> Result<Option<ScalarRange>, ()> {
    if facets.min_inclusive.is_none()
        && facets.max_inclusive.is_none()
        && facets.min_exclusive.is_none()
        && facets.max_exclusive.is_none()
    {
        return Ok(None);
    }
    let mut range = ScalarRange::default();
    match wire_kind {
        WireKind::Int { .. } => {
            if let Some(ref v) = facets.min_inclusive {
                range.min_i128_inc = Some(v.trim().parse::<i128>().map_err(|_| ())?);
            }
            if let Some(ref v) = facets.max_inclusive {
                range.max_i128_inc = Some(v.trim().parse::<i128>().map_err(|_| ())?);
            }
            if let Some(ref v) = facets.min_exclusive {
                range.min_i128_exc = Some(v.trim().parse::<i128>().map_err(|_| ())?);
            }
            if let Some(ref v) = facets.max_exclusive {
                range.max_i128_exc = Some(v.trim().parse::<i128>().map_err(|_| ())?);
            }
        }
        WireKind::Float32 | WireKind::Float64 => {
            if let Some(ref v) = facets.min_inclusive {
                range.min_f64_inc = Some(v.trim().parse::<f64>().map_err(|_| ())?);
            }
            if let Some(ref v) = facets.max_inclusive {
                range.max_f64_inc = Some(v.trim().parse::<f64>().map_err(|_| ())?);
            }
            if let Some(ref v) = facets.min_exclusive {
                range.min_f64_exc = Some(v.trim().parse::<f64>().map_err(|_| ())?);
            }
            if let Some(ref v) = facets.max_exclusive {
                range.max_f64_exc = Some(v.trim().parse::<f64>().map_err(|_| ())?);
            }
        }
        _ => return Err(()),
    }
    Ok(range.is_active().then_some(range))
}

fn decode_hex_str(s: &str) -> Result<Vec<u8>, ()> {
    let (chunks, remainder) = s.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return Err(());
    }
    let mut out = Vec::with_capacity(chunks.len());
    for &[c0, c1] in chunks {
        let hi = hex_nibble(c0)?;
        let lo = hex_nibble(c1)?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

#[inline]
const fn hex_nibble(b: u8) -> Result<u8, ()> {
    match b {
        b'0'..=b'9' => Ok(b.saturating_sub(b'0')),
        b'a'..=b'f' => Ok(b.saturating_sub(b'a').saturating_add(10)),
        b'A'..=b'F' => Ok(b.saturating_sub(b'A').saturating_add(10)),
        _ => Err(()),
    }
}
