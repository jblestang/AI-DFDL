//! HIR-to-SIR lowering for `OccurrencePlan` and `SequencePlan`.
//!
//! Fixed-binary sequence specialization lives in [`fixed_binary`].

mod fixed_binary;
use fixed_binary::fixed_binary_sequence_try_lower_with_budget;

use crate::ir::{
    CompiledElement, CompiledSequence, CompiledTerm, CompiledType, TermKind,
};
use alloc::vec::Vec;
use dfdl_sir::semantic::{
    CalendarPlan, CalendarPlanId, DefaultSynthesisKind, DelimiterKind,
    FixedBinaryIneligibilityReason,
    OccurrencePlan, SequenceMemberPlan, SequencePlan, SuspensionPlan, TermAnalysis,
    UnorderedSequenceMeta,
};
use dfdl_sir::types::{
    NodeId, OccursCountKind, SeparatorSuppressionPolicy, SequenceKind,
};
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::limits::MAX_COMPILE_GRAPH_DEPTH;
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
    // Classify declared scalar vs. array multiplicity per GFD.240 §5.3.1 (`M05`).
    // `maxOccurs = 0` is `Prohibited` (not an array); §16.1 acquisition stays on `occurs_count_kind`.
    let cardinality =
        dfdl_sir::semantic::CardinalityKind::from_bounds(elem.min_occurs, elem.max_occurs);
    let is_scalar = cardinality.is_scalar();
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
        cardinality,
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

/// Shared immutable schema context passed to [`sequence_plan_try_lower_with_budget`].
#[derive(Debug, Clone, Copy)]
pub struct SequenceLowerContext<'a> {
    /// Full compiled term arena for the schema.
    pub terms: &'a [CompiledTerm],
    /// Per-node `TermAnalysis` entries indexed by `NodeId`.
    pub analyses: &'a [TermAnalysis],
    /// Per-node `SuspensionPlan` entries indexed by `NodeId`.
    pub suspensions: &'a [SuspensionPlan],
    /// Per-node optional `CalendarPlanId` table indexed by `NodeId`.
    pub term_calendars: &'a [Option<CalendarPlanId>],
    /// Deduplicated `CalendarPlan` pool used to precompute `all_bcd_strict_compiled`.
    pub calendars: &'a [CalendarPlan],
}

/// Lowers a `SequencePlan` while enforcing a schema-wide remaining step budget for
/// `FixedBinarySequencePlan` (`W05`).
///
/// # Arguments
///
/// * `ctx` - Immutable schema context (terms, analyses, suspensions, calendar tables).
/// * `seq_term` - Compiled term wrapping `seq`.
/// * `seq` - Compiled sequence member list to lower.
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
pub fn sequence_plan_try_lower_with_budget(
    ctx: SequenceLowerContext<'_>,
    seq_term: &CompiledTerm,
    seq: &CompiledSequence,
    remaining_total_budget: &mut usize,
) -> DFDLResult<SequencePlan> {
    let SequenceLowerContext {
        terms,
        analyses,
        suspensions,
        term_calendars,
        calendars,
    } = ctx;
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
            is_floating: member_term.is_some_and(|mt| {
                matches!(mt.kind, TermKind::Element(_)) && mt.properties.is_floating()
            }),
        });
    }

    let has_floating_members = members.iter().any(|m| m.is_floating);

    // Attempt Phase B fixed-binary specialization within the remaining schema-wide budget.
    let (fixed_binary, fixed_binary_ineligibility) = if has_floating_members {
        (
            None,
            Some(FixedBinaryIneligibilityReason::UnorderedSequence),
        )
    } else {
        match fixed_binary_sequence_try_lower_with_budget(
            &fixed_binary::FixedBinaryBudgetArgs {
                terms,
                seq_term,
                seq,
                term_calendars,
                calendars,
                remaining_total_budget: *remaining_total_budget,
            },
        )? {
            Ok(fb) => {
                // Deduct accepted step count so total JIT/plan expansion stays bounded.
                *remaining_total_budget = remaining_total_budget.saturating_sub(fb.steps.len());
                (Some(fb), None)
            }
            Err(reason) => (None, Some(reason)),
        }
    };

    // P2: Precompute canonical DFS element order and represented floating member indices for
    // unordered or floating sequences so runtime avoids graph traversal.
    let unordered_meta = if props.sequence_kind == SequenceKind::Unordered || has_floating_members {
        let mut canonical_child_order = Vec::with_capacity(seq.members.len());
        let mut visited_names = Vec::new();
        for &member_id in &seq.members {
            collect_member_elem_qnames_static(
                terms,
                member_id,
                &mut visited_names,
                &mut canonical_child_order,
            );
        }
        let floating_member_indices: Vec<usize> = members
            .iter()
            .enumerate()
            .filter_map(|(idx, m)| (m.is_floating && m.has_representation).then_some(idx))
            .collect();
        Some(alloc::boxed::Box::new(UnorderedSequenceMeta {
            canonical_child_order: canonical_child_order.into_boxed_slice(),
            floating_member_indices: floating_member_indices.into_boxed_slice(),
        }))
    } else {
        None
    };

    // M03: Precompute 1-byte sequence dispatch classification using explicit overlap priority.
    let execution_kind = if props.sequence_kind == SequenceKind::Unordered {
        dfdl_sir::semantic::SequenceExecutionKind::Unordered
    } else if seq.members.is_empty() {
        dfdl_sir::semantic::SequenceExecutionKind::EmptyStatements
    } else if has_floating_members {
        if members
            .iter()
            .all(|m| !m.has_representation || m.is_floating)
        {
            dfdl_sir::semantic::SequenceExecutionKind::AllFloating
        } else {
            dfdl_sir::semantic::SequenceExecutionKind::MixedFloating
        }
    } else {
        dfdl_sir::semantic::SequenceExecutionKind::Ordered
    };

    Ok(SequencePlan {
        kind: props.sequence_kind,
        separator,
        separator_position: props.separator_position,
        separator_policy: sep_policy,
        initiated_content: props.initiated_content,
        is_empty_statement_sequence: seq.members.is_empty(),
        execution_kind,
        members,
        unordered_meta,
        fixed_binary,
        fixed_binary_ineligibility,
    })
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
pub(super) fn find_term(terms: &[CompiledTerm], id: NodeId) -> Option<&CompiledTerm> {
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
        return Err(DFDLError::limit_static(dfdl_types::LimitKind::NestingDepth,
            "Implementation Limit Exceeded: group reference chain exceeded MAX_COMPILE_GRAPH_DEPTH during sequence lowering",
        ));
    }
    // Any node revisited along the active chain indicates a schema cycle.
    if visited.contains(&term_id) {
        return Err(DFDLError::sde_static(
            dfdl_types::SdeKind::CircularReference,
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

/// Collects descendant element `QName`s in canonical DFS schema order (cycle-guarded) (`P2`).
fn collect_member_elem_qnames_static(
    terms: &[CompiledTerm],
    node_id: NodeId,
    visited: &mut Vec<NodeId>,
    out: &mut Vec<QName>,
) {
    if visited.contains(&node_id) {
        return;
    }
    visited.push(node_id);
    let Some(t) = find_term(terms, node_id) else {
        return;
    };
    match &t.kind {
        TermKind::Element(_) => {
            out.push(t.name.clone());
        }
        TermKind::Sequence(s) => {
            for &m in &s.members {
                collect_member_elem_qnames_static(terms, m, visited, out);
            }
        }
        TermKind::Choice(c) => {
            for &b in &c.branches {
                collect_member_elem_qnames_static(terms, b, visited, out);
            }
        }
        TermKind::GroupRef(target_id) => {
            collect_member_elem_qnames_static(terms, *target_id, visited, out);
        }
    }
}
