//! Term-flattening pass lowering semantic schema trees into flat JIT wire/dst layouts.

use dfdl_core::infoset::DfdlSimpleType;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_sir::semantic::{
    ContentBoundary, DelimiterKind, EffectFlags, FramingPlan, PhysicalCodecPlan, RuntimeValue,
    SemanticSchema, SemanticTerm, SemanticTermKind,
};
use dfdl_sir::types::{
    AlignmentKind, BinaryBooleanRep, BinaryFloatRep, NodeId, OccursCountKind, SequenceKind,
};

use super::{
    JitArrayMeta, JitBranchLayout, JitFieldMeta, JitRecordLayout, MAX_JIT_ARRAY_ELEMENTS,
    MAX_JIT_COMPLEX_ARRAY_ELEMENTS, MAX_JIT_UNROLLED_FIELDS,
};
use crate::error::{JitError, JitResult};

/// Mutable cursor and output buffers threaded through `JitRecordLayout::flatten_term`.
pub(super) struct FlattenState<'a> {
    pub(super) fields: &'a mut Vec<JitFieldMeta>,
    pub(super) arrays: &'a mut Vec<JitArrayMeta>,
    pub(super) branches: &'a mut Vec<JitBranchLayout>,
    pub(super) wire_bit_cursor: &'a mut usize,
    pub(super) dst_byte_cursor: &'a mut usize,
    pub(super) record_fill_byte: &'a mut Option<u8>,
}

/// Maximum record or wire size (16 MiB) accepted by the JIT compiler.
///
/// Bounding both `record_size` and `min_wire_bytes` to `16 * 1024 * 1024` bytes guarantees that
/// all byte offsets—as well as bit-level upper bounds (`16 MiB * 8 = 128 Mbits`)—fit strictly
/// inside signed 32-bit `i32` (`i32::MAX`) and prevents Cranelift `Offset32` wraparound during
impl JitRecordLayout {
    /// Records the `dfdl:fillByte` used for a record and rejects conflicting `fillByte` values.
    ///
    /// The JIT encoder pre-fills gap/alignment/skip regions using a single record-wide
    /// `fill_byte`. If two terms in the same JIT layout require distinct fill bytes, lowering
    /// aborts so the interpreter can handle per-term fill bytes accurately.
    ///
    /// # Arguments
    /// - `slot`: Accumulator holding `None` until the first `fillByte` is observed, or `Some(byte)`.
    /// - `fill_byte`: Fill byte value from the current term's [`FramingPlan`].
    ///
    /// # Returns
    /// `Ok(())` when `slot` was empty (latched to `Some(fill_byte)`) or already matched `fill_byte`.
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if `slot` already contains a different byte value.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (`fillByte`)
    pub(super) fn record_fill_byte(slot: &mut Option<u8>, fill_byte: u8) -> JitResult<()> {
        if let Some(prev) = *slot {
            // Reject heterogeneous fillByte values within the same JIT record.
            if prev != fill_byte {
                return Err(JitError::UnsupportedSchema(
                    "mixed fillByte values require interpreter".to_string(),
                ));
            }
        } else {
            // Latch the first observed fillByte for the entire record.
            *slot = Some(fill_byte);
        }
        Ok(())
    }

    /// Applies DFDL framing alignment to `wire_bit_cursor` according to `framing.alignment_kind`.
    ///
    /// - When `framing.alignment_bits <= 1`, no alignment padding is needed and `Ok(false)` is returned.
    /// - Under `AlignmentKind::Manual`, verifies that `wire_bit_cursor` is already aligned; if not,
    ///   returns [`JitError::UnsupportedSchema`] (the JIT does not perform runtime manual-alignment checks).
    /// - Under `AlignmentKind::Automatic`, advances `wire_bit_cursor` by `alignment_pad_bits` and,
    ///   if any padding bits were inserted (`pad > 0`), records `framing.fill_byte`.
    ///
    /// # Arguments
    /// - `wire_bit_cursor`: Current 0-based wire bit offset, updated in place when padding is inserted.
    /// - `framing`: [`FramingPlan`] carrying `alignment_bits`, `alignment_kind`, and `fill_byte`.
    /// - `label`: Term name used in diagnostic error messages.
    /// - `record_fill_byte`: Record-wide `fillByte` accumulator updated when automatic padding is added.
    ///
    /// # Returns
    /// `Ok(true)` if non-zero automatic alignment padding was inserted, `Ok(false)` otherwise.
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if `AlignmentKind::Manual` sees an unaligned cursor
    /// or if inserting automatic padding introduces a conflicting `fillByte`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Alignment)
    pub(super) fn apply_framing_alignment(
        wire_bit_cursor: &mut usize,
        framing: &FramingPlan,
        label: &str,
        record_fill_byte: &mut Option<u8>,
    ) -> JitResult<bool> {
        // 1-bit (or 0-bit) alignment is a no-op at every bit position.
        if framing.alignment_bits <= 1 {
            return Ok(false);
        }
        match framing.alignment_kind {
            AlignmentKind::Manual => {
                // Manual alignment asserts the wire bit cursor is already at a multiple of
                // `alignment_bits` without inserting implicit padding; if unaligned, defer to
                // the interpreter (which raises/handles schema-defined manual alignment errors).
                if !framing.is_aligned(*wire_bit_cursor) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "term '{label}' uses alignmentKind='manual' with unaligned cursor (requires interpreter)"
                    )));
                }
                Ok(false)
            }
            AlignmentKind::Automatic => {
                // Automatic alignment inserts `alignment_pad_bits` fill bits to reach the next
                // boundary and records `framing.fill_byte` if any padding was actually emitted.
                let pad = framing.alignment_pad_bits(*wire_bit_cursor);
                if pad > 0 {
                    // Advance wire cursor past the implicit alignment gap.
                    *wire_bit_cursor = wire_bit_cursor.saturating_add(pad);
                    Self::record_fill_byte(record_fill_byte, framing.fill_byte)?;
                    Ok(true)
                } else {
                    // Already aligned: zero padding inserted, so fill_byte need not be recorded.
                    Ok(false)
                }
            }
        }
    }

    /// Recursively lowers a [`SemanticSchema`] term (`Sequence`, `SimpleElement`, `ComplexElement`,
    /// `Choice`, or `GroupRef`) into flat wire/destination descriptors.
    ///
    /// Advances `wire_bit_cursor` (0-based bit offset) and `dst_byte_cursor` (0-based byte
    /// offset) in DFDL document order, enforcing JIT eligibility constraints at every node:
    /// - **Sequence**: enforces `SequenceKind::Ordered`, applies sequence alignment, rejects
    ///   members after a `Choice`, and lowers each member recursively.
    /// - **SimpleElement**: checks occurrence, framing (`leadingSkip -> alignment -> initiator`),
    ///   physical codec compatibility, sub-byte window limits, and destination alignment before
    ///   emitting a [`JitFieldMeta`] or [`JitArrayMeta`] (unrolling ineligible arrays to `fields`).
    /// - **ComplexElement**: either unrolls fixed-count arrays (`<= MAX_JIT_COMPLEX_ARRAY_ELEMENTS`)
    ///   with indexed `"name[i]."` prefixes or descends directly for singletons.
    /// - **Choice**: validates 1-byte tag dispatch without `choiceDispatchKey`/`choiceLength`,
    ///   lowers each eligible branch from the shared entry cursors, and records [`JitBranchLayout`].
    /// - **GroupRef**: skips framing for transparent group references (`ultimate_target`) or
    ///   applies group framing alignment before descending into `immediate_target`.
    ///
    /// # Arguments
    /// - `schema`: Compiled semantic schema IR.
    /// - `node_id`: [`NodeId`] of the current term to lower.
    /// - `fields`: Accumulator for flattened scalar fields (including unrolled complex/array elements).
    /// - `arrays`: Accumulator for fixed-count scalar array descriptors.
    /// - `branches`: Accumulator for top-level choice branch layouts (must remain empty for flat sequences).
    /// - `wire_bit_cursor`: Running 0-based bit offset in the wire stream.
    /// - `dst_byte_cursor`: Running 0-based byte offset in the destination record buffer.
    /// - `is_choice_branch_root`: `true` only for the immediate root term of a choice branch,
    ///   permitting a single-byte static `dfdl:initiator` tag.
    /// - `record_fill_byte`: Record-wide `dfdl:fillByte` accumulator; rejects heterogeneous values.
    /// - `name_prefix`: Qualified prefix accumulated across unrolled complex arrays (e.g. `"items[0]."`).
    ///
    /// # Returns
    /// `Ok(())` when `node_id` and all lowered descendants satisfy JIT layout constraints.
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if `node_id` is missing or requires interpreter
    /// semantics (unordered sequence, nillable, dynamic length, `outputValueCalc`, non-MSBF
    /// `bitOrder`, dynamic `byteOrder`, nested choices, sibling fields around a choice, or
    /// unsupported simple codecs).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing Order)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`sequenceKind`)
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Resolution)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
    pub(super) fn flatten_term(
        schema: &SemanticSchema,
        node_id: NodeId,
        state: FlattenState<'_>,
        is_choice_branch_root: bool,
        name_prefix: &str,
    ) -> JitResult<()> {
        let term = schema.semantic_term(node_id).ok_or_else(|| {
            JitError::UnsupportedSchema("node not found in schema graph".to_string())
        })?;
        if term.framing.fill_byte_defined {
            Self::record_fill_byte(state.record_fill_byte, term.framing.fill_byte)?;
        }
        match &term.kind {
            SemanticTermKind::Sequence(seq_plan) => {
                Self::flatten_sequence(schema, term, seq_plan, name_prefix, state)
            }
            SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. } => {
                Self::flatten_element(schema, term, is_choice_branch_root, name_prefix, state)
            }
            SemanticTermKind::Choice(choice_plan) => {
                Self::flatten_choice(schema, term, choice_plan, state)
            }
            SemanticTermKind::GroupRef(gref) => {
                // Transparent group references (no own framing/alignment) forward directly to
                // `ultimate_target` while preserving `is_choice_branch_root` and `name_prefix`.
                if gref.is_transparent {
                    return Self::flatten_term(
                        schema,
                        gref.ultimate_target,
                        state,
                        is_choice_branch_root,
                        name_prefix,
                    );
                }
                // Non-transparent group references apply their own framing alignment before
                // descending into `immediate_target`.
                Self::apply_framing_alignment(
                    state.wire_bit_cursor,
                    &term.framing,
                    "groupRef",
                    state.record_fill_byte,
                )?;
                Self::flatten_term(
                    schema,
                    gref.immediate_target,
                    state,
                    is_choice_branch_root,
                    name_prefix,
                )
            }
        }
    }

    /// Flattens a `SemanticTermKind::Sequence` term into `state`.
    fn flatten_sequence(
        schema: &SemanticSchema,
        term: &SemanticTerm,
        seq_plan: &dfdl_sir::semantic::SequencePlan,
        name_prefix: &str,
        state: FlattenState<'_>,
    ) -> JitResult<()> {
        let FlattenState {
            fields,
            arrays,
            branches,
            wire_bit_cursor,
            dst_byte_cursor,
            record_fill_byte,
        } = state;
        let framing = &term.framing;
        // Only deterministic ordered sequences can be lowered to static offsets;
        // unordered sequences require backtracking/tag matching in the interpreter.
        if seq_plan.kind != SequenceKind::Ordered {
            return Err(JitError::UnsupportedSchema(
                "sequenceKind='unordered' requires interpreter".to_string(),
            ));
        }
        // Apply sequence-level framing alignment before visiting member terms.
        Self::apply_framing_alignment(
            wire_bit_cursor,
            framing,
            "sequence",
            record_fill_byte,
        )?;
        // Flatten each sequence member sequentially in schema declaration order.
        for mp in &seq_plan.members {
            // Choices must terminate the top-level layout because branch wire lengths diverge,
            // making any subsequent sibling field offset branch-dependent.
            if !branches.is_empty() {
                return Err(JitError::UnsupportedSchema(
                    "fields after choice require interpreter".to_string(),
                ));
            }
            // Member elements inside a sequence are not direct choice branch roots.
            Self::flatten_term(
                schema,
                mp.member_id,
                FlattenState {
                    fields,
                    arrays,
                    branches,
                    wire_bit_cursor,
                    dst_byte_cursor,
                    record_fill_byte,
                },
                false,
                name_prefix,
            )?;
        }
        Ok(())
    }

    /// Flattens a simple or complex element term (singleton or fixed-count array) into `state`.
    fn flatten_element(
        schema: &SemanticSchema,
        term: &SemanticTerm,
        is_choice_branch_root: bool,
        name_prefix: &str,
        state: FlattenState<'_>,
    ) -> JitResult<()> {
        let (is_nillable, occurrence) = match &term.kind {
            SemanticTermKind::SimpleElement {
                is_nillable,
                occurrence,
                ..
            }
            | SemanticTermKind::ComplexElement {
                is_nillable,
                occurrence,
                ..
            } => (*is_nillable, occurrence),
            _ => return Ok(()),
        };
        let analysis = &term.analysis;
        let FlattenState {
            fields,
            arrays,
            branches,
            wire_bit_cursor,
            dst_byte_cursor,
            record_fill_byte,
        } = state;
        let framing = &term.framing;
        let elem_name = term.name.local_name.as_str();
        let is_complex = matches!(term.kind, SemanticTermKind::ComplexElement { .. });
        // Restrict occurrences to non-nillable singletons (min=max=1) or fixed-count
        // arrays (min=max>1) under OccursCountKind::Fixed or Implicit within ceiling.
        let fixed_array_count: Option<usize> = if is_nillable {
            // Nillable elements require nilValue scanning/indicators in the interpreter.
            None
        } else if occurrence.min_occurs == 1 && occurrence.max_occurs == Some(1) {
            // Required singleton occurrence.
            Some(1)
        } else if occurrence.min_occurs > 1
            && occurrence.max_occurs == Some(occurrence.min_occurs)
            && matches!(
                occurrence.occurs_count_kind,
                OccursCountKind::Fixed | OccursCountKind::Implicit
            )
            && occurrence.min_occurs <= MAX_JIT_ARRAY_ELEMENTS
        {
            // Static fixed-count array eligible for JIT loop or unrolled lowering.
            Some(occurrence.min_occurs)
        } else {
            // Optional (0..1), unbounded, expression-counted, or oversized arrays fall back.
            None
        };
        // Reject non-fixed / expression-counted / optional occurrences.
        let count: usize = fixed_array_count.ok_or_else(|| {
            JitError::UnsupportedSchema(format!(
                "element '{}' requires single or fixed-count non-nillable occurrence (requires interpreter)",
                elem_name
            ))
        })?;
        // Elements using dfdl:outputValueCalc depend on runtime XPath evaluation
        // during serialization and cannot be lowered to static JIT slots.
        if analysis
            .local_effects
            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
        {
            return Err(JitError::UnsupportedSchema(format!(
                "element '{}' uses calculated values (requires interpreter)",
                elem_name
            )));
        }
        // JIT bitfield extraction assumes mostSignificantBitFirst bit ordering;
        // leastSignificantBitFirst alters bit-slice masks and byte boundaries.
        if framing.bit_order != BitOrder::MostSignificantBitFirst {
            return Err(JitError::UnsupportedSchema(format!(
                "element '{}' uses non-MSBF bitOrder (requires interpreter)",
                elem_name
            )));
        }
        // Delimited, patterned, or expression-sized content boundaries require dynamic
        // scanning in the interpreter; only static/implicit boundaries qualify for JIT.
        if !matches!(
            framing.content_boundary,
            ContentBoundary::FixedBits(_)
                | ContentBoundary::FixedChars(_)
                | ContentBoundary::ExplicitUnspecified
                | ContentBoundary::Implicit
        ) {
            return Err(JitError::UnsupportedSchema(format!(
                "element '{}' uses non-fixed lengthKind {:?} (requires interpreter)",
                elem_name, framing.length_kind
            )));
        }
        // Initiators are only supported as a 1-byte static tag on a choice branch root;
        // all other initiator delimiters (multi-byte, dynamic, or non-choice) fall back.
        let init_ok = match framing.initiator {
            DelimiterKind::None => true,
            DelimiterKind::Static(sd_id) => {
                // Singleton branch root with a 1-byte static initiator acts as branch tag.
                count == 1
                    && is_choice_branch_root
                    && schema
                        .static_delim(sd_id)
                        .is_some_and(|sd| sd.raw.len() == 1)
            }
            DelimiterKind::Dynamic => false,
        };
        if !init_ok {
            return Err(JitError::UnsupportedSchema(format!(
                "element '{}' uses initiator framing (requires interpreter)",
                elem_name
            )));
        }

        // Qualify field name with any enclosing unrolled complex array prefix
        // (e.g., `"records[0]."` + `"id"` -> `"records[0].id"`).
        let full_name = if name_prefix.is_empty() {
            term.name.local_name.clone()
        } else {
            format!("{name_prefix}{elem_name}")
        };

        if count > 1 {
            // Choice branch roots cannot themselves be arrays without a wrapper element,
            // because the branch discriminator applies once at the branch entry point.
            if is_choice_branch_root {
                return Err(JitError::UnsupportedSchema(format!(
                    "fixed array '{}' directly as choice branch root requires interpreter",
                    elem_name
                )));
            }
            if let SemanticTermKind::ComplexElement { child_id, .. } = &term.kind {
                // Unroll fixed-count complex arrays up to MAX_JIT_COMPLEX_ARRAY_ELEMENTS
                // so nested fields become indexed flat scalar entries (`name[i].child`).
                if count > MAX_JIT_COMPLEX_ARRAY_ELEMENTS {
                    return Err(JitError::UnsupportedSchema(format!(
                        "complex array '{}' count {} exceeds {} limit (requires interpreter)",
                        elem_name, count, MAX_JIT_COMPLEX_ARRAY_ELEMENTS
                    )));
                }
                // Guard against exponential unrolling of nested complex arrays (`JIT-5`).
                if fields.len() >= MAX_JIT_UNROLLED_FIELDS {
                    return Err(JitError::UnsupportedSchema(format!(
                        "unrolled JIT field count exceeds {} limit (requires interpreter)",
                        MAX_JIT_UNROLLED_FIELDS
                    )));
                }
                for i in 0..count {
                    if fields.len() >= MAX_JIT_UNROLLED_FIELDS {
                        return Err(JitError::UnsupportedSchema(format!(
                            "unrolled JIT field count exceeds {} limit (requires interpreter)",
                            MAX_JIT_UNROLLED_FIELDS
                        )));
                    }
                    // Apply per-occurrence leadingSkip and alignment before descending into children.
                    if framing.leading_skip_bits > 0 {
                        *wire_bit_cursor =
                            wire_bit_cursor.saturating_add(framing.leading_skip_bits);
                        Self::record_fill_byte(record_fill_byte, framing.fill_byte)?;
                    }
                    // Align each occurrence independently in case child total width is not aligned.
                    Self::apply_framing_alignment(
                        wire_bit_cursor,
                        framing,
                        elem_name,
                        record_fill_byte,
                    )?;
                    // Build indexed prefix so each unrolled occurrence has distinct field names.
                    let child_prefix = format!("{full_name}[{i}].");
                    Self::flatten_term(
                        schema,
                        *child_id,
                        FlattenState {
                            fields,
                            arrays,
                            branches,
                            wire_bit_cursor,
                            dst_byte_cursor,
                            record_fill_byte,
                        },
                        false,
                        &child_prefix,
                    )?;
                }
                // All `count` complex occurrences are now lowered; return early.
                return Ok(());
            }
            // Scalar arrays with per-element leadingSkip have non-uniform strides across loops,
            // preventing contiguous JitArrayMeta stride representation.
            if framing.leading_skip_bits > 0 && !is_complex {
                return Err(JitError::UnsupportedSchema(format!(
                    "array '{}' with leadingSkip requires interpreter",
                    elem_name
                )));
            }
        }

        // DFDL §12.1 framing order for scalar / single occurrence: leadingSkip -> alignment -> initiator.
        if framing.leading_skip_bits > 0 {
            // Advance past leadingSkip bits and record fillByte for encoder gap initialization.
            *wire_bit_cursor = wire_bit_cursor.saturating_add(framing.leading_skip_bits);
            Self::record_fill_byte(record_fill_byte, framing.fill_byte)?;
        }

        // Apply element-level alignment after leadingSkip and before any initiator.
        Self::apply_framing_alignment(
            wire_bit_cursor,
            framing,
            elem_name,
            record_fill_byte,
        )?;

        // Advance wire cursor past the 1-byte static choice-branch initiator if present;
        // the initiator byte acts as the branch discriminator tag checked before field reads.
        if let DelimiterKind::Static(sd_id) = framing.initiator {
            let byte_len = schema.static_delim(sd_id).map_or(0, |sd| sd.raw.len());
            *wire_bit_cursor = wire_bit_cursor.saturating_add(byte_len.saturating_mul(8));
        }

        match &term.kind {
            SemanticTermKind::SimpleElement {
                simple_type: st,
                codec,
                ..
            } => {
                // Extract static wire bit length and byte order from the physical codec plan.
                let (bit_len, wire_byte_order) = match codec {
                    PhysicalCodecPlan::BinaryStandardInt {
                        implicit_bits,
                        explicit_bits,
                        dynamic_length,
                        byte_order,
                        bit_order,
                        ..
                    } => {
                        // Reject expression-driven or delimited integer lengths.
                        if *dynamic_length {
                            return Err(JitError::UnsupportedSchema(format!(
                                "element '{}' uses non-fixed binary integer length (requires interpreter)",
                                elem_name
                            )));
                        }
                        // Reject leastSignificantBitFirst integer layouts.
                        if *bit_order != BitOrder::MostSignificantBitFirst {
                            return Err(JitError::UnsupportedSchema(format!(
                                "element '{}' uses non-MSBF bitOrder (requires interpreter)",
                                elem_name
                            )));
                        }
                        // Reject XPath-computed runtime byteOrder expressions.
                        let RuntimeValue::Static(bo) = *byte_order else {
                            return Err(JitError::UnsupportedSchema(format!(
                                "element '{}' uses dynamic byteOrder expression (requires interpreter)",
                                elem_name
                            )));
                        };
                        // Explicit bit length overrides the schema type's implicit width.
                        (explicit_bits.unwrap_or(*implicit_bits as usize), bo)
                    }
                    PhysicalCodecPlan::BinaryFloat {
                        is_double,
                        float_rep,
                        explicit_bits,
                        dynamic_length,
                        byte_order,
                        bit_order,
                    } => {
                        // Reject expression-driven float lengths.
                        if *dynamic_length {
                            return Err(JitError::UnsupportedSchema(format!(
                                "element '{}' uses non-fixed float length (requires interpreter)",
                                elem_name
                            )));
                        }
                        // Only IEEE-754 floats map directly to Cranelift f32/f64 values;
                        // IBM 390 / VAX floating representations require the interpreter.
                        if !matches!(float_rep, RuntimeValue::Static(BinaryFloatRep::Ieee))
                        {
                            return Err(JitError::UnsupportedSchema(format!(
                                "element '{}' uses non-IEEE binaryFloatRep (requires interpreter)",
                                elem_name
                            )));
                        }
                        // Reject non-MSBF bitOrder on floating-point wire bytes.
                        if *bit_order != BitOrder::MostSignificantBitFirst {
                            return Err(JitError::UnsupportedSchema(format!(
                                "element '{}' uses non-MSBF bitOrder (requires interpreter)",
                                elem_name
                            )));
                        }
                        // Require static BigEndian or LittleEndian byteOrder.
                        let RuntimeValue::Static(bo) = *byte_order else {
                            return Err(JitError::UnsupportedSchema(format!(
                                "element '{}' uses dynamic byteOrder expression (requires interpreter)",
                                elem_name
                            )));
                        };
                        // Default implicit widths: 64 bits for xs:double, 32 bits for xs:float.
                        (
                            explicit_bits.unwrap_or(if *is_double { 64 } else { 32 }),
                            bo,
                        )
                    }
                    PhysicalCodecPlan::BinaryBoolean {
                        true_rep,
                        false_rep,
                        explicit_bits,
                        dynamic_length,
                        byte_order,
                        bit_order,
                    } => {
                        // Require `falseRep=0` and empty/unspecified `trueRep` so Cranelift's
                        // `val != 0` decode and all-1s (`!0 & mask`) encode match §13.10 (`JIT-3`).
                        let valid_true = matches!(
                            true_rep,
                            BinaryBooleanRep::NotSpecified | BinaryBooleanRep::Empty
                        );
                        let valid_false = matches!(false_rep, BinaryBooleanRep::Value(0));
                        if !valid_true || !valid_false {
                            return Err(JitError::UnsupportedSchema(format!(
                                "boolean element '{}' uses custom binaryBooleanTrueRep/FalseRep (requires interpreter)",
                                elem_name
                            )));
                        }
                        // Reject variable-length binary booleans.
                        if *dynamic_length {
                            return Err(JitError::UnsupportedSchema(format!(
                                "boolean element '{}' uses non-fixed length (requires interpreter)",
                                elem_name
                            )));
                        }
                        // Reject non-MSBF bitOrder.
                        if *bit_order != BitOrder::MostSignificantBitFirst {
                            return Err(JitError::UnsupportedSchema(format!(
                                "element '{}' uses non-MSBF bitOrder (requires interpreter)",
                                elem_name
                            )));
                        }
                        // Require static byteOrder for multi-byte boolean loads.
                        let RuntimeValue::Static(bo) = *byte_order else {
                            return Err(JitError::UnsupportedSchema(format!(
                                "element '{}' uses dynamic byteOrder expression (requires interpreter)",
                                elem_name
                            )));
                        };
                        // Default binary boolean width in DFDL §13.10 is 32 bits when implicit.
                        let b_len = explicit_bits.unwrap_or(32);
                        // GFD.240 §13.10 caps binary boolean width at 1..=32 bits (`AUD-14`).
                        if b_len == 0 || b_len > 32 {
                            return Err(JitError::UnsupportedSchema(format!(
                                "boolean element '{}' bit length {} out of range (requires interpreter)",
                                elem_name, b_len
                            )));
                        }
                        (b_len, bo)
                    }
                    PhysicalCodecPlan::BinaryHex {
                        explicit_bits,
                        dynamic_length,
                        byte_order,
                    } => {
                        // Fixed-length hexBinary requires explicit bit length and static byte order;
                        // runtime-length blobs cannot be placed in a static-offset record buffer.
                        if *dynamic_length {
                            return Err(JitError::UnsupportedSchema(format!(
                                "element '{}' of type hexBinary missing fixed explicit length",
                                elem_name
                            )));
                        }
                        let RuntimeValue::Static(bo) = *byte_order else {
                            return Err(JitError::UnsupportedSchema(format!(
                                "element '{}' uses dynamic byteOrder (requires interpreter)",
                                elem_name
                            )));
                        };
                        // Reject hexBinary without a statically known explicit bit width.
                        let b_len = explicit_bits.ok_or_else(|| {
                            JitError::UnsupportedSchema(format!(
                                "element '{}' of type hexBinary missing explicit length",
                                elem_name
                            ))
                        })?;
                        (b_len, bo)
                    }
                    PhysicalCodecPlan::TextString {
                        encoding,
                        fixed_bit_length,
                        is_plain_raw_text,
                        ..
                    } => {
                        // Only byte-transparent ISO-8859-1 raw fixed-length strings bypass
                        // decoding / U+FFFD replacement safely in JIT under both
                        // `encodingErrorPolicy="error"` and `"replace"` (`AUD-H04`).
                        if !*is_plain_raw_text
                            || !matches!(
                                encoding,
                                RuntimeValue::Static(
                                    dfdl_core::encoding::EncodingKind::Iso8859_1
                                )
                            )
                        {
                            return Err(JitError::UnsupportedSchema(format!(
                                "string element '{}' text formatting/encoding requires interpreter",
                                elem_name
                            )));
                        }
                        // Require a statically known bit width for fixed byte-copy into dst buffer.
                        let b_len = fixed_bit_length.ok_or_else(|| {
                            JitError::UnsupportedSchema(format!(
                                "string element '{}' missing explicit length (requires interpreter)",
                                elem_name
                            ))
                        })?;
                        (b_len, framing.byte_order)
                    }
                    // Arbitrary-precision decimals/bigints, BCD, packed decimal, binary/text
                    // calendars, formatted text numbers/booleans, and repType transforms require
                    // the full interpreter runtime.
                    PhysicalCodecPlan::BinaryDecimalOrBigInt { .. }
                    | PhysicalCodecPlan::BinaryPacked { .. }
                    | PhysicalCodecPlan::BinaryBcd { .. }
                    | PhysicalCodecPlan::BinaryCalendar { .. }
                    | PhysicalCodecPlan::BinaryString { .. }
                    | PhysicalCodecPlan::TextNumber { .. }
                    | PhysicalCodecPlan::TextBoolean { .. }
                    | PhysicalCodecPlan::TextCalendar { .. }
                    | PhysicalCodecPlan::TextHexBinary { .. }
                    | PhysicalCodecPlan::RepType { .. } => {
                        return Err(JitError::UnsupportedSchema(format!(
                            "simple type '{:?}' on element '{}' not supported for fixed binary JIT layout",
                            st, elem_name
                        )));
                    }
                };

                // Derive destination storage width, signedness, and floating-point flags.
                let (dst_size, is_signed, is_float) =
                    Self::get_dst_storage_info(*st, bit_len);
                // Determine whether both wire start offset and bit length fall on byte boundaries;
                // if either is unaligned, sub-byte bitfield extraction rules apply.
                let is_byte_aligned =
                    wire_bit_cursor.is_multiple_of(8) && bit_len.is_multiple_of(8);
                if !is_byte_aligned {
                    // Strings, hexBinary, and IEEE floats cannot be unaligned or sub-byte in JIT,
                    // because Cranelift relies on byte-aligned memcpy/f32/f64 load instructions.
                    if matches!(
                        *st,
                        DfdlSimpleType::String
                            | DfdlSimpleType::HexBinary
                            | DfdlSimpleType::Float
                            | DfdlSimpleType::Double
                    ) {
                        return Err(JitError::UnsupportedSchema(format!(
                            "non-byte-aligned {:?} element '{}' requires interpreter",
                            st, elem_name
                        )));
                    }
                    // Sub-byte extraction loads a single 64-bit window from the starting byte;
                    // compute the intra-byte bit offset `[0..7]` and verify the bitfield does
                    // not cross beyond the 8th byte (`bit_in_byte + bit_len <= 64`).
                    let bit_in_byte = *wire_bit_cursor % 8;
                    if bit_in_byte.saturating_add(bit_len) > 64 {
                        return Err(JitError::UnsupportedSchema(format!(
                            "sub-byte element '{}' spans {} bits (>64, requires interpreter)",
                            elem_name,
                            bit_in_byte.saturating_add(bit_len)
                        )));
                    }
                    // Little-endian sub-byte bitfields follow reversed bit numbering not modeled here.
                    if wire_byte_order != ByteOrder::BigEndian {
                        return Err(JitError::UnsupportedSchema(format!(
                            "little-endian sub-byte element '{}' requires interpreter",
                            elem_name
                        )));
                    }
                }
                // Byte-aligned binary booleans require native Cranelift integer load widths
                // (1, 2, 4, or 8 bytes); odd byte widths like 24-bit booleans fall back.
                if *st == DfdlSimpleType::Boolean
                    && is_byte_aligned
                    && !matches!(bit_len, 8 | 16 | 32 | 64)
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "byte-aligned boolean element '{}' bit length {} requires interpreter",
                        elem_name, bit_len
                    )));
                }
                if st.is_numeric() {
                    // Enforce exact float widths (32/64) and valid integer widths:
                    // sub-byte integers may have any width `1..=dst_size*8`, whereas
                    // byte-aligned integers must fill their full natural width `dst_size*8`.
                    let width_ok = match st {
                        DfdlSimpleType::Float => bit_len == 32,
                        DfdlSimpleType::Double => bit_len == 64,
                        _ => {
                            bit_len > 0
                                && bit_len <= dst_size.saturating_mul(8)
                                && (!is_byte_aligned
                                    || bit_len == dst_size.saturating_mul(8))
                        }
                    };
                    if !width_ok {
                        return Err(JitError::UnsupportedSchema(format!(
                            "numeric element '{}' width {} bits requires interpreter",
                            elem_name, bit_len
                        )));
                    }
                }

                // Align destination cursor to natural scalar alignment (1, 2, 4, 8; byte arrays use 1)
                // using power-of-two mask rounding: `(cursor + align - 1) & !(align - 1)`.
                let align = if matches!(dst_size, 1 | 2 | 4 | 8) {
                    dst_size
                } else {
                    1
                };
                let align_mask = align.saturating_sub(1);
                *dst_byte_cursor = dst_byte_cursor.saturating_add(align_mask) & !align_mask;

                if count == 1 {
                    // Emit a single scalar field descriptor and advance both wire and destination cursors.
                    fields.push(JitFieldMeta {
                        name: full_name,
                        simple_type: *st,
                        wire_bit_offset: *wire_bit_cursor,
                        wire_bit_length: bit_len,
                        byte_order: wire_byte_order,
                        dst_offset: *dst_byte_cursor,
                        dst_size,
                        is_signed,
                        is_float,
                    });

                    // Advance cursors contiguously by exact bit width and destination slot bytes.
                    *wire_bit_cursor = wire_bit_cursor.saturating_add(bit_len);
                    *dst_byte_cursor = dst_byte_cursor.saturating_add(dst_size);
                } else {
                    // Fixed scalar array: reject automatic alignment that would add inter-element padding,
                    // because loop codegen assumes a constant `bit_len` stride between elements.
                    if framing.alignment_bits > 1
                        && framing.alignment_kind == AlignmentKind::Automatic
                        && !bit_len.is_multiple_of(framing.alignment_bits)
                    {
                        return Err(JitError::UnsupportedSchema(format!(
                            "array '{}' alignment {} incompatible with element bit width {} (requires interpreter)",
                            elem_name, framing.alignment_bits, bit_len
                        )));
                    }
                    // Snapshot base wire bit and destination byte offsets for element 0.
                    let elem0_bit = *wire_bit_cursor;
                    let dst_base = *dst_byte_cursor;
                    let arr_meta = JitArrayMeta {
                        name: full_name.clone(),
                        simple_type: *st,
                        count,
                        wire_bit_offset: elem0_bit,
                        wire_bit_stride: bit_len,
                        byte_order: wire_byte_order,
                        dst_base_offset: dst_base,
                        dst_elem_stride: dst_size,
                        is_signed,
                        is_float,
                    };
                    // Unroll into indexed JitFieldMeta items whenever counted loop codegen is ineligible
                    // (e.g., count < 4, sub-byte bit stride, or String/HexBinary byte slices).
                    if !arr_meta.is_loop_eligible() {
                        if fields.len().saturating_add(count) > MAX_JIT_UNROLLED_FIELDS {
                            return Err(JitError::UnsupportedSchema(format!(
                                "unrolling array '{}' ({} elements) exceeds {} field limit (requires interpreter)",
                                full_name, count, MAX_JIT_UNROLLED_FIELDS
                            )));
                        }
                        for i in 0..count {
                            // Element `i` sits at `elem0_bit + i * bit_len` and `dst_base + i * dst_size`.
                            fields.push(JitFieldMeta {
                                name: format!("{full_name}[{i}]"),
                                simple_type: *st,
                                wire_bit_offset: elem0_bit
                                    .saturating_add(i.saturating_mul(bit_len)),
                                wire_bit_length: bit_len,
                                byte_order: wire_byte_order,
                                dst_offset: dst_base
                                    .saturating_add(i.saturating_mul(dst_size)),
                                dst_size,
                                is_signed,
                                is_float,
                            });
                        }
                    }
                    // Always record the array metadata descriptor and advance cursors by `count * stride`.
                    arrays.push(arr_meta);
                    *wire_bit_cursor =
                        elem0_bit.saturating_add(bit_len.saturating_mul(count));
                    *dst_byte_cursor =
                        dst_base.saturating_add(dst_size.saturating_mul(count));
                }
                Ok(())
            }
            // Single-occurrence complex element: descend into its child group without prefixing.
            SemanticTermKind::ComplexElement { child_id, .. } => Self::flatten_term(
                schema,
                *child_id,
                FlattenState {
                    fields,
                    arrays,
                    branches,
                    wire_bit_cursor,
                    dst_byte_cursor,
                    record_fill_byte,
                },
                false,
                name_prefix,
            ),
            // Non-element terms cannot appear inside the element-only branch above.
            SemanticTermKind::Sequence(_)
            | SemanticTermKind::Choice(_)
            | SemanticTermKind::GroupRef(_) => Err(JitError::UnsupportedSchema(format!(
                "unexpected non-element term '{elem_name}'"
            ))),
        }
    }

    /// Flattens a top-level tagged `SemanticTermKind::Choice` term into `state`.
    fn flatten_choice(
        schema: &SemanticSchema,
        term: &SemanticTerm,
        choice_plan: &dfdl_sir::semantic::ChoicePlan,
        state: FlattenState<'_>,
    ) -> JitResult<()> {
        let FlattenState {
            fields,
            arrays: _,
            branches,
            wire_bit_cursor,
            dst_byte_cursor,
            record_fill_byte,
        } = state;
        let framing = &term.framing;
        // Align wire cursor before reading the 1-byte branch discriminator tag;
        // the resulting bit offset becomes the shared `tag_bit_offset` for all branches.
        Self::apply_framing_alignment(
            wire_bit_cursor,
            framing,
            "choice",
            record_fill_byte,
        )?;
        // Choice records cannot have preceding sibling fields or nested choice branches,
        // because Cranelift codegen expects a single top-level branch dispatch table.
        if !fields.is_empty() || !branches.is_empty() {
            return Err(JitError::UnsupportedSchema(
                "choice with sibling fields requires interpreter".to_string(),
            ));
        }
        // Disallow dfdl:choiceDispatchKey (XPath expression dispatch) and explicit
        // dfdl:choiceLength (fixed outer framing padding) which require interpreter logic.
        if !choice_plan.is_jit_dispatch_compatible() || framing.explicit_bits().is_some() {
            return Err(JitError::UnsupportedSchema(
                "choice with choiceDispatchKey or explicit choiceLength requires interpreter"
                    .to_string(),
            ));
        }
        // Preserve 0-based schema branch indices as discriminants even if an unsupported
        // branch is skipped, ensuring runtime discriminant values match schema order.
        let mut discriminant_counter = 0u32;
        let mut seen_tags: Vec<u64> = Vec::new();
        for branch_plan in &choice_plan.branches {
            // Decline the entire choice if any branch is ineligible so valid branches
            // are never silently dropped and misreported as `UnknownBranch` (`JIT-6`).
            let cap_br = schema.check_choice_branch_capability(
                branch_plan.branch_id,
                dfdl_sir::semantic::BackendProfile::NativeJitDecoder,
            );
            if !cap_br.is_supported() {
                let reason = cap_br.first_reason().map_or_else(
                    || "choice branch is not JIT-eligible".to_string(),
                    |d| format!("{d}"),
                );
                return Err(JitError::UnsupportedSchema(reason));
            }
            // Key ranges require range comparisons not supported in single-byte tag dispatch.
            if branch_plan.has_key_ranges {
                return Err(JitError::UnsupportedSchema(
                    "choiceBranchKeyRanges requires interpreter".to_string(),
                ));
            }
            // Require a unique 1-byte tag (from choiceBranchKey or 1-byte static initiator).
            let tag_val = u64::from(branch_plan.single_byte_tag.ok_or_else(|| {
                JitError::UnsupportedSchema(
                    "choice branch missing single-byte choiceBranchKey or 1-byte initiator (requires interpreter)"
                        .to_string(),
                )
            })?);
            // Reject duplicate tag bytes across branches so dispatch remains deterministic.
            if seen_tags.contains(&tag_val) {
                return Err(JitError::UnsupportedSchema(format!(
                    "duplicate choice branch tag {tag_val} requires interpreter"
                )));
            }
            seen_tags.push(tag_val);

            // Flatten each branch from the shared choice entry wire and destination cursors.
            // `is_choice_branch_root = true` authorizes a 1-byte static initiator on the root term.
            let mut branch_fields = Vec::new();
            let mut branch_arrays = Vec::new();
            let mut dummy_branches = Vec::new();
            let mut branch_wire_cursor = *wire_bit_cursor;
            let mut branch_dst_cursor = *dst_byte_cursor;

            // Reject branch roots whose framing shifts or case-folds the 1-byte initiator (`AUD-C05`),
            // and capture any static 1-byte initiator on the branch root for `writes_tag_byte` (`AUD-H05`).
            let mut branch_static_initiator_id = None;
            if let Some(br_term) = schema.semantic_term(branch_plan.branch_id) {
                let bf = &br_term.framing;
                if let dfdl_sir::semantic::DelimiterKind::Static(sd_id) = bf.initiator {
                    branch_static_initiator_id = Some(sd_id);
                }
                if matches!(
                    choice_plan.parse_dispatch,
                    dfdl_sir::semantic::ChoiceParseDispatch::Sequential { .. }
                ) && (bf.leading_skip_bits > 0
                    || bf.alignment_bits > 8
                    || bf.ignore_case
                    || !matches!(
                        bf.initiator,
                        dfdl_sir::semantic::DelimiterKind::Static(_)
                    ))
                {
                    return Err(JitError::UnsupportedSchema(
                        "sequential choice branch with skip/alignment/ignoreCase requires interpreter"
                            .to_string(),
                    ));
                }
            }
            // Lower the branch subtree; abort JIT compilation if any branch fails (`JIT-6`).
            Self::flatten_term(
                schema,
                branch_plan.branch_id,
                FlattenState {
                    fields: &mut branch_fields,
                    arrays: &mut branch_arrays,
                    branches: &mut dummy_branches,
                    wire_bit_cursor: &mut branch_wire_cursor,
                    dst_byte_cursor: &mut branch_dst_cursor,
                    record_fill_byte,
                },
                true,
                "",
            )?;
            // Nested choices inside branches are deferred to the interpreter.
            if !dummy_branches.is_empty() {
                return Err(JitError::UnsupportedSchema(
                    "nested choice requires interpreter".to_string(),
                ));
            }

            // Ensure the branch consumes at least the 1-byte (8-bit) discriminator tag,
            // guaranteeing `min_wire_bytes` covers the tag byte read during dispatch.
            if branch_wire_cursor < (*wire_bit_cursor).saturating_add(8) {
                return Err(JitError::UnsupportedSchema(
                    "choice branch shorter than 1-byte discriminator tag requires interpreter"
                        .to_string(),
                ));
            }

            // Round total branch wire bits up to bytes and emit the branch layout.
            let min_bytes = branch_wire_cursor.saturating_add(7) / 8;
            let writes_tag_byte = if matches!(
                choice_plan.parse_dispatch,
                dfdl_sir::semantic::ChoiceParseDispatch::Sequential { .. }
            ) {
                true
            } else if let Some(sd_id) = branch_static_initiator_id {
                // Direct-dispatch branch with a 1-byte static initiator must emit that
                // initiator byte at `tag_bit_offset`; reject mismatched key vs. initiator.
                let init_byte = schema.static_delim(sd_id).and_then(|sd| {
                    (sd.raw.len() == 1)
                        .then(|| sd.raw.as_bytes().first().copied())
                        .flatten()
                });
                if init_byte.map(u64::from) != Some(tag_val) {
                    return Err(JitError::UnsupportedSchema(
                        "choice branch initiator byte does not match choiceBranchKey"
                            .to_string(),
                    ));
                }
                true
            } else {
                false
            };
            branches.push(JitBranchLayout {
                discriminant: discriminant_counter,
                tag_value: tag_val,
                tag_bit_offset: *wire_bit_cursor,
                tag_bit_length: 8,
                fields: branch_fields,
                arrays: branch_arrays,
                min_wire_bytes: min_bytes,
                writes_tag_byte,
            });

            // Advance schema branch index for the next branch in choice_plan.branches.
            discriminant_counter = discriminant_counter.saturating_add(1);
        }
        // Fail over to the interpreter if the choice has no branches.
        if branches.is_empty() {
            return Err(JitError::UnsupportedSchema(
                "choice has no JIT-compatible branches".to_string(),
            ));
        }
        Ok(())
    }


    /// Maps a [`DfdlSimpleType`] and wire bit width to `(dst_size, is_signed, is_float)`.
    ///
    /// Determines the destination record buffer representation for each simple type:
    /// - `Boolean` always uses 1 byte (`0x00` or `0x01`) regardless of wire width.
    /// - Fixed-width integers use their natural C-ABI power-of-two byte widths (`1`, `2`, `4`, `8`).
    /// - `Float` (`4` bytes) and `Double` (`8` bytes) set both `is_signed = true` and `is_float = true`.
    /// - `String`, `HexBinary`, and temporal/fallback types allocate `ceil(bit_len / 8)` raw bytes.
    ///
    /// # Arguments
    /// - `st`: DFDL simple type of the element.
    /// - `bit_len`: Wire bit width used to compute `ceil(bit_len / 8)` for byte-slice types.
    ///
    /// # Returns
    /// A tuple `(dst_size, is_signed, is_float)`:
    /// - `dst_size`: Destination slot width in bytes (`1`, `2`, `4`, `8` for fixed scalars,
    ///   `1` for `Boolean`, and `ceil(bit_len / 8)` for `String`, `HexBinary`, and temporal/fallback types).
    /// - `is_signed`: `true` for signed integers (`Byte`, `Short`, `Int`, `Long`) and floats (`Float`, `Double`).
    /// - `is_float`: `true` only for `Float` and `Double`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Simple Types)
    fn get_dst_storage_info(st: DfdlSimpleType, bit_len: usize) -> (usize, bool, bool) {
        // Round bit length up to whole bytes for non-fixed-width destination slots.
        let byte_len = bit_len.saturating_add(7) / 8;
        match st {
            // Booleans normalize to 1 byte (false=0, true=1) in the destination buffer.
            DfdlSimpleType::Boolean => (1, false, false),
            // 8-bit signed/unsigned integers.
            DfdlSimpleType::Byte => (1, true, false),
            DfdlSimpleType::UnsignedByte => (1, false, false),
            // 16-bit signed/unsigned integers.
            DfdlSimpleType::Short => (2, true, false),
            DfdlSimpleType::UnsignedShort => (2, false, false),
            // 32-bit signed/unsigned integers and IEEE-754 f32.
            DfdlSimpleType::Int => (4, true, false),
            DfdlSimpleType::UnsignedInt => (4, false, false),
            DfdlSimpleType::Float => (4, true, true),
            // 64-bit signed/unsigned integers and IEEE-754 f64.
            DfdlSimpleType::Long => (8, true, false),
            DfdlSimpleType::UnsignedLong => (8, false, false),
            DfdlSimpleType::Double => (8, true, true),
            // Variable-width fixed-size raw byte buffers (1-byte aligned).
            DfdlSimpleType::String
            | DfdlSimpleType::HexBinary
            | DfdlSimpleType::Time
            | DfdlSimpleType::Date
            | DfdlSimpleType::DateTime => (byte_len, false, false),
            // Fallback for any remaining simple types (rejected later by codec/validate checks).
            _ => (byte_len, false, false),
        }
    }
}
