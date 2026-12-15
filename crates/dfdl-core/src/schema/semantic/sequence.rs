//! Precomputed sequence and occurrence Semantic IR plans (`SequencePlan`, `OccurrencePlan`,
//! and [`separator_obligation`]).
//!
//! Normalizes DFDL §14.2 separator suppression policies, DFDL §16 occurrence bounds and
//! default-value synthesis classification, and per-member sequence lookahead metadata once
//! during schema lowering so [`ParserEngine`](crate::kernel::parser::ParserEngine),
//! [`UnparserEngine`](crate::kernel::unparser::UnparserEngine), and `dfdl-jit` share one
//! deterministic source of truth.

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::limits::MAX_COMPILE_GRAPH_DEPTH;
use crate::schema::ir::{
    CompiledElement, CompiledSequence, CompiledTerm, CompiledType, EmptyElementParsePolicy,
    NodeId, OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind,
    TermKind,
};
use crate::types::QName;

use super::analysis::TermAnalysis;
use super::expr_plan::SuspensionPlan;
use super::framing::DelimiterKind;

/// Physical representation outcome of a single schema term occurrence (DFDL §14.2.3).
///
/// Captures strictly the intrinsic outcome of the occurrence itself without conflating
/// surrounding sequence context (requiredness, trailing status, or complex emptiness).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OccurrenceReprState {
    /// Occurrence slot is absent (omitted from infoset or beyond populated occurrence count).
    Absent,
    /// Occurrence is non-represented (`dfdl:inputValueCalc` or non-represented term).
    NonRepresented,
    /// Present occurrence produced zero physical content bits.
    RepresentedEmpty,
    /// Present occurrence produced one or more physical bits (including nil/default/delimiter framing).
    RepresentedNonEmpty,
}

/// Enclosing sequence context supplied when evaluating [`separator_obligation`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SeparatorContext {
    /// `true` when this occurrence slot is required by `minOccurs` or `occursCount`.
    pub is_required: bool,
    /// `true` when no subsequent occurrence or member in the sequence produces physical output.
    pub is_trailing: bool,
    /// `true` when a zero-bit occurrence is a non-nil complex element.
    pub is_non_nil_complex_empty: bool,
}

/// Static decision indicating whether an occurrence slot requires a sequence separator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeparatorObligation {
    /// Emit (on unparse) or require (on parse) the sequence separator for this slot.
    Emit,
    /// Suppress (omit on unparse or allow absent on parse) the sequence separator for this slot.
    Suppress,
}

impl SeparatorObligation {
    /// Returns `true` when the separator must be emitted or matched for the slot.
    #[inline]
    #[must_use]
    pub const fn is_emit(self) -> bool {
        matches!(self, Self::Emit)
    }

    /// Returns `true` when the separator is suppressed for the slot.
    #[inline]
    #[must_use]
    pub const fn is_suppress(self) -> bool {
        matches!(self, Self::Suppress)
    }
}

/// Evaluates DFDL §14.2.3 separator obligation from an occurrence's intrinsic physical
/// outcome ([`OccurrenceReprState`]), surrounding [`SeparatorContext`],
/// `dfdl:separatorSuppressionPolicy`, and `dfdl:separatorPosition`.
#[inline]
#[must_use]
pub const fn separator_obligation(
    state: OccurrenceReprState,
    ctx: SeparatorContext,
    policy: SeparatorSuppressionPolicy,
    position: SeparatorPosition,
) -> SeparatorObligation {
    match (state, policy) {
        (OccurrenceReprState::NonRepresented, _) => SeparatorObligation::Suppress,
        (OccurrenceReprState::RepresentedNonEmpty, _) | (_, SeparatorSuppressionPolicy::Never) => {
            SeparatorObligation::Emit
        }
        (
            OccurrenceReprState::Absent,
            SeparatorSuppressionPolicy::AnyEmpty
            | SeparatorSuppressionPolicy::TrailingEmpty
            | SeparatorSuppressionPolicy::TrailingEmptyStrict,
        ) => SeparatorObligation::Suppress,
        (OccurrenceReprState::RepresentedEmpty, SeparatorSuppressionPolicy::AnyEmpty) => {
            if !ctx.is_required
                || (matches!(position, SeparatorPosition::Postfix) && ctx.is_non_nil_complex_empty)
            {
                SeparatorObligation::Suppress
            } else {
                SeparatorObligation::Emit
            }
        }
        (
            OccurrenceReprState::RepresentedEmpty,
            SeparatorSuppressionPolicy::TrailingEmpty
            | SeparatorSuppressionPolicy::TrailingEmptyStrict,
        ) => {
            if !ctx.is_required && ctx.is_trailing {
                SeparatorObligation::Suppress
            } else {
                SeparatorObligation::Emit
            }
        }
    }
}

/// Classification of how the unparser synthesizes a missing required occurrence (DFDL §9.4.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultSynthesisKind {
    /// Element cannot be synthesized from a static default, fixed value, nil, or empty complex type.
    None,
    /// Element declares `default` or `dfdl:fixed` (literal or expression value).
    Value,
    /// Element is nillable with `dfdl:useNilForDefault="yes"` and no overriding default/fixed value.
    Nil,
    /// Complex element lacking default/fixed/nil fallback (eligible for recursive child synthesis).
    EmptyComplex,
}

/// Precomputed occurrence semantics for an element term shared by parser and unparser loops.
///
/// Replaces repeated runtime inspection of `minOccurs`, `maxOccurs`, `occursCountKind`,
/// `nilValue`, `discriminator`/`assert`/`newVariableInstance`, and `default`/`useNilForDefault`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OccurrencePlan {
    /// Declared XML Schema `minOccurs`.
    pub min_occurs: usize,
    /// Declared XML Schema `maxOccurs` (`None` for `unbounded`).
    pub max_occurs: Option<usize>,
    /// DFDL `occursCountKind` strategy.
    pub occurs_count_kind: OccursCountKind,
    /// `true` when `minOccurs == 1 && maxOccurs == Some(1)`.
    pub is_scalar: bool,
    /// `true` when `maxOccurs != Some(1)` (multiple occurrences permitted or unbounded).
    pub is_array: bool,
    /// `true` when `occursCountKind == Parsed && !is_scalar`.
    pub is_parsed: bool,
    /// `true` when `occursCountKind == StopValue && !is_scalar`.
    pub is_stop_value: bool,
    /// `true` for simple-type elements without `dfdl:inputValueCalc`.
    pub is_simple_repr: bool,
    /// `true` when the element carries statements (`discriminator`, `assert`, or
    /// `newVariableInstance`) that must still be attempted when EOF is reached.
    pub has_eof_statements: bool,
    /// `true` when nillable `nilValue` includes `%ES;` or `%WSP*;`, permitting empty EOF nils.
    pub nillable_allows_empty_at_eof: bool,
    /// Classification of missing-occurrence synthesis for unparsing.
    pub default_synthesis: DefaultSynthesisKind,
    /// `dfdl:emptyElementParsePolicy` governing empty simple elements.
    pub empty_element_parse_policy: EmptyElementParsePolicy,
    /// `true` when unparsing this element can legally produce an empty infoset contribution.
    pub can_be_empty_on_unparse: bool,
}

impl OccurrencePlan {
    /// Lowers static occurrence metadata from an element term and its precomputed emptiness flag.
    #[must_use]
    pub fn lower(
        term: &CompiledTerm,
        elem: &CompiledElement,
        can_be_empty_on_unparse: bool,
    ) -> Self {
        let props = &term.properties;
        let is_scalar = elem.min_occurs == 1 && elem.max_occurs == Some(1);
        let is_array = elem.max_occurs != Some(1);
        let occurs_count_kind = props.occurs_count_kind;
        let is_parsed = occurs_count_kind == OccursCountKind::Parsed && !is_scalar;
        let is_stop_value = occurs_count_kind == OccursCountKind::StopValue && !is_scalar;
        let is_simple_repr = matches!(elem.type_ir, CompiledType::Simple(_))
            && props.input_value_calc_prop.is_none();
        let has_eof_statements = props.discriminator.is_some()
            || !props.asserts.is_empty()
            || !props.new_variable_instances_compiled.is_empty();
        // Nillable elements whose nilValue permits empty/whitespace (%ES; or %WSP*;) can match at EOF.
        let nillable_allows_empty_at_eof = elem.is_nillable
            && props.nil_value_str().is_some_and(|nv| {
                nv.split_whitespace()
                    .any(|tok| tok == "%ES;" || tok == "%WSP*;")
            });
        let default_synthesis =
            if elem.default_value.is_some() || props.fixed_value().is_some() {
                DefaultSynthesisKind::Value
            } else if elem.is_nillable && props.use_nil_for_default() {
                DefaultSynthesisKind::Nil
            } else if matches!(elem.type_ir, CompiledType::Complex(_)) {
                DefaultSynthesisKind::EmptyComplex
            } else {
                DefaultSynthesisKind::None
            };

        Self {
            min_occurs: elem.min_occurs,
            max_occurs: elem.max_occurs,
            occurs_count_kind,
            is_scalar,
            is_array,
            is_parsed,
            is_stop_value,
            is_simple_repr,
            has_eof_statements,
            nillable_allows_empty_at_eof,
            default_synthesis,
            empty_element_parse_policy: props.empty_element_parse_policy,
            can_be_empty_on_unparse,
        }
    }
}

/// Precomputed per-member plan within a [`SequencePlan`].
///
/// Captures static representation flags, statement-only group exemptions, delimiter scoping hints,
/// and following-sibling name collision bounds needed by both parsing and unparsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SequenceMemberPlan {
    /// Compiled term identifier of this sequence member.
    pub member_id: NodeId,
    /// `true` when this member can have a physical bitstream representation.
    pub has_representation: bool,
    /// `true` when the member is a direct non-hidden empty `xs:sequence` (reserves a separator
    /// slot under `separatorSuppressionPolicy="never"`).
    pub is_empty_non_hidden_seq: bool,
    /// `true` when the member is a direct empty `xs:sequence` or `GroupRef` chain to one.
    pub is_empty_statement_sequence: bool,
    /// `true` when the member or any descendant can suspend during unparsing.
    pub can_suspend: bool,
    /// `true` when the member has no physical representation on unparse (`inputValueCalc` or
    /// non-represented term that is not a bare empty statement sequence).
    pub is_non_repr_ivc: bool,
    /// `true` when a later sibling in the enclosing sequence has representation or is a non-hidden
    /// empty sequence.
    pub has_following_rep_in_seq: bool,
    /// `true` when this member occupies a separator slot in its enclosing sequence (`has_representation`
    /// or a non-hidden empty sequence under `separatorSuppressionPolicy="never"`).
    pub group_has_sep_slot: bool,
    /// `true` when parsing an infix sequence removes the trailing separator for this final scalar
    /// member (DFDL §14.2 infix delimiter scoping for >1-member sequences).
    pub drop_trailing_infix_sep: bool,
    /// Optional cap equal to `element.max_occurs` when a subsequent sibling in the enclosing
    /// sequence can match the same visible element QName, preventing greedy over-consumption of
    /// adjacent siblings during unparsing.
    pub sibling_name_cap: Option<usize>,
}

/// Precomputed group-level execution plan for an `xs:sequence` node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequencePlan {
    /// Ordered vs. unordered member execution kind (`dfdl:sequenceKind`).
    pub kind: SequenceKind,
    /// Static vs. dynamic separator classification.
    pub separator: DelimiterKind,
    /// Positional separator rule (`prefix`, `infix`, or `postfix`).
    pub separator_position: SeparatorPosition,
    /// Separator suppression policy governing empty/absent occurrence slots.
    pub separator_policy: SeparatorSuppressionPolicy,
    /// Whether direct represented branches trigger initiator discrimination (`dfdl:initiatedContent="yes"`).
    pub initiated_content: bool,
    /// `true` when this sequence has zero members.
    pub is_empty_statement_sequence: bool,
    /// Precomputed plan entries aligned 1:1 with `CompiledSequence::members`.
    pub members: Vec<SequenceMemberPlan>,
}

impl SequencePlan {
    /// Lowers a [`SequencePlan`] from `seq_term` and its [`CompiledSequence`] using precomputed
    /// per-node [`TermAnalysis`] and refined [`SuspensionPlan`] metadata.
    pub fn try_lower(
        terms: &[CompiledTerm],
        analyses: &[TermAnalysis],
        suspensions: &[SuspensionPlan],
        seq_term: &CompiledTerm,
        seq: &CompiledSequence,
    ) -> DFDLResult<Self> {
        let props = &seq_term.properties;
        let separator = DelimiterKind::from_prop_and_str(
            props.separator_prop.as_ref(),
            props.separator_str(),
        );
        let sep_policy = props.separator_suppression_policy;
        let member_count = seq.members.len();
        let mut members = Vec::with_capacity(member_count);

        // Precompute suffix presence in a single reverse O(N) pass.
        let mut has_following_rep = alloc::vec![false; member_count];
        let mut seen_following_rep = false;
        for rev_idx in (0..member_count).rev() {
            if let Some(slot) = has_following_rep.get_mut(rev_idx) {
                *slot = seen_following_rep;
            }
            if let Some(&member_id) = seq.members.get(rev_idx) {
                let next_has_rep = analyses
                    .get(member_id.0 as usize)
                    .is_some_and(|a| a.has_representation);
                let next_empty_non_hidden = find_term(terms, member_id).is_some_and(|nt| {
                    matches!(
                        nt.kind,
                        TermKind::Sequence(ref s) if s.members.is_empty() && !nt.properties.is_hidden
                    )
                });
                seen_following_rep |= next_has_rep || next_empty_non_hidden;
            }
        }

        let mut empty_visited = Vec::new();
        for (idx, &member_id) in seq.members.iter().enumerate() {
            let member_term = find_term(terms, member_id);
            let member_analysis = analyses.get(member_id.0 as usize);
            let has_representation = member_analysis.is_some_and(|a| a.has_representation);
            let can_suspend = suspensions.get(member_id.0 as usize).map_or_else(
                || member_analysis.is_some_and(|a| a.can_suspend),
                |s| s.suspension_req.is_needed(),
            );
            let is_empty_non_hidden_seq = member_term.is_some_and(|mt| {
                matches!(
                    mt.kind,
                    TermKind::Sequence(ref s) if s.members.is_empty() && !mt.properties.is_hidden
                )
            });
            empty_visited.clear();
            let is_empty_statement_sequence = term_is_empty_statement_sequence_static(
                terms,
                member_id,
                0,
                &mut empty_visited,
            )?;
            let is_non_repr_ivc = member_term.is_some_and(|mt| {
                mt.properties.input_value_calc_prop.is_some()
                    || (!has_representation && !is_empty_statement_sequence)
            });
            let group_has_sep_slot = has_representation
                || (is_empty_non_hidden_seq && sep_policy == SeparatorSuppressionPolicy::Never);
            let rem = seq.members.get(idx.saturating_add(1)..).unwrap_or(&[]);
            let has_following_rep_in_seq = has_following_rep.get(idx).copied().unwrap_or(false);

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

            let sibling_name_cap = member_term.and_then(|mt| {
                if let TermKind::Element(ref el) = mt.kind {
                    if let Some(max) = el.max_occurs {
                        let mut visited = Vec::new();
                        if rem.iter().any(|&next_id| {
                            visited.clear();
                            term_can_match_element_name_static(
                                terms,
                                next_id,
                                &mt.name,
                                &mut visited,
                            )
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

        Ok(Self {
            kind: props.sequence_kind,
            separator,
            separator_position: props.separator_position,
            separator_policy: sep_policy,
            initiated_content: props.initiated_content,
            is_empty_statement_sequence: seq.members.is_empty(),
            members,
        })
    }
}

/// Resolves a term by [`NodeId`] using its slot hint with linear fallback.
#[inline]
fn find_term(terms: &[CompiledTerm], id: NodeId) -> Option<&CompiledTerm> {
    if let Some(term) = terms.get(id.0 as usize) {
        if term.id == id {
            return Some(term);
        }
    }
    terms.iter().find(|t| t.id == id)
}

/// Returns `true` when `term_id` resolves directly or through group references (bounded by
/// [`MAX_COMPILE_GRAPH_DEPTH`]) to an empty `xs:sequence`.
fn term_is_empty_statement_sequence_static(
    terms: &[CompiledTerm],
    term_id: NodeId,
    depth: usize,
    visited: &mut Vec<NodeId>,
) -> DFDLResult<bool> {
    if depth >= MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: group reference chain exceeded MAX_COMPILE_GRAPH_DEPTH during sequence lowering",
        ));
    }
    if visited.contains(&term_id) {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: cyclic group reference encountered during sequence lowering",
        ));
    }
    visited.push(term_id);
    let Some(term) = find_term(terms, term_id) else {
        let _ = visited.pop();
        return Ok(false);
    };
    let res = match &term.kind {
        TermKind::Sequence(seq) => Ok(seq.members.is_empty()),
        TermKind::GroupRef(target_id) => term_is_empty_statement_sequence_static(
            terms,
            *target_id,
            depth.saturating_add(1),
            visited,
        ),
        _ => Ok(false),
    };
    let _ = visited.pop();
    res
}

/// Returns `true` when `term_id` can produce a non-hidden element with qualified name `target_name`.
fn term_can_match_element_name_static(
    terms: &[CompiledTerm],
    term_id: NodeId,
    target_name: &QName,
    visited: &mut Vec<NodeId>,
) -> bool {
    if visited.contains(&term_id) {
        return false;
    }
    visited.push(term_id);
    let Some(term) = find_term(terms, term_id) else {
        return false;
    };
    match &term.kind {
        TermKind::Element(_) => {
            !term.properties.is_hidden
                && term.name.local_name == target_name.local_name
                && term.name.namespace == target_name.namespace
        }
        TermKind::Sequence(seq) => seq.members.iter().any(|&member_id| {
            term_can_match_element_name_static(terms, member_id, target_name, visited)
        }),
        TermKind::Choice(ch) => ch.branches.iter().any(|&branch_id| {
            term_can_match_element_name_static(terms, branch_id, target_name, visited)
        }),
        TermKind::GroupRef(target_id) => {
            term_can_match_element_name_static(terms, *target_id, target_name, visited)
        }
    }
}
