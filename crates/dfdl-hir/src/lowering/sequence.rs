//! HIR-to-SIR lowering for `OccurrencePlan`, `SequencePlan`, and `FixedBinarySequencePlan`.

use crate::ir::{
    CompiledElement, CompiledSequence, CompiledTerm, CompiledType, ResolvedProperties, TermKind,
};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use dfdl_core::encoding::EncodingKind;
use dfdl_infoset::DfdlSimpleType;
use dfdl_io::io::{BitOrder, ByteOrder};
use dfdl_sir::semantic::{
    AlignedFixedOp, AlignedScalarOp, BcdFieldKind, CalendarPlan, CalendarPlanId,
    DefaultSynthesisKind, DelimiterKind, FixedBinaryFieldStep, FixedBinaryIneligibilityReason,
    FixedBinaryScalarCodec, FixedBinarySequencePlan, OccurrencePlan, SequenceMemberPlan,
    SequencePlan, SuspensionPlan, TermAnalysis,
};
use dfdl_sir::types::{
    AlignmentKind, BinaryBooleanRep, BinaryCalendarRep, BinaryFloatRep, BinaryNumberRep,
    CalendarCheckPolicy, DfdlProp, LengthKind, LengthUnits, NodeId, OccursCountKind,
    ParseUnparsePolicy, Representation, SeparatorSuppressionPolicy, SequenceKind,
    TextJustification, TextPadKind, TextTrimKind,
};
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_types::limits::{
    MAX_COMPILE_GRAPH_DEPTH, MAX_FIXED_BINARY_STEPS_PER_PLAN, MAX_FIXED_BINARY_TOTAL_STEPS,
};
use dfdl_types::QName;

/// Lowers static occurrence metadata from an element term and its precomputed emptiness flag.
///
/// # Arguments
///
/// * `term` - Enclosing compiled term providing resolved DFDL properties and statements.
/// * `elem` - Compiled element payload providing `minOccurs`, `maxOccurs`, nillability, default,
///   and type (`Simple` vs. `Complex`).
/// * `can_be_empty_on_unparse` - Precomputed flag from term analysis indicating whether an
///   empty infoset node is valid during unparsing.
///
/// # Returns
///
/// A populated `OccurrencePlan` ready for parser and unparser occurrence loops.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default synthesis precedence)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`nilValue` empty-string entities)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind` classification)
#[must_use]
pub fn lower_occurrence_plan(
    term: &CompiledTerm,
    elem: &CompiledElement,
    can_be_empty_on_unparse: bool,
) -> OccurrencePlan {
    let props = &term.properties;
    // Classify scalar vs. array multiplicity using XSD minOccurs/maxOccurs.
    let is_scalar = elem.min_occurs == 1 && elem.max_occurs == Some(1);
    let is_array = elem.max_occurs != Some(1);
    let occurs_count_kind = props.occurs_count_kind;
    // Extract constant occursCount; dynamic expressions evaluate at runtime instead.
    let occurs_count_constant = match props.occurs_count_prop.as_ref() {
        Some(crate::ir::DfdlProp::Constant(n)) => Some(*n),
        _ => None,
    };
    // Scalar elements ignore Parsed/StopValue array iteration modes.
    let is_parsed = occurs_count_kind == OccursCountKind::Parsed && !is_scalar;
    let is_stop_value = occurs_count_kind == OccursCountKind::StopValue && !is_scalar;
    // Only represented simple elements without inputValueCalc parse directly from the stream.
    let is_simple_repr =
        matches!(elem.type_ir, CompiledType::Simple(_)) && props.input_value_calc_prop.is_none();
    // Statements attached to an element must still execute even if input is at EOF.
    let has_eof_statements = props.discriminator.is_some()
        || !props.asserts.is_empty()
        || !props.new_variable_instances_compiled.is_empty();
    // Nillable elements whose nilValue permits empty/whitespace (%ES; or %WSP*;) can match at EOF.
    let nillable_allows_empty_at_eof = elem.is_nillable
        && props.nil_value_str().is_some_and(|nv| {
            nv.split_whitespace()
                .any(|tok| tok == "%ES;" || tok == "%WSP*;")
        });
    // Precedence per DFDL §9.4.2 & §13.16 Table 43: `useNilForDefault="yes"` overrides XSD
    // `default`/`fixed`, which override empty-complex synthesis.
    let default_synthesis = if elem.is_nillable && props.use_nil_for_default() {
        DefaultSynthesisKind::Nil
    } else if elem.default_value.is_some() || props.fixed_value().is_some() {
        DefaultSynthesisKind::Value
    } else if matches!(elem.type_ir, CompiledType::Complex(_)) {
        DefaultSynthesisKind::EmptyComplex
    } else {
        DefaultSynthesisKind::None
    };

    OccurrencePlan {
        min_occurs: elem.min_occurs,
        max_occurs: elem.max_occurs,
        occurs_count_kind,
        occurs_count_constant,
        is_scalar,
        is_array,
        is_parsed,
        is_stop_value,
        is_simple_repr,
        has_eof_statements,
        nillable_allows_empty_at_eof,
        default_synthesis,
        empty_element_parse_policy: props.empty_element_parse_policy,
        use_nil_for_default: props.use_nil_for_default(),
        can_be_empty_on_unparse,
    }
}

/// Lowers a `SequencePlan` from `seq_term` and its `CompiledSequence` using precomputed
/// per-node `TermAnalysis` and refined `SuspensionPlan` metadata with the default
/// `MAX_FIXED_BINARY_TOTAL_STEPS` schema budget and no calendar table.
///
/// # Arguments
///
/// * `terms` - Full compiled term arena for the schema.
/// * `analyses` - Per-node `TermAnalysis` entries indexed by `NodeId`.
/// * `suspensions` - Per-node `SuspensionPlan` entries indexed by `NodeId`.
/// * `seq_term` - Compiled term wrapping `seq` and carrying its `ResolvedProperties`.
/// * `seq` - Compiled sequence member list to lower.
///
/// # Returns
///
/// Lowered `SequencePlan` on success.
///
/// # Errors
///
/// Propagates `DFDLErrorKind::ImplementationLimit` or `DFDLErrorKind::SchemaDefinition`
/// if inspecting a member's group-reference chain exceeds `MAX_COMPILE_GRAPH_DEPTH` or
/// encounters a cycle.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Sequence groups and separators)
pub fn sequence_plan_try_lower(
    terms: &[CompiledTerm],
    analyses: &[TermAnalysis],
    suspensions: &[SuspensionPlan],
    seq_term: &CompiledTerm,
    seq: &CompiledSequence,
) -> DFDLResult<SequencePlan> {
    let mut budget = MAX_FIXED_BINARY_TOTAL_STEPS;
    sequence_plan_try_lower_with_budget(
        terms,
        analyses,
        suspensions,
        seq_term,
        seq,
        &[],
        &[],
        &mut budget,
    )
}

/// Lowers a `SequencePlan` while enforcing a schema-wide remaining step budget for
/// `FixedBinarySequencePlan` (`W05`).
///
/// # Arguments
///
/// * `terms` - Full compiled term arena for the schema.
/// * `analyses` - Per-node `TermAnalysis` entries indexed by `NodeId`.
/// * `suspensions` - Per-node `SuspensionPlan` entries indexed by `NodeId`.
/// * `seq_term` - Compiled term wrapping `seq`.
/// * `seq` - Compiled sequence member list to lower.
/// * `term_calendars` - Per-node optional `CalendarPlanId` table indexed by `NodeId`.
/// * `calendars` - Deduplicated `CalendarPlan` pool used to precompute `all_bcd_strict_compiled`.
/// * `remaining_total_budget` - Mutable schema-wide step counter decremented when a
///   `FixedBinarySequencePlan` succeeds.
///
/// # Returns
///
/// Lowered `SequencePlan` with per-member lookahead flags and optional `fixed_binary` plan.
///
/// # Errors
///
/// Returns `Err` if `term_is_empty_statement_sequence_static` hits a cyclic `GroupRef` or
/// exceeds `MAX_COMPILE_GRAPH_DEPTH`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Sequence separators and infix scoping)
/// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered sequences)
#[allow(clippy::too_many_arguments)]
pub fn sequence_plan_try_lower_with_budget(
    terms: &[CompiledTerm],
    analyses: &[TermAnalysis],
    suspensions: &[SuspensionPlan],
    seq_term: &CompiledTerm,
    seq: &CompiledSequence,
    term_calendars: &[Option<CalendarPlanId>],
    calendars: &[CalendarPlan],
    remaining_total_budget: &mut usize,
) -> DFDLResult<SequencePlan> {
    let props = &seq_term.properties;
    // Classify sequence separator as absent, static literal, or runtime expression.
    let separator =
        DelimiterKind::from_prop_and_str(props.separator_prop.as_ref(), props.separator_str());
    let sep_policy = props.separator_suppression_policy;
    let member_count = seq.members.len();
    let mut members = Vec::with_capacity(member_count);

    // Precompute suffix presence in a single reverse O(N) pass so each member knows
    // whether any later sibling in the same sequence can produce physical bits (or is a
    // non-hidden empty sequence reserving a separator slot).
    let mut has_following_rep = alloc::vec![false; member_count];
    let mut seen_following_rep = false;
    for rev_idx in (0..member_count).rev() {
        // Record whether any member strictly after `rev_idx` has representation.
        if let Some(slot) = has_following_rep.get_mut(rev_idx) {
            *slot = seen_following_rep;
        }
        if let Some(&member_id) = seq.members.get(rev_idx) {
            // Check precomputed representation flag from TermAnalysis.
            let next_has_rep = analyses
                .get(member_id.0 as usize)
                .is_some_and(|a| a.has_representation);
            // Direct non-hidden empty sequences still count as following slots under policy Never.
            let next_empty_non_hidden = find_term(terms, member_id).is_some_and(|nt| {
                matches!(
                    nt.kind,
                    TermKind::Sequence(ref s) if s.members.is_empty() && !nt.properties.is_hidden
                )
            });
            seen_following_rep |= next_has_rep || next_empty_non_hidden;
        }
    }

    // Reuse a scratch visited stack across members to detect GroupRef cycles without
    // allocating per member.
    let mut empty_visited = Vec::new();
    for (idx, &member_id) in seq.members.iter().enumerate() {
        let member_term = find_term(terms, member_id);
        let member_analysis = analyses.get(member_id.0 as usize);
        let has_representation = member_analysis.is_some_and(|a| a.has_representation);
        // Prefer refined SuspensionPlan when available; fall back to TermAnalysis conservative flag.
        let can_suspend = suspensions.get(member_id.0 as usize).map_or_else(
            || member_analysis.is_some_and(|a| a.can_suspend),
            |s| s.suspension_req.is_needed(),
        );
        // Direct empty non-hidden sequences reserve a separator slot under policy `Never`.
        let is_empty_non_hidden_seq = member_term.is_some_and(|mt| {
            matches!(
                mt.kind,
                TermKind::Sequence(ref s) if s.members.is_empty() && !mt.properties.is_hidden
            )
        });
        empty_visited.clear();
        let is_empty_statement_sequence =
            term_is_empty_statement_sequence_static(terms, member_id, 0, &mut empty_visited)?;
        // Distinguish inputValueCalc/non-represented terms from bare statement-only sequences.
        let is_non_repr_ivc = member_term.is_some_and(|mt| {
            mt.properties.input_value_calc_prop.is_some()
                || (!has_representation && !is_empty_statement_sequence)
        });
        // A member reserves a separator slot when it has physical representation or is a
        // direct non-hidden empty sequence under `separatorSuppressionPolicy="never"`.
        let group_has_sep_slot = has_representation
            || (is_empty_non_hidden_seq && sep_policy == SeparatorSuppressionPolicy::Never);
        // Slice of strictly subsequent siblings in declaration order.
        let rem = seq.members.get(idx.saturating_add(1)..).unwrap_or(&[]);
        let has_following_rep_in_seq = has_following_rep.get(idx).copied().unwrap_or(false);

        // Infix trailing-separator dropping applies to single-occurrence (`maxOccurs == 1`)
        // elements whose multiplicity is static/implicit (not Expression, and when optional
        // not Parsed or StopValue).
        let drop_trailing_infix_sep = member_term.is_some_and(|mt| match &mt.kind {
            TermKind::Element(el) => {
                let ock = mt.properties.occurs_count_kind;
                el.max_occurs == Some(1)
                    && ock != OccursCountKind::Expression
                    && (el.min_occurs == 1
                        || !matches!(ock, OccursCountKind::Parsed | OccursCountKind::StopValue))
            }
            _ => false,
        });

        // When a later sibling can produce an element with the exact same QName, cap this
        // member at max_occurs during unparsing so it does not consume sibling infoset items.
        let sibling_name_cap = member_term.and_then(|mt| {
            if let TermKind::Element(ref el) = mt.kind {
                if let Some(max) = el.max_occurs {
                    let mut visited = Vec::new();
                    // Probe all remaining siblings across sequences, choices, and GroupRefs.
                    if rem.iter().any(|&next_id| {
                        visited.clear();
                        term_can_match_element_name_static(terms, next_id, &mt.name, &mut visited)
                    }) {
                        return Some(max);
                    }
                }
            }
            None
        });

        members.push(SequenceMemberPlan {
            member_id,
            has_representation,
            is_empty_non_hidden_seq,
            is_empty_statement_sequence,
            can_suspend,
            is_non_repr_ivc,
            has_following_rep_in_seq,
            group_has_sep_slot,
            drop_trailing_infix_sep,
            sibling_name_cap,
        });
    }

    // Attempt Phase B fixed-binary specialization within the remaining schema-wide budget.
    let (fixed_binary, fixed_binary_ineligibility) =
        match fixed_binary_sequence_try_lower_with_budget(
            terms,
            seq_term,
            seq,
            term_calendars,
            calendars,
            *remaining_total_budget,
        )? {
            Ok(fb) => {
                // Deduct accepted step count so total JIT/plan expansion stays bounded.
                *remaining_total_budget = remaining_total_budget.saturating_sub(fb.steps.len());
                (Some(fb), None)
            }
            Err(reason) => (None, Some(reason)),
        };

    Ok(SequencePlan {
        kind: props.sequence_kind,
        separator,
        separator_position: props.separator_position,
        separator_policy: sep_policy,
        initiated_content: props.initiated_content,
        is_empty_statement_sequence: seq.members.is_empty(),
        members,
        fixed_binary,
        fixed_binary_ineligibility,
    })
}

/// Computes the greatest common divisor of `a` and `b` using Euclidean remainder iteration.
///
/// # Arguments
///
/// * `a` - First unsigned integer.
/// * `b` - Second unsigned integer.
///
/// # Returns
///
/// `gcd(a, b)`, or `a` when `b == 0`.
#[inline]
fn gcd_usize(mut a: usize, mut b: usize) -> usize {
    while let Some(r) = a.checked_rem(b) {
        a = b;
        b = r;
    }
    a
}

/// Computes the least common multiple of `a` and `b`, treating `0` as an identity element (`1`).
///
/// Used to combine bit-alignment requirements (`1..=64`) across nested wrappers and scalar steps.
///
/// # Arguments
///
/// * `a` - First alignment requirement in bits.
/// * `b` - Second alignment requirement in bits.
///
/// # Returns
///
/// `Some(lcm(a, b))`, `Some(1)` if either argument is `0`, or `None` on `usize` overflow.
#[inline]
fn lcm_usize(a: usize, b: usize) -> Option<usize> {
    if a == 0 || b == 0 {
        return Some(1);
    }
    let g = gcd_usize(a, b);
    // Divide before multiplying to minimize intermediate overflow risk.
    a.checked_div(g)?.checked_mul(b)
}

/// Returns `true` when an optional delimiter property specifies a non-empty constant or a runtime
/// expression (i.e., is *not* empty or absent).
///
/// # Arguments
///
/// * `prop` - Optional `DfdlProp<String>` for `initiator`, `separator`, or `terminator`.
///
/// # Returns
///
/// `true` if a non-empty constant delimiter or expression is present; `false` if `None` or `Constant("")`.
#[inline]
fn has_empty_or_absent_delim(prop: Option<&dfdl_sir::types::DfdlProp<String>>) -> bool {
    match prop {
        None => false,
        Some(dfdl_sir::types::DfdlProp::Constant(s)) => !s.is_empty(),
        Some(dfdl_sir::types::DfdlProp::Expression(_)) => true,
    }
}

/// Returns `true` when `props` introduces no hidden context, layer transform, skip bytes,
/// active delimiters, DFDL statements, or value-calculation expressions.
///
/// # Arguments
///
/// * `props` - Resolved DFDL properties for a sequence, group reference, or leaf element.
///
/// # Returns
///
/// `true` if the term has pure unframed physical representation eligible for `FixedBinarySequencePlan`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL statements)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Skips and framing)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc` and `outputValueCalc`)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (Layer transforms)
#[inline]
fn term_has_no_framing_or_stmts(props: &ResolvedProperties) -> bool {
    !props.is_hidden
        && props.layer().is_none()
        && props.leading_skip == 0
        && props.trailing_skip == 0
        && !has_empty_or_absent_delim(props.initiator_prop.as_ref())
        && !has_empty_or_absent_delim(props.separator_prop.as_ref())
        && !has_empty_or_absent_delim(props.terminator_prop.as_ref())
        && props.discriminator.is_none()
        && props.discriminator_ast.is_none()
        && props.asserts.is_empty()
        && props.set_variables_compiled.is_empty()
        && props.new_variable_instances_compiled.is_empty()
        && props.input_value_calc_prop.is_none()
        && props.output_value_calc_prop.is_none()
}

/// Returns `true` when `props` carries any XSD restriction facet or `dfdl:fixed` constraint.
///
/// Used to set `FixedBinaryFieldStep::has_facets` and `FixedBinarySequencePlan::any_step_has_facets`
/// so fast-path executors can skip facet validation when none are present.
///
/// # Arguments
///
/// * `props` - Resolved DFDL properties for a simple element.
///
/// # Returns
///
/// `true` if any XSD facet, pattern, enumeration, `repValues`, `unionMembers`, or `fixed` value is configured.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Constraining facets)
#[inline]
fn props_has_validation_facets(props: &ResolvedProperties) -> bool {
    let f = &props.facets;
    f.min_inclusive.is_some()
        || f.max_inclusive.is_some()
        || f.min_exclusive.is_some()
        || f.max_exclusive.is_some()
        || f.pattern.is_some()
        || !f.extra_patterns.is_empty()
        || !f.enumeration.is_empty()
        || f.min_length.is_some()
        || f.max_length.is_some()
        || f.length.is_some()
        || f.total_digits.is_some()
        || f.fraction_digits.is_some()
        || !f.rep_values.is_empty()
        || !f.union_members.is_empty()
        || props.fixed_value().is_some()
}

/// Attempts to lower a `FixedBinarySequencePlan` for `seq_term`, returning `Ok(None)` when
/// any group wrapper or member requires general DFDL execution.
///
/// # Arguments
///
/// * `terms` - Full compiled term arena for resolving nested group references and members.
/// * `seq_term` - Enclosing sequence `CompiledTerm`.
/// * `seq` - Enclosing `CompiledSequence`.
///
/// # Returns
///
/// `Ok(Some(plan))` when the sequence qualifies, or `Ok(None)` when declined for any
/// `FixedBinaryIneligibilityReason`.
///
/// # Errors
///
/// Returns `Err` only if an unrecoverable schema/compiler error occurs (currently infallible).
pub fn fixed_binary_sequence_try_lower(
    terms: &[CompiledTerm],
    seq_term: &CompiledTerm,
    seq: &CompiledSequence,
) -> DFDLResult<Option<FixedBinarySequencePlan>> {
    Ok(fixed_binary_sequence_try_lower_with_budget(
        terms,
        seq_term,
        seq,
        &[],
        &[],
        MAX_FIXED_BINARY_TOTAL_STEPS,
    )?
    .ok())
}

/// Lowers a `FixedBinarySequencePlan` constrained by `remaining_total_budget`, returning either
/// the qualified plan or the exact `FixedBinaryIneligibilityReason`.
///
/// # Arguments
///
/// * `terms` - Full compiled term arena for resolving nested group references and members.
/// * `seq_term` - Enclosing sequence `CompiledTerm`.
/// * `seq` - Enclosing `CompiledSequence`.
/// * `term_calendars` - Per-node optional `CalendarPlanId` table indexed by `NodeId`.
/// * `calendars` - Deduplicated `CalendarPlan` pool used to precompute `all_bcd_strict_compiled`.
/// * `remaining_total_budget` - Remaining schema-wide step budget (`W05`).
///
/// # Returns
///
/// `Ok(Ok(plan))` if every wrapper and flattened leaf element satisfies the fixed-binary
/// contract, or `Ok(Err(reason))` detailing the first disqualifying condition.
///
/// # Errors
///
/// Currently always returns `Ok(...)`, reporting structural rejections via
/// `FixedBinaryIneligibilityReason`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Automatic alignment constraints)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Ordered sequence traversal)
pub fn fixed_binary_sequence_try_lower_with_budget(
    terms: &[CompiledTerm],
    seq_term: &CompiledTerm,
    seq: &CompiledSequence,
    term_calendars: &[Option<CalendarPlanId>],
    calendars: &[CalendarPlan],
    remaining_total_budget: usize,
) -> DFDLResult<Result<FixedBinarySequencePlan, FixedBinaryIneligibilityReason>> {
    // Empty sequences carry no bitstream steps.
    if seq.members.is_empty() {
        return Ok(Err(FixedBinaryIneligibilityReason::EmptySequence));
    }
    // Unordered sequences cannot be executed as a fixed positional bit layout.
    if seq_term.properties.sequence_kind != SequenceKind::Ordered {
        return Ok(Err(FixedBinaryIneligibilityReason::UnorderedSequence));
    }
    // Hidden group references require hidden infoset isolation outside the fused plan.
    if seq_term.properties.hidden_group_ref().is_some() {
        return Ok(Err(
            FixedBinaryIneligibilityReason::UnsupportedElementContract,
        ));
    }
    // Reject framing, skips, layers, delimiters, statements, or valueCalc on the wrapper.
    if !term_has_no_framing_or_stmts(&seq_term.properties) {
        return Ok(Err(FixedBinaryIneligibilityReason::HasFramingOrStatements));
    }
    // Explicit/implicit non-automatic wrapper alignment cannot be fused without padding steps.
    if seq_term.properties.alignment_kind != AlignmentKind::Automatic {
        return Ok(Err(
            FixedBinaryIneligibilityReason::WrapperAlignmentRequired,
        ));
    }
    // Cap expanded steps by both the per-plan limit and remaining global schema budget.
    let step_cap = MAX_FIXED_BINARY_STEPS_PER_PLAN.min(remaining_total_budget);
    if step_cap == 0 {
        return Ok(Err(FixedBinaryIneligibilityReason::StepBudgetExceeded));
    }
    let bit_order = seq_term.properties.bit_order;
    let mut steps = Vec::new();
    let mut cum_bits: usize = 0;
    let mut req_align: usize = seq_term.properties.alignment_in_bits().max(1);
    // Alignment requirements wider than 64 bits are excluded from the fused executor.
    if req_align > 64 {
        return Ok(Err(
            FixedBinaryIneligibilityReason::WrapperAlignmentRequired,
        ));
    }
    let mut any_step_has_facets = false;
    let mut acc = FixedBinaryAccum {
        steps: &mut steps,
        cum_bits: &mut cum_bits,
        req_align: &mut req_align,
        any_step_has_facets: &mut any_step_has_facets,
    };
    let mut visited = Vec::new();
    let env = FixedBinaryCollectEnv {
        terms,
        term_calendars,
        expected_bit_order: bit_order,
        step_cap,
    };

    // Flatten each direct sequence member recursively in schema order.
    for &member_id in &seq.members {
        visited.clear();
        if let Err(reason) = collect_member(&env, member_id, 0, &mut visited, &mut acc) {
            return Ok(Err(reason));
        }
    }

    // Guard against sequences that flattened to zero physical bits or steps.
    if steps.is_empty() || cum_bits == 0 {
        return Ok(Err(FixedBinaryIneligibilityReason::EmptySequence));
    }

    // Fast-path byte-slice execution applies only when bitOrder is MSB-first, total length
    // is whole bytes, and every step uses standard byte-sized scalar widths.
    let all_byte_aligned = bit_order == BitOrder::MostSignificantBitFirst
        && cum_bits.is_multiple_of(8)
        && steps.iter().all(|s| {
            s.bits_per_occ.is_multiple_of(8)
                && match s.codec {
                    // Restrict Int/Bool fast byte-slice path to native 1/2/4/8-byte widths
                    // (excluding e.g. 24-bit integers even though 24 is a multiple of 8).
                    FixedBinaryScalarCodec::Int { bits, .. }
                    | FixedBinaryScalarCodec::Bool { bits, .. } => {
                        matches!(bits, 8 | 16 | 32 | 64)
                    }
                    // Floats, ASCII strings, and BCD calendars are inherently native byte widths.
                    FixedBinaryScalarCodec::Float32 { .. }
                    | FixedBinaryScalarCodec::Float64 { .. }
                    | FixedBinaryScalarCodec::FixedAsciiString { .. }
                    | FixedBinaryScalarCodec::BinaryBcdCalendar { .. } => true,
                }
        });

    // Precompute aggregate execution flags once at lowering time to avoid per-parse pre-loops.
    let total_occurrences: usize = steps
        .iter()
        .fold(0usize, |acc, s| acc.saturating_add(s.repeat_count as usize));
    let has_array_steps = steps.iter().any(|s| s.repeat_count > 1);
    let all_bcd_strict_compiled = steps.iter().all(|s| match s.codec {
        FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. } => {
            calendars.get(calendar_id.0 as usize).is_some_and(|c| {
                c.bcd_layout.is_some() && c.check_policy == CalendarCheckPolicy::Strict
            })
        }
        _ => true,
    });

    // Build compact pre-specialized `aligned_ops` table 1:1 with `steps` when fully eligible.
    let aligned_ops: Box<[AlignedFixedOp]> =
        if all_byte_aligned && all_bcd_strict_compiled && (cum_bits / 8) <= usize::from(u16::MAX) {
            build_aligned_fixed_ops(&steps, calendars)
        } else {
            Box::new([])
        };

    // Assemble the immutable fused fixed-binary execution plan.
    Ok(Ok(FixedBinarySequencePlan {
        bit_order,
        required_alignment_bits: req_align,
        total_bits: cum_bits,
        total_occurrences,
        any_step_has_facets,
        all_byte_aligned,
        has_array_steps,
        all_bcd_strict_compiled,
        steps,
        aligned_ops,
    }))
}

/// Builds a compact `AlignedFixedOp` table aligned 1:1 with `steps` for zero-branch fast paths.
///
/// Returns an empty boxed slice if any offset, byte length, or repeat count overflows `u16`, or
/// if any integer step uses a non-natural width for its `DfdlSimpleType`.
fn build_aligned_fixed_ops(
    steps: &[FixedBinaryFieldStep],
    calendars: &[CalendarPlan],
) -> Box<[AlignedFixedOp]> {
    let mut ops = Vec::with_capacity(steps.len());
    let mut byte_offset: usize = 0;
    for step in steps {
        let byte_len = step.bits_per_occ / 8;
        let (Ok(off_u16), Ok(len_u16), Ok(rep_u16)) = (
            u16::try_from(byte_offset),
            u16::try_from(byte_len),
            u16::try_from(step.repeat_count),
        ) else {
            return Box::new([]);
        };
        let op = match step.codec {
            FixedBinaryScalarCodec::Int {
                simple_type,
                bits,
                byte_order,
                ..
            } => {
                let be = byte_order == ByteOrder::BigEndian;
                match (simple_type, bits, be) {
                    (DfdlSimpleType::UnsignedByte, 8, _) => AlignedScalarOp::U8,
                    (DfdlSimpleType::Byte, 8, _) => AlignedScalarOp::I8,
                    (DfdlSimpleType::UnsignedShort, 16, true) => AlignedScalarOp::U16Be,
                    (DfdlSimpleType::UnsignedShort, 16, false) => AlignedScalarOp::U16Le,
                    (DfdlSimpleType::Short, 16, true) => AlignedScalarOp::I16Be,
                    (DfdlSimpleType::Short, 16, false) => AlignedScalarOp::I16Le,
                    (DfdlSimpleType::UnsignedInt, 32, true) => AlignedScalarOp::U32Be,
                    (DfdlSimpleType::UnsignedInt, 32, false) => AlignedScalarOp::U32Le,
                    (DfdlSimpleType::Int, 32, true) => AlignedScalarOp::I32Be,
                    (DfdlSimpleType::Int, 32, false) => AlignedScalarOp::I32Le,
                    (DfdlSimpleType::UnsignedLong, 64, true) => AlignedScalarOp::U64Be,
                    (DfdlSimpleType::UnsignedLong, 64, false) => AlignedScalarOp::U64Le,
                    (DfdlSimpleType::Long, 64, true) => AlignedScalarOp::I64Be,
                    (DfdlSimpleType::Long, 64, false) => AlignedScalarOp::I64Le,
                    _ => return Box::new([]),
                }
            }
            FixedBinaryScalarCodec::Float32 { byte_order } => {
                if byte_order == ByteOrder::BigEndian {
                    AlignedScalarOp::F32Be
                } else {
                    AlignedScalarOp::F32Le
                }
            }
            FixedBinaryScalarCodec::Float64 { byte_order } => {
                if byte_order == ByteOrder::BigEndian {
                    AlignedScalarOp::F64Be
                } else {
                    AlignedScalarOp::F64Le
                }
            }
            FixedBinaryScalarCodec::Bool {
                bits,
                true_rep,
                false_rep,
                ..
            } => match (bits, true_rep, false_rep) {
                (8, Some(tr), Some(fr)) if tr <= u64::from(u8::MAX) && fr <= u64::from(u8::MAX) => {
                    AlignedScalarOp::BoolU8 {
                        true_rep: tr as u8,
                        false_rep: fr as u8,
                    }
                }
                _ => AlignedScalarOp::BoolGeneral,
            },
            FixedBinaryScalarCodec::FixedAsciiString {
                replace_invalid,
                trim_pad_byte,
                pad_byte,
                justification,
                ..
            } => match (trim_pad_byte, pad_byte, justification) {
                (None, None, _) => AlignedScalarOp::AsciiPlain { replace_invalid },
                (Some(tp), Some(p), TextJustification::Left | TextJustification::None) => {
                    AlignedScalarOp::AsciiTrimRight {
                        trim_pad: tp,
                        pad: p,
                        replace_invalid,
                    }
                }
                (None, Some(p), TextJustification::Left | TextJustification::None) => {
                    AlignedScalarOp::AsciiPadRight {
                        pad: p,
                        replace_invalid,
                    }
                }
                (Some(tp), None, TextJustification::Left | TextJustification::None) => {
                    AlignedScalarOp::AsciiTrimOnly {
                        trim_pad: tp,
                        replace_invalid,
                    }
                }
                _ => AlignedScalarOp::AsciiGeneral,
            },
            FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. } => {
                let is_hms = calendars
                    .get(calendar_id.0 as usize)
                    .and_then(|c| c.bcd_layout.as_ref())
                    .and_then(|layout| {
                        if layout.simple_type != DfdlSimpleType::Time
                            || layout.byte_len != 3
                            || layout.slot_count != 3
                        {
                            return None;
                        }
                        let [s0, s1, s2, ..] = layout.slots;
                        let h12 = match s0.kind {
                            BcdFieldKind::Hour24 if s0.nibble_offset == 0 && s0.nibble_len == 2 => {
                                false
                            }
                            BcdFieldKind::Hour12 if s0.nibble_offset == 0 && s0.nibble_len == 2 => {
                                true
                            }
                            _ => return None,
                        };
                        if s1.kind == BcdFieldKind::Minute
                            && s1.nibble_offset == 2
                            && s1.nibble_len == 2
                            && s2.kind == BcdFieldKind::Second
                            && s2.nibble_offset == 4
                            && s2.nibble_len == 2
                        {
                            Some(h12)
                        } else {
                            None
                        }
                    });
                match is_hms {
                    Some(hour12) => AlignedScalarOp::BcdTimeHms { hour12 },
                    None => AlignedScalarOp::BcdGeneral { calendar_id },
                }
            }
        };
        ops.push(AlignedFixedOp {
            byte_offset: off_u16,
            byte_len: len_u16,
            repeat_count: rep_u16,
            op,
        });
        byte_offset = byte_offset.saturating_add(byte_len.saturating_mul(usize::from(rep_u16)));
    }
    ops.into_boxed_slice()
}

/// Recursively flattens a sequence member (`GroupRef`, nested `Sequence`, or simple `Element`)
/// into `steps`, verifying framing, bit-order, alignment, cycle, and step-budget invariants.
///
/// # Arguments
///
/// * `terms` - Full compiled term arena.
/// * `term_calendars` - Per-node optional `CalendarPlanId` table.
/// * `member_id` - Current `NodeId` being inspected.
/// * `expected_bit_order` - Required `BitOrder` inherited from the outer sequence.
/// * `step_cap` - Maximum number of leaf steps allowed in this plan.
/// * `depth` - Current `GroupRef`/nested-sequence recursion depth (0-based).
/// * `visited` - Active recursion stack for cycle detection (popped on return).
/// * `steps` - Accumulator of flattened `FixedBinaryFieldStep` entries.
/// * `cum_bits` - Running cumulative bit offset from sequence start (`0`-based).
/// * `req_align` - Running LCM of entry alignment requirements in bits (`1..=64`).
/// * `any_step_has_facets` - Running disjunction indicating whether any collected step has facets.
///
/// # Returns
///
/// `Ok(())` when the subtree flattened cleanly into `steps`.
///
/// # Errors
///
/// Returns `FixedBinaryIneligibilityReason` if depth/cycles, unsupported wrappers, framing,
/// bit-order mismatch, alignment gap, or element-contract violations are encountered.
/// Immutable schema context for fixed-binary sequence collection.
struct FixedBinaryCollectEnv<'a> {
    terms: &'a [CompiledTerm],
    term_calendars: &'a [Option<CalendarPlanId>],
    expected_bit_order: BitOrder,
    step_cap: usize,
}

/// Mutable accumulator updated while flattening fixed-binary sequence members.
struct FixedBinaryAccum<'a> {
    steps: &'a mut Vec<FixedBinaryFieldStep>,
    cum_bits: &'a mut usize,
    req_align: &'a mut usize,
    any_step_has_facets: &'a mut bool,
}

fn collect_member(
    env: &FixedBinaryCollectEnv<'_>,
    member_id: NodeId,
    depth: usize,
    visited: &mut Vec<NodeId>,
    acc: &mut FixedBinaryAccum<'_>,
) -> Result<(), FixedBinaryIneligibilityReason> {
    let FixedBinaryCollectEnv {
        terms,
        term_calendars,
        expected_bit_order,
        step_cap: _,
    } = *env;
    // Guard against unbounded recursion depth or cyclic group references.
    if depth >= MAX_COMPILE_GRAPH_DEPTH || visited.contains(&member_id) {
        return Err(FixedBinaryIneligibilityReason::GraphDepthOrCycle);
    }
    let Some(term) = find_term(terms, member_id) else {
        return Err(FixedBinaryIneligibilityReason::UnsupportedMemberKind);
    };
    // Hidden groups, framing/statements, or divergent bitOrder disqualify fixed-binary fusion.
    if term.properties.hidden_group_ref().is_some() {
        return Err(FixedBinaryIneligibilityReason::UnsupportedElementContract);
    }
    if !term_has_no_framing_or_stmts(&term.properties) {
        return Err(FixedBinaryIneligibilityReason::HasFramingOrStatements);
    }
    if term.properties.bit_order != expected_bit_order {
        return Err(FixedBinaryIneligibilityReason::BitOrderOrAlignmentMismatch);
    }

    // Push current node onto the active path; popped unconditionally before returning.
    visited.push(member_id);
    let res = match &term.kind {
        TermKind::GroupRef(target_id) => {
            // GroupRef wrapper must preserve automatic alignment without introducing fill bits
            // at `cum_bits`, and its LCM alignment must remain within 64 bits.
            if term.properties.alignment_kind != AlignmentKind::Automatic {
                Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired)
            } else {
                let wrapper_align = term.properties.alignment_in_bits().max(1);
                if wrapper_align > 64 || !acc.cum_bits.is_multiple_of(wrapper_align) {
                    Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired)
                } else if let Some(next_align) =
                    lcm_usize(*acc.req_align, wrapper_align).filter(|&a| a <= 64)
                {
                    *acc.req_align = next_align;
                    collect_member(env, *target_id, depth.saturating_add(1), visited, acc)
                } else {
                    Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired)
                }
            }
        }
        TermKind::Sequence(sub_seq) => {
            // Nested sequence must be non-empty, ordered, automatically aligned at `cum_bits`,
            // and have all of its members qualify recursively.
            if sub_seq.members.is_empty() {
                Err(FixedBinaryIneligibilityReason::EmptySequence)
            } else if term.properties.sequence_kind != SequenceKind::Ordered {
                Err(FixedBinaryIneligibilityReason::UnorderedSequence)
            } else if term.properties.alignment_kind != AlignmentKind::Automatic {
                Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired)
            } else {
                // Verify current cumulative offset is aligned and fold wrapper LCM into `req_align`.
                let wrapper_align = term.properties.alignment_in_bits().max(1);
                if wrapper_align > 64 || !acc.cum_bits.is_multiple_of(wrapper_align) {
                    Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired)
                } else if let Some(next_align) =
                    lcm_usize(*acc.req_align, wrapper_align).filter(|&a| a <= 64)
                {
                    *acc.req_align = next_align;
                    let mut first_err = Ok(());
                    // Flatten nested sequence members left-to-right, stopping at first rejection.
                    for &sub_id in &sub_seq.members {
                        if let Err(e) =
                            collect_member(env, sub_id, depth.saturating_add(1), visited, acc)
                        {
                            first_err = Err(e);
                            break;
                        }
                    }
                    first_err
                } else {
                    Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired)
                }
            }
        }
        // Choices require runtime branch discrimination and cannot be fused.
        TermKind::Choice(_) => Err(FixedBinaryIneligibilityReason::UnsupportedMemberKind),
        // Leaf element: validate contract, classify scalar codec, and advance cumulative bits.
        TermKind::Element(elem) => collect_element_step(
            term,
            term_calendars.get(term.id.0 as usize).copied().flatten(),
            elem,
            env.expected_bit_order,
            env.step_cap,
            acc,
        ),
    };
    // Pop current node on exit so diamond-shaped GroupRef DAGs can share targets safely.
    let _ = visited.pop();
    res
}

/// Validates a leaf `CompiledElement` against the fixed-binary contract, resolves its
/// `FixedBinaryScalarCodec`, checks alignment and overflow bounds, and appends a
/// `FixedBinaryFieldStep`.
///
/// # Arguments
///
/// * `term` - Leaf element `CompiledTerm`.
/// * `calendar_id_opt` - Optional pre-interned `CalendarPlanId` for BCD calendar elements.
/// * `elem` - Compiled element metadata (`type_ir`, `min_occurs`, `max_occurs`, etc.).
/// * `expected_bit_order` - Required `BitOrder` inherited from the enclosing sequence.
/// * `step_cap` - Maximum step count permitted for this plan.
/// * `steps` - Accumulator vector receiving the lowered `FixedBinaryFieldStep`.
/// * `cum_bits` - Running cumulative bit offset updated by `bits_per_occ * repeat_count`.
/// * `req_align` - Running LCM alignment requirement updated with `eff_align`.
/// * `any_step_has_facets` - Updated via logical OR if this element carries facets or `@fixed`.
///
/// # Returns
///
/// `Ok(())` when the element qualifies and its step has been appended.
///
/// # Errors
///
/// Returns the matching `FixedBinaryIneligibilityReason` if step budget, simple-type check,
/// contract predicates, codec support, alignment divisibility, or arithmetic bounds fail.
fn collect_element_step(
    term: &CompiledTerm,
    calendar_id_opt: Option<CalendarPlanId>,
    elem: &CompiledElement,
    expected_bit_order: BitOrder,
    step_cap: usize,
    acc: &mut FixedBinaryAccum<'_>,
) -> Result<(), FixedBinaryIneligibilityReason> {
    let FixedBinaryAccum {
        steps,
        cum_bits,
        req_align,
        any_step_has_facets,
    } = acc;
    // Enforce per-plan / schema-wide step ceiling before inspecting the element.
    if steps.len() >= step_cap {
        return Err(FixedBinaryIneligibilityReason::StepBudgetExceeded);
    }
    // Only simple-type elements qualify; complex elements require nested infoset framing.
    let CompiledType::Simple(simple_type) = elem.type_ir else {
        return Err(FixedBinaryIneligibilityReason::UnsupportedMemberKind);
    };
    let props = &term.properties;
    // Enforce strict fixed-binary element contract: non-nillable, constant non-zero fixed
    // multiplicity, no default/fixed, no escape scheme, no prefix length, no repType/union,
    // no hidden group, bidirectional ParseUnparsePolicy::Both, no stringAsXml, auto alignment.
    if elem.is_nillable
        || elem.default_value.is_some()
        || props.fixed_value().is_some()
        || elem.min_occurs == 0
        || elem.max_occurs != Some(elem.min_occurs)
        || !matches!(
            props.occurs_count_kind,
            OccursCountKind::Implicit | OccursCountKind::Fixed
        )
        || props.escape_scheme.is_some()
        || props.prefix_length_type.is_some()
        || props.rep_type().is_some()
        || props.rep_simple_type().is_some()
        || !props.facets.rep_values.is_empty()
        || !props.facets.union_members.is_empty()
        || props.hidden_group_ref().is_some()
        || props.parse_unparse_policy != ParseUnparsePolicy::Both
        || props.string_as_xml
        || props.alignment_kind != AlignmentKind::Automatic
    {
        return Err(FixedBinaryIneligibilityReason::UnsupportedElementContract);
    }
    // Reject dynamic or mismatched bitOrder relative to the enclosing sequence.
    if props.bit_order != expected_bit_order {
        return Err(FixedBinaryIneligibilityReason::BitOrderOrAlignmentMismatch);
    }
    // Repeat counts exceeding u32::MAX cannot fit in `FixedBinaryFieldStep::repeat_count`.
    let Ok(repeat_count) = u32::try_from(elem.min_occurs) else {
        return Err(FixedBinaryIneligibilityReason::TotalBitsOverflow);
    };

    // Classify the scalar codec and extract its exact bit width and codec alignment floor.
    let Some((codec, bits_per_occ, codec_min_align)) =
        classify_scalar_codec(simple_type, calendar_id_opt, props)
    else {
        return Err(FixedBinaryIneligibilityReason::UnsupportedScalarCodec);
    };
    // Zero-bit occurrences are disallowed because fused steps advance monotonically.
    if bits_per_occ == 0 {
        return Err(FixedBinaryIneligibilityReason::UnsupportedScalarCodec);
    }

    // Verify that current cumulative bit offset satisfies the element's effective alignment.
    let elem_align = props.alignment_in_bits().max(1);
    let eff_align = elem_align.max(codec_min_align);
    if eff_align > 64 || !cum_bits.is_multiple_of(eff_align) {
        return Err(FixedBinaryIneligibilityReason::BitOrderOrAlignmentMismatch);
    }
    // Each subsequent repetition must preserve alignment without inter-element fill gaps.
    if repeat_count > 1 && !bits_per_occ.is_multiple_of(eff_align) {
        return Err(FixedBinaryIneligibilityReason::BitOrderOrAlignmentMismatch);
    }
    // Fold this step's alignment into the sequence entry LCM alignment (<= 64 bits).
    let Some(next_align) = lcm_usize(**req_align, eff_align) else {
        return Err(FixedBinaryIneligibilityReason::BitOrderOrAlignmentMismatch);
    };
    if next_align > 64 {
        return Err(FixedBinaryIneligibilityReason::BitOrderOrAlignmentMismatch);
    }
    // Checked multiplication and addition prevent bit-offset wraparound on huge arrays.
    let Some(occ_usize) = usize::try_from(repeat_count).ok() else {
        return Err(FixedBinaryIneligibilityReason::TotalBitsOverflow);
    };
    let Some(step_bits) = bits_per_occ.checked_mul(occ_usize) else {
        return Err(FixedBinaryIneligibilityReason::TotalBitsOverflow);
    };
    let Some(new_cum) = cum_bits.checked_add(step_bits) else {
        return Err(FixedBinaryIneligibilityReason::TotalBitsOverflow);
    };

    // Track whether runtime facet/fixed validation is required for this step or plan.
    let has_facets = props_has_validation_facets(props);
    **any_step_has_facets |= has_facets;
    **cum_bits = new_cum;
    **req_align = next_align;
    steps.push(FixedBinaryFieldStep {
        term_id: term.id,
        name: term.name.clone(),
        codec,
        bits_per_occ,
        repeat_count,
        has_facets,
    });
    Ok(())
}

/// Classifies a simple element's representation properties into a `FixedBinaryScalarCodec`
/// along with its exact occurrence bit width and minimum required alignment in bits.
///
/// # Arguments
///
/// * `simple_type` - XSD simple type of the leaf element.
/// * `calendar_id_opt` - Pre-interned `CalendarPlanId` when the element uses BCD calendar layout.
/// * `props` - Resolved DFDL properties for the leaf element.
///
/// # Returns
///
/// `Some((codec, bits_per_occ, min_align_bits))` when eligible, or `None` when any property
/// requires general DFDL codec execution.
///
/// # Normative References
///
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (`encoding` and `encodingErrorPolicy`)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`lengthKind`, `length`, `lengthUnits`)
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Text padding, trimming, and justification)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary integers and IEEE-754 floats)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary boolean representations)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Binary BCD calendars)
fn classify_scalar_codec(
    simple_type: DfdlSimpleType,
    calendar_id_opt: Option<CalendarPlanId>,
    props: &ResolvedProperties,
) -> Option<(FixedBinaryScalarCodec, usize, usize)> {
    // String always implies Text representation and HexBinary always implies Binary.
    let eff_rep = if simple_type == DfdlSimpleType::String {
        Representation::Text
    } else if simple_type == DfdlSimpleType::HexBinary {
        Representation::Binary
    } else {
        props.representation
    };

    // Fixed-width plain or padChar-trimmed/padded ASCII string (`encoding="ascii"`, no truncation/escape).
    if simple_type == DfdlSimpleType::String {
        // Require static 8-bit ASCII encoding, explicit error policy, and simple PadChar/None trim+pad.
        if eff_rep != Representation::Text
            || props.encoding != EncodingKind::Ascii
            || props.encoding_prop.is_expression()
            || props.encoding_char_bits.is_some()
            || !props.encoding_error_policy_defined
            || !matches!(
                props.text_trim_kind,
                TextTrimKind::None | TextTrimKind::PadChar
            )
            || !matches!(
                props.text_pad_kind,
                TextPadKind::None | TextPadKind::PadChar
            )
            || props.truncate_specified_length_string
            || props.escape_scheme.is_some()
        {
            return None;
        }
        let justification = props.text_string_justification;
        // Padding with `padChar` requires an explicit left/right/center justification.
        if props.text_pad_kind == TextPadKind::PadChar && justification == TextJustification::None {
            return None;
        }
        let uses_pad_char = props.text_trim_kind == TextTrimKind::PadChar
            || props.text_pad_kind == TextPadKind::PadChar;
        // Resolve `textPadChar` to a single 7-bit ASCII byte (either raw byte entity or 1-char text).
        let resolved_pad_byte = if uses_pad_char {
            if let Some(rb) =
                dfdl_core::expr::properties::parse_raw_byte_entity(&props.text_pad_char)
            {
                // Raw byte entities above 0x7F are outside 7-bit ASCII.
                if rb > 0x7F {
                    return None;
                }
                Some(rb)
            } else {
                // Decode DFDL character entities (e.g., `%SP;`, `%NUL;`) and require 1 ASCII byte.
                let decoded = dfdl_core::expr::properties::decode_dfdl_character_entities(
                    &props.text_pad_char,
                );
                if decoded.len() == 1 && decoded.is_ascii() {
                    decoded.as_bytes().first().copied()
                } else {
                    return None;
                }
            }
        } else {
            None
        };
        // Avoid conflicting trim justification vs. trailing fillByte when `padChar` trim is
        // combined with `textPadKind="none"`.
        if props.text_pad_kind == TextPadKind::None && props.text_trim_kind == TextTrimKind::PadChar
        {
            return None;
        }
        // Trimming only applies when justification is non-None; `TextPadKind::PadChar` pads with
        // `textPadChar`, while `TextPadKind::None` with a defined `fillByte` fills trailing unused
        // bytes with `fillByte` (DFDL §13.2.1, matching `padding.rs`).
        let trim_pad_byte = if props.text_trim_kind == TextTrimKind::PadChar
            && justification != TextJustification::None
        {
            resolved_pad_byte
        } else {
            None
        };
        let (pad_byte, pad_justification) = if props.text_pad_kind == TextPadKind::PadChar {
            (resolved_pad_byte, justification)
        } else if props.fill_byte_defined && props.text_trim_kind == TextTrimKind::None {
            (Some(props.fill_byte), TextJustification::Left)
        } else {
            (None, justification)
        };
        // Derive exact constant byte length from either Explicit length or Implicit facets.
        let byte_len = match props.length_kind {
            LengthKind::Explicit => {
                // Dynamic length expressions are ineligible for static fused plans.
                if props
                    .length_prop
                    .as_ref()
                    .is_some_and(|p| p.is_expression())
                {
                    return None;
                }
                let l = props.length?;
                match props.length_units {
                    // In ASCII, 1 character == 1 byte.
                    LengthUnits::Bytes | LengthUnits::Characters => l,
                    LengthUnits::Bits => {
                        // Bit-denominated ASCII strings must span a non-zero whole byte count.
                        if l == 0 || !l.is_multiple_of(8) {
                            return None;
                        }
                        l / 8
                    }
                }
            }
            LengthKind::Implicit => {
                // Implicit string length requires exact `xs:length` or equal `minLength == maxLength`.
                if let Some(exact) = props.facets.length {
                    exact
                } else if let (Some(min_l), Some(max_l)) =
                    (props.facets.min_length, props.facets.max_length)
                {
                    if min_l != max_l {
                        return None;
                    }
                    max_l
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        // Reject zero-length strings and lengths whose bit/u32 bounds overflow.
        if byte_len == 0 {
            return None;
        }
        let byte_len_u32 = u32::try_from(byte_len).ok()?;
        let bits = byte_len.checked_mul(8)?;
        // ASCII strings always require 8-bit (byte) alignment.
        return Some((
            FixedBinaryScalarCodec::FixedAsciiString {
                byte_len: byte_len_u32,
                replace_invalid: !props.encoding_error_policy_error,
                trim_pad_byte,
                pad_byte,
                justification: pad_justification,
            },
            bits,
            8,
        ));
    }

    // Remaining fused codecs require static Binary representation and static byteOrder.
    if eff_rep != Representation::Binary || props.byte_order_prop.is_expression() {
        return None;
    }
    let byte_order = props.byte_order;

    // Static explicit bit length (None for Implicit, which uses each type's natural width).
    let explicit_bits = match props.length_kind {
        LengthKind::Implicit => None,
        LengthKind::Explicit => {
            if props
                .length_prop
                .as_ref()
                .is_some_and(|p| p.is_expression())
            {
                return None;
            }
            let l = props.length?;
            let b = match props.length_units {
                LengthUnits::Bits => l,
                LengthUnits::Bytes => l.checked_mul(8)?,
                // Binary types cannot specify length in characters.
                LengthUnits::Characters => return None,
            };
            Some(b)
        }
        _ => return None,
    };

    // Binary integer types (`xs:byte`..`xs:unsignedLong`).
    if let Some((signed, implicit_bits)) = match simple_type {
        DfdlSimpleType::Byte => Some((true, 8usize)),
        DfdlSimpleType::Short => Some((true, 16usize)),
        DfdlSimpleType::Int => Some((true, 32usize)),
        DfdlSimpleType::Long => Some((true, 64usize)),
        DfdlSimpleType::UnsignedByte => Some((false, 8usize)),
        DfdlSimpleType::UnsignedShort => Some((false, 16usize)),
        DfdlSimpleType::UnsignedInt => Some((false, 32usize)),
        DfdlSimpleType::UnsignedLong => Some((false, 64usize)),
        _ => None,
    } {
        // Only pure two's-complement / unsigned binary integers qualify (not packed/BCD).
        if props.binary_number_rep != BinaryNumberRep::Binary {
            return None;
        }
        let bits = explicit_bits.unwrap_or(implicit_bits);
        // Signed two's complement needs at least 2 bits (sign + magnitude bit).
        if bits == 0 || bits > implicit_bits || (signed && bits < 2) {
            return None;
        }
        let bits_u8 = u8::try_from(bits).ok()?;
        return Some((
            FixedBinaryScalarCodec::Int {
                simple_type,
                signed,
                bits: bits_u8,
                byte_order,
            },
            bits,
            1,
        ));
    }

    // Binary IEEE float / double (`binaryFloatRep="ieee"` with exact 32 or 64 bits).
    if matches!(simple_type, DfdlSimpleType::Float | DfdlSimpleType::Double) {
        if props
            .binary_float_rep_prop()
            .is_some_and(|p| p.is_expression())
            || props.binary_float_rep() != BinaryFloatRep::Ieee
        {
            return None;
        }
        let expected = if simple_type == DfdlSimpleType::Float {
            32usize
        } else {
            64usize
        };
        let bits = explicit_bits.unwrap_or(expected);
        // Reject non-standard float widths.
        if bits != expected {
            return None;
        }
        let codec = if simple_type == DfdlSimpleType::Float {
            FixedBinaryScalarCodec::Float32 { byte_order }
        } else {
            FixedBinaryScalarCodec::Float64 { byte_order }
        };
        return Some((codec, bits, 1));
    }

    // Binary boolean (`1..=32` bits, defaulting to 32 when `lengthKind="implicit"`).
    if simple_type == DfdlSimpleType::Boolean {
        let bits = explicit_bits.unwrap_or(32);
        if bits == 0 || bits > 32 {
            return None;
        }
        // Validate that explicit true/false integer representations fit within `bits` unsigned range.
        let validate_rep = |rep: i64| -> Option<u64> {
            if rep < 0 || rep > i64::from(u32::MAX) || (bits < 32 && (rep as u64) >= (1u64 << bits))
            {
                return None;
            }
            u64::try_from(rep).ok()
        };
        let true_rep = match props.binary_boolean_true_rep() {
            BinaryBooleanRep::Value(t) => Some(validate_rep(t)?),
            _ => None,
        };
        let false_rep = match props.binary_boolean_false_rep() {
            BinaryBooleanRep::Value(f) => Some(validate_rep(f)?),
            _ => None,
        };
        // Ambiguous identical true/false wire values disqualify fused execution.
        if let (Some(t), Some(f)) = (true_rep, false_rep) {
            if t == f {
                return None;
            }
        }
        let bits_u8 = u8::try_from(bits).ok()?;
        return Some((
            FixedBinaryScalarCodec::Bool {
                bits: bits_u8,
                byte_order,
                true_rep,
                false_rep,
            },
            bits,
            1,
        ));
    }

    // Binary BCD calendar (`xs:time`/`xs:date`/`xs:dateTime` with explicit static pattern,
    // static timezone/language, byte-multiple explicit length, and interned `CalendarPlanId`).
    if matches!(
        simple_type,
        DfdlSimpleType::DateTime | DfdlSimpleType::Date | DfdlSimpleType::Time
    ) && props.binary_calendar_rep() == BinaryCalendarRep::Bcd
        && props.calendar_pattern_kind_explicit()
        && !props.calendar_pattern_str().is_none_or(str::is_empty)
        && !props
            .calendar_pattern_prop()
            .is_some_and(DfdlProp::is_expression)
        && !props
            .calendar_time_zone_prop()
            .is_some_and(DfdlProp::is_expression)
        && !props
            .calendar_language_prop()
            .is_some_and(DfdlProp::is_expression)
    {
        // BCD calendars require explicit non-zero byte-aligned length and a pre-interned layout.
        let bits = explicit_bits?;
        if bits == 0 || !bits.is_multiple_of(8) {
            return None;
        }
        let byte_len_u32 = u32::try_from(bits / 8).ok()?;
        let calendar_id = calendar_id_opt?;
        return Some((
            FixedBinaryScalarCodec::BinaryBcdCalendar {
                simple_type,
                byte_len: byte_len_u32,
                calendar_id,
            },
            bits,
            8,
        ));
    }

    // Unsupported simple type or property combination falls back to general execution.
    None
}

/// Resolves a term by `NodeId` using its indexed slot hint with a linear scan fallback.
///
/// # Arguments
///
/// * `terms` - Compiled term slice representing the schema graph.
/// * `id` - Target `NodeId` to look up.
///
/// # Returns
///
/// `Some(&CompiledTerm)` if found, or `None` if `id` does not exist in `terms`.
#[inline]
fn find_term(terms: &[CompiledTerm], id: NodeId) -> Option<&CompiledTerm> {
    // O(1) direct index fast path when NodeId matches its position in `terms`.
    if let Some(term) = terms.get(id.0 as usize) {
        if term.id == id {
            return Some(term);
        }
    }
    // Fallback for reordered or sparse term slices.
    terms.iter().find(|t| t.id == id)
}

/// Returns `true` when `term_id` resolves directly or through `GroupRef` chains (bounded by
/// `MAX_COMPILE_GRAPH_DEPTH`) to an empty `xs:sequence`.
///
/// # Arguments
///
/// * `terms` - Full compiled term arena.
/// * `term_id` - Starting term `NodeId`.
/// * `depth` - Current `GroupRef` traversal depth (0-based).
/// * `visited` - Active traversal stack used to detect cycles (popped before returning).
///
/// # Returns
///
/// `Ok(true)` if `term_id` resolves to an empty sequence, `Ok(false)` if non-empty, non-sequence,
/// or unresolved.
///
/// # Errors
///
/// - `DFDLErrorKind::ImplementationLimit` when `depth >= MAX_COMPILE_GRAPH_DEPTH`.
/// - `DFDLErrorKind::SchemaDefinition` when a cyclic `GroupRef` chain is encountered.
fn term_is_empty_statement_sequence_static(
    terms: &[CompiledTerm],
    term_id: NodeId,
    depth: usize,
    visited: &mut Vec<NodeId>,
) -> DFDLResult<bool> {
    // Reject excessively deep GroupRef chains before overflowing the call stack.
    if depth >= MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: group reference chain exceeded MAX_COMPILE_GRAPH_DEPTH during sequence lowering",
        ));
    }
    // Any node revisited along the active chain indicates a schema cycle.
    if visited.contains(&term_id) {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: cyclic group reference encountered during sequence lowering",
        ));
    }
    visited.push(term_id);
    // Unresolved term IDs cannot be empty statement sequences; pop before returning.
    let Some(term) = find_term(terms, term_id) else {
        let _ = visited.pop();
        return Ok(false);
    };
    let res = match &term.kind {
        // Direct sequence: empty iff it declares zero members.
        TermKind::Sequence(seq) => Ok(seq.members.is_empty()),
        // GroupRef: follow target reference recursively while incrementing depth.
        TermKind::GroupRef(target_id) => term_is_empty_statement_sequence_static(
            terms,
            *target_id,
            depth.saturating_add(1),
            visited,
        ),
        // Elements and choices are never empty statement sequences.
        _ => Ok(false),
    };
    // Pop so sibling branches sharing a non-cyclic target are not misclassified as cycles.
    let _ = visited.pop();
    res
}

/// Returns `true` when `term_id` can produce a non-hidden element with qualified name `target_name`.
///
/// Performs a cycle-safe reachability search across `Sequence`, `Choice`, and `GroupRef` nodes.
/// Because this is an existential check without path sensitivity, `visited` retains every visited
/// `NodeId` for the duration of the call to avoid re-exploring shared DAG subgraphs.
///
/// # Arguments
///
/// * `terms` - Full compiled term arena.
/// * `term_id` - Subtree root `NodeId` to search.
/// * `target_name` - Expected element `QName` (`local_name` and `namespace`).
/// * `visited` - Memoized visited-node set preventing infinite recursion on cycles and redundant work.
///
/// # Returns
///
/// `true` if any reachable non-hidden `Element` matches `target_name`; otherwise `false`.
fn term_can_match_element_name_static(
    terms: &[CompiledTerm],
    term_id: NodeId,
    target_name: &QName,
    visited: &mut Vec<NodeId>,
) -> bool {
    // Skip nodes already explored in this reachability query.
    if visited.contains(&term_id) {
        return false;
    }
    visited.push(term_id);
    let Some(term) = find_term(terms, term_id) else {
        return false;
    };
    match &term.kind {
        // Hidden elements never enter the public infoset and therefore cannot collide by name.
        TermKind::Element(_) => {
            !term.properties.is_hidden
                && term.name.local_name == target_name.local_name
                && term.name.namespace == target_name.namespace
        }
        // Recursively inspect every member of a nested sequence.
        TermKind::Sequence(seq) => seq.members.iter().any(|&member_id| {
            term_can_match_element_name_static(terms, member_id, target_name, visited)
        }),
        // Recursively inspect every branch of a nested choice.
        TermKind::Choice(ch) => ch.branches.iter().any(|&branch_id| {
            term_can_match_element_name_static(terms, branch_id, target_name, visited)
        }),
        // Follow group references to their referenced model group.
        TermKind::GroupRef(target_id) => {
            term_can_match_element_name_static(terms, *target_id, target_name, visited)
        }
    }
}
