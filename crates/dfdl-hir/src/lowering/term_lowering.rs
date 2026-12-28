//! Recursive HIR-to-SIR term lowering and emptiness/skippability analysis.

use super::*;

/// Detects whether following `TermKind::GroupRef` edges from `start` encounters a cycle.
///
/// Bounded by `terms.len()` so malformed cyclic graphs always terminate in `O(|terms|)` steps.
///
/// # Arguments
///
/// - `terms`: Slice of compiled HIR terms.
/// - `start`: Starting `GroupRef` term `NodeId`.
///
/// # Returns
///
/// `true` if the `GroupRef` chain revisits a `NodeId` or exceeds `terms.len()` steps; `false`
/// when it reaches a non-`GroupRef` target or a missing `NodeId`.
pub(super) fn group_ref_has_cycle(terms: &[CompiledTerm], start: NodeId) -> bool {
    // Track visited `GroupRef` IDs along the chain; any revisit proves a cycle.
    let mut visited = Vec::new();
    let mut cur = start;
    // Cap iterations at `terms.len()` as a secondary termination guard.
    while visited.len() <= terms.len() {
        if visited.contains(&cur) {
            return true;
        }
        visited.push(cur);
        // Advance along `GroupRef` links; reaching a non-`GroupRef` or missing node proves acyclic.
        match find_term(terms, cur).map(|t| &t.kind) {
            Some(TermKind::GroupRef(next)) => cur = *next,
            _ => return false,
        }
    }
    true
}

/// Resolves a term by `NodeId`, using O(1) index fast-path when IDs match indices.
///
/// Falls back to linear scan when `terms` is sparsely ordered or reindexed.
///
/// # Arguments
///
/// - `terms`: Slice of compiled HIR terms.
/// - `id`: Target `NodeId` to look up.
///
/// # Returns
///
/// `Some(&CompiledTerm)` if a term with `t.id == id` exists in `terms`, or `None` otherwise.
#[inline]
pub(super) fn find_term(terms: &[CompiledTerm], id: NodeId) -> Option<&CompiledTerm> {
    // Fast path: HIR terms are normally densely indexed by `NodeId.0`.
    if let Some(t) = terms.get(id.0 as usize) {
        if t.id == id {
            return Some(t);
        }
    }
    // Fallback linear search for sparse or reordered test fixtures.
    terms.iter().find(|t| t.id == id)
}

/// Returns `true` when a term's own properties may trigger unparse suspension.
///
/// Checks `outputValueCalc`, `setVariable`, `newVariableInstance`, dynamic framing/format
/// expressions (`encoding`, `byteOrder`, `length`, `occursCount`, `initiator`, `terminator`,
/// `separator`, `outputNewLine`, numeric/boolean/calendar formatting expressions,
/// `binaryFloatRep`), and dynamic escape-scheme characters (`escapeCharacter`,
/// `escapeEscapeCharacter`).
///
/// # Arguments
///
/// - `props`: Resolved HIR properties for a single term.
///
/// # Returns
///
/// `true` if any local property or statement on `props` can suspend during unparsing.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing & Suspensions)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Forward References)
pub(super) fn has_local_suspension_props(props: &ResolvedProperties) -> bool {
    // Match historical unparser suspension rules: `nil_value_prop` expressions do not trigger
    // separate unparse suspension entries unless another suspension-inducing property is present.
    let is_expr_str = |raw_opt: Option<&str>| -> bool {
        raw_opt.is_some_and(|s| {
            matches!(
                dfdl_core::expr::PropertySyntax::parse(s),
                dfdl_core::expr::PropertySyntax::Expression(_)
            )
        })
    };
    // Check calculated output values and variable-mutating statements first.
    // `outputValueCalc` may block on forward infoset paths or stream lengths; variable
    // statements mutate scoped variable slots that interact with suspension order.
    props.output_value_calc_prop.is_some()
        || !props.set_variables_compiled.is_empty()
        || !props.new_variable_instances_compiled.is_empty()
        // Dynamic framing, length, occurrence count, and delimiter expressions may reference
        // forward sibling elements or length functions requiring deferred unparse resolution.
        || props.encoding_prop.is_expression()
        || props.byte_order_prop.is_expression()
        || props.length_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.occurs_count_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.initiator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.terminator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.separator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.output_new_line_prop().is_some_and(DfdlProp::is_expression)
        // Dynamic text numeric and boolean formatting properties can depend on runtime state.
        || props
            .text_standard_decimal_separator_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_standard_grouping_separator_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_standard_exponent_rep_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_boolean_true_rep_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_boolean_false_rep_prop()
            .is_some_and(DfdlProp::is_expression)
        // Dynamic calendar pattern/locale/timezone and binary float representation properties.
        || props.calendar_pattern_prop().is_some_and(DfdlProp::is_expression)
        || props.calendar_language_prop().is_some_and(DfdlProp::is_expression)
        || props.calendar_time_zone_prop().is_some_and(DfdlProp::is_expression)
        || props.binary_float_rep_prop().is_some_and(DfdlProp::is_expression)
        // Dynamic escape-scheme character expressions (`escapeCharacter` / `escapeEscapeCharacter`).
        || props.escape_scheme.as_ref().is_some_and(|es| {
            is_expr_str(es.escape_character.as_deref())
                || is_expr_str(es.escape_escape_character.as_deref())
        })
}

/// Checks whether a term can legally produce zero infoset events during unparsing (§9.4.2, §15.1.3).
///
/// Memoized, cycle-safe recursive traversal over `terms`:
/// - Elements can be empty when `minOccurs == 0`, `outputValueCalc` is present, nillable with
///   `useNilForDefault`, or a `@default`/`@fixed` value exists, or for complex types when their
///   model group child can be empty (note: `inputValueCalc` and `occursCountKind="expression"`
///   return `false`).
/// - Sequences can be empty iff every member can be empty.
/// - Choices can be empty iff at least one branch can be empty.
/// - GroupRefs delegate to their target group.
///
/// # Arguments
///
/// - `terms`: Slice of compiled HIR terms.
/// - `term_id`: Current `NodeId` to evaluate.
/// - `depth`: Current recursion depth bounded by `MAX_COMPILE_GRAPH_DEPTH`.
/// - `visited`: Active DFS ancestor stack for cycle detection.
/// - `done`: Per-slot memoization completion flags.
/// - `out`: Per-slot memoized boolean result table.
///
/// # Returns
///
/// `Ok((can_be_empty, hit_cycle))` where `hit_cycle` suppresses memoizing incomplete cycle results.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if `depth` exceeds `MAX_COMPILE_GRAPH_DEPTH`.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Empty Element Parse Policies)
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (Choice & Empty Unparsing)
pub(super) fn compute_can_be_empty(
    terms: &[CompiledTerm],
    term_id: NodeId,
    depth: usize,
    visited: &mut Vec<NodeId>,
    done: &mut [bool],
    out: &mut [bool],
) -> DFDLResult<(bool, bool)> {
    // Reject overly deep recursive schema graphs before overflowing the call stack.
    if depth > MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::limit_static(dfdl_types::LimitKind::NestingDepth,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH during empty-footprint lowering",
        ));
    }
    let slot = term_id.0 as usize;
    // Return cached result immediately when this slot has already completed without cycles.
    if done.get(slot).copied().unwrap_or(false) {
        return Ok((out.get(slot).copied().unwrap_or(false), false));
    }
    // Fail closed (`false`) on back-edges and mark `hit_cycle` so callers do not cache partial results.
    if visited.contains(&term_id) {
        return Ok((false, true));
    }
    let Some(term) = find_term(terms, term_id) else {
        return Ok((false, false));
    };
    visited.push(term_id);
    let mut hit_cycle = false;
    let next_depth = depth.saturating_add(1);
    let empty_ok = match &term.kind {
        TermKind::Element(el) => {
            if el.min_occurs == 0 {
                // Optional/zero-minimum elements can validly emit zero occurrences.
                true
            } else if term.properties.input_value_calc_prop.is_some() {
                // `dfdl:inputValueCalc` elements are parse-only and never unparsed empty.
                false
            } else if term.properties.output_value_calc_prop.is_some() {
                // `dfdl:outputValueCalc` elements can be absent in the unparser input infoset.
                true
            } else if term.properties.occurs_count_kind == OccursCountKind::Expression {
                // Expression-counted arrays require evaluating `occursCount` and are not treated as empty.
                false
            } else {
                // Required elements can still be unparsed empty if defaulted, fixed, or nil-defaulted.
                let eff_def = el
                    .default_value
                    .as_ref()
                    .or_else(|| term.properties.fixed_value());
                if (el.is_nillable && term.properties.use_nil_for_default()) || eff_def.is_some() {
                    true
                } else {
                    match el.type_ir {
                        // A required complex element without default/nil is empty iff its group child is.
                        CompiledType::Complex(complex_id) => {
                            let (res, cyc) = compute_can_be_empty(
                                terms, complex_id, next_depth, visited, done, out,
                            )?;
                            hit_cycle |= cyc;
                            res
                        }
                        // A required simple element with no default/OVC/nil-default requires a value.
                        CompiledType::Simple(_) => false,
                    }
                }
            }
        }
        TermKind::Sequence(seq) => {
            // A sequence can be empty only when all of its members can be empty.
            let mut all = true;
            for &m_id in &seq.members {
                let (res, cyc) = compute_can_be_empty(terms, m_id, next_depth, visited, done, out)?;
                hit_cycle |= cyc;
                if !res {
                    all = false;
                    break;
                }
            }
            all
        }
        TermKind::Choice(ch) => {
            // A choice can be empty when at least one branch can be empty.
            let mut any = false;
            for &b_id in &ch.branches {
                let (res, cyc) = compute_can_be_empty(terms, b_id, next_depth, visited, done, out)?;
                hit_cycle |= cyc;
                if res {
                    any = true;
                    break;
                }
            }
            any
        }
        TermKind::GroupRef(target_id) => {
            // Group references inherit empty-unparse legality directly from their referenced group.
            let (res, cyc) =
                compute_can_be_empty(terms, *target_id, next_depth, visited, done, out)?;
            hit_cycle |= cyc;
            res
        }
    };
    let _ = visited.pop();
    // Memoize only when no cycle truncated the traversal.
    if !hit_cycle {
        if let Some(d) = done.get_mut(slot) {
            *d = true;
        }
        if let Some(o) = out.get_mut(slot) {
            *o = empty_ok;
        }
    }
    Ok((empty_ok, hit_cycle))
}

/// Checks whether a term has zero visible infoset footprint when matching choice branch starts.
///
/// Hidden terms (`is_hidden == true`, §14.5) produce zero infoset events and are always skippable;
/// elements are never skippable; sequences are skippable iff all members are skippable; choices
/// are skippable iff any branch is skippable; group references delegate to their target.
///
/// # Arguments
///
/// - `terms`: Slice of compiled HIR terms.
/// - `term_id`: Current `NodeId` to evaluate.
/// - `depth`: Current recursion depth bounded by `MAX_COMPILE_GRAPH_DEPTH`.
/// - `visited`: Active DFS ancestor stack for cycle detection.
/// - `done`: Per-slot memoization completion flags.
/// - `out`: Per-slot memoized boolean result table.
///
/// # Returns
///
/// `Ok((is_skippable, hit_cycle))`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if `depth` exceeds `MAX_COMPILE_GRAPH_DEPTH`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (Choice Unparsing)
pub(super) fn compute_skippable_for_choice_match(
    terms: &[CompiledTerm],
    term_id: NodeId,
    depth: usize,
    visited: &mut Vec<NodeId>,
    done: &mut [bool],
    out: &mut [bool],
) -> DFDLResult<(bool, bool)> {
    // Bound recursion depth identically to `compute_can_be_empty`.
    if depth > MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::limit_static(dfdl_types::LimitKind::NestingDepth,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH during choice-match lowering",
        ));
    }
    let slot = term_id.0 as usize;
    // Reuse memoized result when available.
    if done.get(slot).copied().unwrap_or(false) {
        return Ok((out.get(slot).copied().unwrap_or(false), false));
    }
    // Cycle back-edges fail closed (`false`) and avoid polluting memoization tables.
    if visited.contains(&term_id) {
        return Ok((false, true));
    }
    let Some(term) = find_term(terms, term_id) else {
        return Ok((false, false));
    };
    // Hidden terms emit no visible infoset events, so choice unparse matching can skip past them.
    if term.properties.is_hidden {
        if let Some(d) = done.get_mut(slot) {
            *d = true;
        }
        if let Some(o) = out.get_mut(slot) {
            *o = true;
        }
        return Ok((true, false));
    }
    visited.push(term_id);
    let mut hit_cycle = false;
    let next_depth = depth.saturating_add(1);
    let skip = match &term.kind {
        // Non-hidden elements always produce infoset structure when present and cannot be skipped.
        TermKind::Element(_) => false,
        // A non-hidden sequence is skippable only when all its members are skippable.
        TermKind::Sequence(seq) => {
            let mut all = true;
            for &m_id in &seq.members {
                let (res, cyc) = compute_skippable_for_choice_match(
                    terms, m_id, next_depth, visited, done, out,
                )?;
                hit_cycle |= cyc;
                if !res {
                    all = false;
                    break;
                }
            }
            all
        }
        // A non-hidden choice is skippable when at least one branch is skippable.
        TermKind::Choice(ch) => {
            let mut any = false;
            for &b_id in &ch.branches {
                let (res, cyc) = compute_skippable_for_choice_match(
                    terms, b_id, next_depth, visited, done, out,
                )?;
                hit_cycle |= cyc;
                if res {
                    any = true;
                    break;
                }
            }
            any
        }
        // Non-hidden group references delegate to their referenced group.
        TermKind::GroupRef(g_id) => {
            let (res, cyc) =
                compute_skippable_for_choice_match(terms, *g_id, next_depth, visited, done, out)?;
            hit_cycle |= cyc;
            res
        }
    };
    let _ = visited.pop();
    // Commit memoized result only when traversal remained acyclic.
    if !hit_cycle {
        if let Some(d) = done.get_mut(slot) {
            *d = true;
        }
        if let Some(o) = out.get_mut(slot) {
            *o = skip;
        }
    }
    Ok((skip, hit_cycle))
}

/// Checks if every `BinaryBoolean` rep value fits in `bits` and does not collide (avoiding hidden SDEs).
///
/// Ensures `BinaryBooleanRep::Value(v)` lies in `[0, min(u32::MAX, (1 << bits) - 1)]` and that
/// when both `true_rep` and `false_rep` specify numeric values, they are distinct.
///
/// # Arguments
///
/// - `true_rep`: Lowered `dfdl:binaryBooleanTrueRep`.
/// - `false_rep`: Lowered `dfdl:binaryBooleanFalseRep`.
/// - `bits`: Bit width of the binary boolean field (`1..=32`).
///
/// # Returns
///
/// `true` when both representations fit in `bits` bits without colliding.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
pub(super) fn boolean_reps_valid_for_bits(
    true_rep: BinaryBooleanRep,
    false_rep: BinaryBooleanRep,
    bits: usize,
) -> bool {
    // Validates one rep value against `bits`-bit unsigned range; returns `None` on overflow.
    let fits = |rep: BinaryBooleanRep| -> Option<Option<u64>> {
        match rep {
            BinaryBooleanRep::Value(v) => {
                // DFDL binary boolean reps are unsigned 32-bit quantities.
                if v < 0 || v > i64::from(u32::MAX) {
                    return None;
                }
                let u = v as u64;
                // Sub-32-bit fields restrict the maximum representable unsigned integer to `2^bits - 1`.
                if bits < 32 {
                    let limit = 1u64.checked_shl(bits as u32)?;
                    if u >= limit {
                        return None;
                    }
                }
                Some(Some(u))
            }
            BinaryBooleanRep::NotSpecified | BinaryBooleanRep::Empty => Some(None),
        }
    };
    let (Some(t), Some(f)) = (fits(true_rep), fits(false_rep)) else {
        return false;
    };
    // Distinct numeric reps (or wildcard/empty) are required to avoid runtime ambiguity.
    !matches!((t, f), (Some(tv), Some(fv)) if tv == fv)
}

/// Shared immutable inputs and mutable memoization state for [`lower_term_recursive`].
pub(super) struct TermLoweringCtx<'a> {
    pub(super) terms: &'a [CompiledTerm],
    pub(super) codecs: &'a [Option<PhysicalCodecPlan>],
    pub(super) framings: &'a [Option<FramingPlan>],
    pub(super) local_effects: &'a [EffectFlags],
    pub(super) can_be_empty: &'a [bool],
    pub(super) visiting: &'a mut [bool],
    pub(super) computed: &'a mut [bool],
    pub(super) analyses: &'a mut [TermAnalysis],
}

/// Cycle-safe, depth-bounded memoized lowering for `term_id` and its descendants.
///
/// Synthesizes a complete `TermAnalysis` record containing `has_representation`,
/// `requires_representation`, `has_required_zero_repr_work`, `can_suspend`, `presence`,
/// `bit_length`, `local_effects`, `subtree_effects`, `can_be_empty`, and
/// `constant_content_and_value_bits`.
///
/// # Arguments
///
/// - `terms`: Slice of compiled HIR terms.
/// - `term_id`: Target term `NodeId` to analyze.
/// - `depth`: Current recursion depth bounded by `MAX_COMPILE_GRAPH_DEPTH`.
/// - `codecs`: Precomputed per-slot `PhysicalCodecPlan` table.
/// - `framings`: Precomputed per-slot `FramingPlan` table.
/// - `local_effects`: Precomputed per-slot `EffectFlags` table.
/// - `can_be_empty`: Precomputed per-slot empty-unparse flags.
/// - `visiting`: Active DFS cycle guard table indexed by `NodeId`.
/// - `computed`: Memoization completion flags indexed by `NodeId`.
/// - `analyses`: Output table storing computed `TermAnalysis` per `NodeId` slot.
///
/// # Returns
///
/// Computed (or memoized) `TermAnalysis` for `term_id`. On cycles or missing `NodeId`s,
/// fails closed with `VariableOrNillable`, unbounded `[0..None]` length, and `false`
/// representation flags.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if `depth` exceeds `MAX_COMPILE_GRAPH_DEPTH`.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Representation)
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Content & Value Regions)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Properties)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
pub(super) fn lower_term_recursive(
    ctx: &mut TermLoweringCtx<'_>,
    term_id: NodeId,
    depth: usize,
) -> DFDLResult<TermAnalysis> {
    let terms = ctx.terms;
    let codecs = ctx.codecs;
    let framings = ctx.framings;
    let local_effects = ctx.local_effects;
    let can_be_empty = ctx.can_be_empty;
    // Bound traversal depth to prevent stack overflow on pathological schema graphs.
    if depth > MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::limit_static(dfdl_types::LimitKind::NestingDepth,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH during term lowering",
        ));
    }
    let slot = term_id.0 as usize;
    // Return memoized result if this slot was already lowered.
    if ctx.computed.get(slot).copied().unwrap_or(false) {
        if let Some(a) = ctx.analyses.get(slot) {
            return Ok(a.clone());
        }
    }
    if ctx.visiting.get(slot).copied().unwrap_or(false) {
        // Recursive schema cycle (only possible in malformed/manually mutated graphs): fail closed
        // with no representation, variable presence, unbounded `[0..None]` length, and no constants.
        return Ok(TermAnalysis::conservative(Presence::VariableOrNillable));
    }
    // Missing `NodeId` slot (possible in malformed test fixtures): fail closed identically.
    let Some(term) = find_term(terms, term_id) else {
        return Ok(TermAnalysis::conservative(Presence::VariableOrNillable));
    };

    // Mark slot active on the DFS recursion stack to detect back-edges.
    if let Some(v) = ctx.visiting.get_mut(slot) {
        *v = true;
    }

    // Read precomputed slot metadata (falling back cleanly to locally lowered framing if absent).
    let props = &term.properties;
    let default_framing = framing::framing_plan_from_term(term);
    let framing = framings
        .get(slot)
        .and_then(Option::as_ref)
        .unwrap_or(&default_framing);
    let local_eff = local_effects
        .get(slot)
        .copied()
        .unwrap_or(EffectFlags::NONE);
    let can_be_empty_flag = can_be_empty.get(slot).copied().unwrap_or(false);
    // Classify presence: `Calculated` for IVC, `RequiredSingle` for mandatory non-nillable
    // singletons and groups, or `VariableOrNillable` for arrays/optional/nillable elements.
    let presence = if props.input_value_calc_prop.is_some() {
        // Parse-only computed elements consume no physical representation.
        Presence::Calculated
    } else if let TermKind::Element(ref elem) = term.kind {
        // Strictly `[1..1]` non-nillable elements always serialize/parse an instance.
        if elem.min_occurs == 1 && elem.max_occurs == Some(1) && !elem.is_nillable {
            Presence::RequiredSingle
        } else {
            // Optional (`minOccurs == 0`), repeating (`maxOccurs > 1`), or nillable elements vary.
            Presence::VariableOrNillable
        }
    } else {
        // Sequences, choices, and group refs always execute once at their lexical position.
        Presence::RequiredSingle
    };

    // Initialize accumulators before descending into children/members/branches.
    let framing_implies_rep = framing.implies_representation();
    let local_suspends = has_local_suspension_props(props);
    let mut subtree_eff = local_eff;
    let mut child_has_rep = false;
    let mut child_requires_rep = false;
    let mut child_has_zero_repr_work = false;
    let mut child_suspends = false;
    let next_depth = depth.saturating_add(1);

    // Aggregate child/member/branch bounds, representation flags, suspension, and subtree effects.
    let (bit_length, constant_bits) = match &term.kind {
        TermKind::Element(elem) => match elem.type_ir {
            CompiledType::Simple(_) => {
                // Non-IVC simple elements always possess physical wire representation.
                child_has_rep = true;
                child_requires_rep = true;
                let codec_opt = codecs.get(slot).and_then(Option::as_ref);
                compute_simple_bounds_and_constant(props, framing, local_eff, codec_opt)
            }
            CompiledType::Complex(child_id) => {
                let child = lower_term_recursive(ctx, child_id, next_depth)?;
                subtree_eff = subtree_eff.union(child.subtree_effects);
                child_suspends = child.can_suspend;
                // Explicit/prefixed/pattern complex lengths establish representation even if the
                // underlying model group itself is empty.
                let explicit_complex_len = matches!(
                    framing.content_boundary,
                    ContentBoundary::ExplicitExpr(_)
                        | ContentBoundary::ExplicitUnspecified
                        | ContentBoundary::FixedBits(_)
                        | ContentBoundary::FixedChars(_)
                        | ContentBoundary::Prefixed
                        | ContentBoundary::Pattern
                );
                child_has_rep = explicit_complex_len || child.has_representation;
                child_requires_rep = explicit_complex_len || child.requires_representation;
                child_has_zero_repr_work = child.has_required_zero_repr_work;

                compute_complex_element_bounds(
                    framing,
                    framings,
                    elem.is_nillable,
                    child_id,
                    &child,
                    local_eff,
                    subtree_eff,
                )
            }
        },
        TermKind::Sequence(seq) => {
            // Ordered sequences with implicit length, clean framing, and no disallowed effects
            // accumulate exact `const_sum` bit widths across required single-occurrence members.
            let mut sum_min = 0usize;
            let mut sum_max: Option<usize> = Some(0);
            let mut const_sum: Option<usize> = if props.sequence_kind == SequenceKind::Ordered
                && framing.has_no_delimiter_or_skip_framing()
                && !local_eff.intersects(DISALLOWED_CONST_LEN_EFFECTS)
                && framing.content_boundary == ContentBoundary::Implicit
            {
                Some(0)
            } else {
                None
            };

            // Sum lower/upper bounds across sequence members and check `const_sum` eligibility.
            for &member_id in &seq.members {
                // Recursively lower member term first to obtain its bit bounds and effects.
                let member = lower_term_recursive(ctx, member_id, next_depth)?;
                // Propagate subtree effects, representation presence, and unparse suspension flag.
                subtree_eff = subtree_eff.union(member.subtree_effects);
                child_has_rep |= member.has_representation;
                child_suspends |= member.can_suspend;

                // Optional (`minOccurs == 0`) members can be omitted and therefore do not force
                // `requires_representation` or `has_required_zero_repr_work` on the enclosing sequence.
                let member_term = find_term(terms, member_id);
                let member_is_optional_elem = matches!(
                    member_term,
                    Some(CompiledTerm {
                        kind: TermKind::Element(me),
                        ..
                    }) if me.min_occurs == 0
                );
                if !member_is_optional_elem {
                    child_requires_rep |= member.requires_representation;
                    child_has_zero_repr_work |= member.has_required_zero_repr_work;
                }

                // Compute static occurrence multipliers and offset-invariance for this member.
                let member_term = find_term(terms, member_id);
                let member_framing = framings.get(member_id.0 as usize).and_then(Option::as_ref);
                let (min_mult, max_mult, member_offset_ok) = if let Some(mt) = member_term {
                    // Offset invariance guarantees member alignment cannot inject dynamic padding
                    // depending on the sequence's runtime starting bit offset.
                    let ok = member_framing.is_some_and(|mf| {
                        mf.is_offset_invariant_aligned() && mf.has_no_delimiter_or_skip_framing()
                    });
                    match mt.kind {
                        // Elements scale by declared `(min_occurs, max_occurs)` occurrence bounds.
                        TermKind::Element(ref me) => (me.min_occurs, me.max_occurs, ok),
                        // Model groups inside a sequence execute once (`[1..1]`).
                        _ => (1, Some(1), ok),
                    }
                } else {
                    // Missing member fallback conservatively yields `[0..None]` and non-invariant offset.
                    (0, None, false)
                };

                // Accumulate lower/upper bit bounds using saturating/checked arithmetic.
                sum_min =
                    sum_min.saturating_add(member.bit_length.min_bits().saturating_mul(min_mult));
                sum_max = match (sum_max, member.bit_length.max_bits(), max_mult) {
                    (Some(cur), Some(m_max), Some(mult)) => {
                        m_max.checked_mul(mult).and_then(|v| cur.checked_add(v))
                    }
                    _ => None,
                };

                // Preserve constant bit sum only when every member is a non-suspending,
                // non-prefixed `RequiredSingle` with offset-invariant alignment and no delimiters/skips.
                // `Prefixed` members store payload-only constant widths (excluding prefix headers) (`AUD-C04`).
                let member_not_prefixed = member_framing
                    .is_some_and(|mf| !matches!(mf.content_boundary, ContentBoundary::Prefixed));
                const_sum = if let (Some(acc), Some(m_const), true) = (
                    const_sum,
                    member.constant_content_and_value_bits(),
                    member.presence == Presence::RequiredSingle
                        && member_offset_ok
                        && member_not_prefixed
                        && !member.can_suspend,
                ) {
                    acc.checked_add(m_const)
                } else {
                    None
                };
            }

            // Invalidate constant/max bounds if sequence framing, alignment, or dynamic expressions
            // could introduce variable skips, alignment padding, or dynamic lengths.
            if !framing.has_no_delimiter_or_skip_framing()
                || !framing.is_offset_invariant_aligned()
                || analysis::has_dynamic_expression_props(props)
            {
                const_sum = None;
                sum_max = None;
            }
            // Any disallowed side-effect within the sequence subtree disqualifies constant-length bypass.
            if subtree_eff.intersects(DISALLOWED_CONST_LEN_EFFECTS) {
                const_sum = None;
            }
            // Collapse `[min, max]` to `Exact` when `const_sum` holds or static `min == max`.
            let bounds = match (const_sum, sum_max) {
                // Exact sum of constant non-suspending singletons.
                (Some(exact), _) => BitLengthBounds::Exact(exact),
                // Exact static bounds when every member has `min == max` under clean framing.
                (None, Some(max))
                    if min_eq_max_static(props, framing, &seq.members, framings, ctx.analyses)
                        && sum_min == max =>
                {
                    BitLengthBounds::Exact(max)
                }
                // Otherwise retain conservative `[sum_min..sum_max]` bounds.
                (None, max) => BitLengthBounds::Range { min: sum_min, max },
            };
            (bounds, const_sum)
        }
        TermKind::Choice(choice) => {
            // Choices take `min` across branches and `max` across branches; `Exact` applies only
            // when all branches share the identical exact width under clean implicit framing.
            let mut min_bits = usize::MAX;
            let mut max_bits: Option<usize> = Some(0);
            let mut common_exact: Option<usize> = None;
            let mut all_exact_same = !choice.branches.is_empty();
            let mut all_branches_require_rep = !choice.branches.is_empty();
            let mut all_branches_zero_repr_work = !choice.branches.is_empty();

            for (idx, &branch_id) in choice.branches.iter().enumerate() {
                let br = lower_term_recursive(ctx, branch_id, next_depth)?;
                subtree_eff = subtree_eff.union(br.subtree_effects);
                child_has_rep |= br.has_representation;
                child_suspends |= br.can_suspend;

                // Optional (`minOccurs == 0`) branch elements mean the choice can take that
                // branch with zero wire representation or zero-repr work.
                let branch_is_optional_elem = matches!(
                    find_term(terms, branch_id),
                    Some(CompiledTerm {
                        kind: TermKind::Element(be),
                        ..
                    }) if be.min_occurs == 0
                );
                if branch_is_optional_elem {
                    all_branches_require_rep = false;
                    all_branches_zero_repr_work = false;
                } else {
                    all_branches_require_rep &= br.requires_representation;
                    all_branches_zero_repr_work &= br.has_required_zero_repr_work;
                }

                // Narrow min and widen max across all branches.
                min_bits = min_bits.min(br.bit_length.min_bits());
                max_bits = match (max_bits, br.bit_length.max_bits()) {
                    (Some(cur), Some(bmax)) => Some(cur.max(bmax)),
                    _ => None,
                };
                // Track whether every branch has the exact same constant bit width.
                match (idx, br.bit_length.exact(), common_exact) {
                    (0, Some(b), _) => common_exact = Some(b),
                    (_, Some(b), Some(prev)) if b == prev => {}
                    _ => all_exact_same = false,
                }
            }
            // Empty choice (`branches.is_empty()`) has 0 minimum bits instead of `usize::MAX`.
            if choice.branches.is_empty() {
                min_bits = 0;
            }
            let bounds = if all_exact_same
                && framing.has_no_delimiter_or_skip_framing()
                && framing.content_boundary == ContentBoundary::Implicit
            {
                if let Some(exact) = common_exact {
                    BitLengthBounds::Exact(exact)
                } else {
                    BitLengthBounds::Range {
                        min: min_bits,
                        max: max_bits,
                    }
                }
            } else {
                BitLengthBounds::Range {
                    min: min_bits,
                    max: max_bits,
                }
            };
            child_requires_rep = all_branches_require_rep;
            child_has_zero_repr_work = all_branches_zero_repr_work;
            // Choices never claim `constant_content_and_value_bits` directly.
            (bounds, None)
        }
        TermKind::GroupRef(target_id) => {
            // Group references forward target properties when local framing/alignment are clean.
            let target = lower_term_recursive(ctx, *target_id, next_depth)?;
            // Merge target effects, representation flags, and suspension status into the ref node.
            subtree_eff = subtree_eff.union(target.subtree_effects);
            child_has_rep = target.has_representation;
            child_requires_rep = target.requires_representation;
            child_has_zero_repr_work = target.has_required_zero_repr_work;
            child_suspends = target.can_suspend;

            // Preserve target constant bit width and exact bounds only when neither the group ref
            // nor the target introduces alignment shifts, delimiters, skips, or suspensions.
            let framing_clean =
                framing.has_no_delimiter_or_skip_framing() && framing.is_offset_invariant_aligned();
            let target_offset_ok = framings
                .get(target_id.0 as usize)
                .and_then(Option::as_ref)
                .is_some_and(FramingPlan::is_offset_invariant_aligned);
            // Constant length requires clean framing on both ends, no suspensions/effects, and
            // mandatory single-occurrence target presence.
            let const_bits = if framing_clean
                && target_offset_ok
                && !local_suspends
                && !subtree_eff.intersects(DISALLOWED_CONST_LEN_EFFECTS)
                && target.presence == Presence::RequiredSingle
            {
                target.constant_content_and_value_bits()
            } else {
                None
            };
            // Degrade exact bounds to an open upper range if `GroupRef` framing adds skips/delims.
            let bounds = if framing_clean {
                target.bit_length
            } else {
                BitLengthBounds::Range {
                    min: target.bit_length.min_bits(),
                    max: None,
                }
            };
            (bounds, const_bits)
        }
    };

    // Derive final representation flags: IVC elements consume zero wire bits yet still require
    // zero-representation evaluation work at runtime.
    let has_representation = if props.input_value_calc_prop.is_some() {
        // `dfdl:inputValueCalc` never reads or writes physical bitstream data (§17).
        false
    } else if framing_implies_rep {
        // Framing constructs (skips, delimiters, explicit/prefixed length) establish physical presence.
        true
    } else {
        // Otherwise inherit representation presence from child/members/branches/target.
        child_has_rep
    };

    // Strict representation requirement triggers if local skips/delimiters exist or children require it.
    let requires_representation = if props.input_value_calc_prop.is_some() {
        false
    } else if framing.leading_skip_bits > 0
        || framing.trailing_skip_bits > 0
        || !framing.initiator.is_none()
        || !framing.terminator.is_none()
    {
        // Local skip or delimiter framing mandates consuming/emitting physical framing bytes/bits.
        true
    } else {
        child_requires_rep
    };

    // IVC elements always require runtime calculation even though they consume zero wire bits.
    let has_required_zero_repr_work = if props.input_value_calc_prop.is_some() {
        true
    } else {
        child_has_zero_repr_work
    };

    // Term can suspend if either its own properties or any descendant can trigger suspension.
    let can_suspend = local_suspends || child_suspends;

    // IVC elements occupy `0` physical bits and have no constant wire measurement.
    let final_bounds = if props.input_value_calc_prop.is_some() {
        BitLengthBounds::Exact(0)
    } else {
        bit_length
    };
    let final_const = if props.input_value_calc_prop.is_some() {
        None
    } else {
        constant_bits
    };

    // M06/M07: Precompute 1-byte static length/value-independence/reservation flags for simple elements.
    let static_length_flags = if let TermKind::Element(ref elem) = term.kind {
        if let CompiledType::Simple(st) = elem.type_ir {
            use dfdl_sir::semantic::analysis::{implicit_binary_bit_width, StaticLengthFlags};
            use dfdl_sir::types::{LengthKind, LengthUnits, Representation};
            let mut flags = StaticLengthFlags::NONE;
            let is_implicit_bin_fixed = framing.representation == Representation::Binary
                && implicit_binary_bit_width(st).is_some();
            if is_implicit_bin_fixed {
                flags = flags.union(StaticLengthFlags::IMPLICIT_BINARY_FIXED_WIDTH);
            }
            let is_reservable = framing.representation == Representation::Binary
                && framing.initiator.is_none()
                && framing.terminator.is_none()
                && ((framing.length_kind == LengthKind::Explicit
                    && framing.explicit_length.is_some())
                    || (framing.length_kind == LengthKind::Implicit && is_implicit_bin_fixed));
            if is_reservable {
                flags = flags.union(StaticLengthFlags::FIXED_BINARY_RESERVABLE);
            }
            let is_text_cal = framing.representation == Representation::Text
                && matches!(
                    st,
                    dfdl_infoset::DfdlSimpleType::Date
                        | dfdl_infoset::DfdlSimpleType::Time
                        | dfdl_infoset::DfdlSimpleType::DateTime
                );
            let is_text_num_pat = framing.representation == Representation::Text
                && props.text_number_pattern().is_some();
            let has_explicit_const =
                framing.length_kind == LengthKind::Explicit && framing.explicit_length.is_some();
            if has_explicit_const && !is_text_cal && !is_text_num_pat {
                if matches!(framing.length_units, LengthUnits::Bits | LengthUnits::Bytes) {
                    flags = flags.union(StaticLengthFlags::EXPLICIT_VALUE_INDEPENDENT_STATIC_ENC);
                } else if framing.length_units == LengthUnits::Characters
                    && st != dfdl_infoset::DfdlSimpleType::HexBinary
                {
                    flags = flags
                        .union(StaticLengthFlags::EXPLICIT_VALUE_INDEPENDENT_IF_FIXED_CHAR_ENC);
                }
            }
            if framing.length_kind == LengthKind::Implicit && is_implicit_bin_fixed {
                flags = flags.union(StaticLengthFlags::IMPLICIT_VALUE_INDEPENDENT);
            }
            flags
        } else {
            dfdl_sir::semantic::analysis::StaticLengthFlags::NONE
        }
    } else {
        dfdl_sir::semantic::analysis::StaticLengthFlags::NONE
    };

    // Construct the finalized `TermAnalysis` record from aggregated flags, bounds, and effects.
    let analysis = TermAnalysis::from_parts(dfdl_sir::semantic::analysis::TermAnalysisParts {
        has_representation,
        requires_representation,
        has_required_zero_repr_work,
        can_suspend,
        presence,
        bit_length: final_bounds,
        local_effects: local_eff,
        subtree_effects: subtree_eff,
        can_be_empty_on_unparse: can_be_empty_flag,
        constant_content_and_value_bits: final_const,
        is_empty_statement_sequence: false,
        static_length_flags,
    });

    // Clear active DFS visit flag and memoize the finalized `TermAnalysis`.
    if let Some(v) = ctx.visiting.get_mut(slot) {
        *v = false;
    }
    if let Some(c) = ctx.computed.get_mut(slot) {
        *c = true;
    }
    if let Some(dst) = ctx.analyses.get_mut(slot) {
        *dst = analysis.clone();
    }
    Ok(analysis)
}
