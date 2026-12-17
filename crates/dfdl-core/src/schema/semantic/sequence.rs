//! Precomputed sequence and occurrence Semantic IR plans (`SequencePlan`, `OccurrencePlan`,
//! and [`separator_obligation`]).
//!
//! Normalizes DFDL §14.2 separator suppression policies, DFDL §16 occurrence bounds and
//! default-value synthesis classification, and per-member sequence lookahead metadata once
//! during schema lowering so [`ParserEngine`](crate::kernel::parser::ParserEngine),
//! [`UnparserEngine`](crate::kernel::unparser::UnparserEngine), and `dfdl-jit` share one
//! deterministic source of truth.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::encoding::EncodingKind;
use crate::infoset::DfdlSimpleType;
use crate::io::traits::{BitOrder, ByteOrder};
use crate::limits::{MAX_COMPILE_GRAPH_DEPTH, MAX_FIXED_BINARY_STEPS_PER_PLAN, MAX_FIXED_BINARY_TOTAL_STEPS};
use crate::schema::ir::{
    AlignmentKind, BinaryBooleanRep, BinaryCalendarRep, BinaryFloatRep, BinaryNumberRep,
    CompiledElement, CompiledSequence, CompiledTerm, CompiledType, DfdlProp,
    EmptyElementParsePolicy,
    LengthKind, LengthUnits, NodeId, OccursCountKind, ParseUnparsePolicy, Representation,
    ResolvedProperties, SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind, TermKind,
    TextPadKind, TextTrimKind,
};
use crate::types::QName;

use super::analysis::TermAnalysis;
use super::calendar::CalendarPlanId;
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
    /// Constant `dfdl:occursCount` when specified as a static integer.
    pub occurs_count_constant: Option<usize>,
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
    /// `dfdl:useNilForDefault` enabling `xsi:nil="true"` synthesis on missing nillable defaults.
    pub use_nil_for_default: bool,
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
        let occurs_count_constant = match props.occurs_count_prop.as_ref() {
            Some(crate::schema::ir::DfdlProp::Constant(n)) => Some(*n),
            _ => None,
        };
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

/// Scalar representation codec eligible for fused fixed-binary sequence execution (`Phase B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixedBinaryScalarCodec {
    /// Two's-complement or unsigned binary integer (`bits` in `1..=64`; if signed, `bits >= 2`).
    Int {
        /// Underlying XSD integer simple type.
        simple_type: DfdlSimpleType,
        /// `true` for signed two's complement, `false` for unsigned binary integer.
        signed: bool,
        /// Exact wire bit width (`1..=64`).
        bits: u8,
        /// Static schema byte order.
        byte_order: ByteOrder,
    },
    /// IEEE-754 32-bit binary float.
    Float32 {
        /// Static schema byte order.
        byte_order: ByteOrder,
    },
    /// IEEE-754 64-bit binary double.
    Float64 {
        /// Static schema byte order.
        byte_order: ByteOrder,
    },
    /// Binary `xs:boolean` scalar with pre-validated wire representations.
    Bool {
        /// Wire width in bits (`1..=32`).
        bits: u8,
        /// Static schema byte order.
        byte_order: ByteOrder,
        /// Expected integer wire value for `true`, if specified.
        true_rep: Option<u64>,
        /// Expected integer wire value for `false`, if specified.
        false_rep: Option<u64>,
    },
    /// Fixed-length plain ASCII string without padding, trimming, truncation, or escape scheme.
    FixedAsciiString {
        /// Exact byte length of each occurrence.
        byte_len: u32,
        /// Whether non-ASCII bytes replace invalid code units (`encodingErrorPolicy="replace"`).
        replace_invalid: bool,
    },
    /// Explicit-length binary BCD calendar scalar (`xs:time`, `xs:date`, `xs:dateTime`).
    BinaryBcdCalendar {
        /// Underlying calendar simple type.
        simple_type: DfdlSimpleType,
        /// Exact byte length of each occurrence.
        byte_len: u32,
        /// Interned [`CalendarPlanId`] holding compiled [`BcdNumericLayout`](super::calendar::BcdNumericLayout) when eligible.
        calendar_id: CalendarPlanId,
    },
}

/// Flattened, pre-validated scalar step inside a [`FixedBinarySequencePlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedBinaryFieldStep {
    /// Target simple element [`NodeId`] in the enclosing [`CompiledSchema`](crate::schema::ir::CompiledSchema).
    pub term_id: NodeId,
    /// Cached infoset element QName emitted/expected for each occurrence of this step.
    pub name: QName,
    /// Pre-classified scalar codec.
    pub codec: FixedBinaryScalarCodec,
    /// Fixed bit width of one occurrence.
    pub bits_per_occ: usize,
    /// Exact constant occurrence count (`>= 1`).
    pub repeat_count: u32,
    /// `true` when XSD restriction facets or `@fixed` constraints are attached to this element.
    pub has_facets: bool,
}

/// Structured reason explaining why a [`SequencePlan`] declined `FixedBinarySequencePlan` specialization (`W01`–`W05`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixedBinaryIneligibilityReason {
    /// Sequence contains no members.
    EmptySequence,
    /// Sequence uses `sequenceKind="unordered"`.
    UnorderedSequence,
    /// Enclosing sequence or nested wrapper carries framing, hidden flag, skips, layers, delimiters, or statements.
    HasFramingOrStatements,
    /// Outer sequence or nested wrapper requires manual alignment or non-trivial alignment fill (`W01`).
    WrapperAlignmentRequired,
    /// Wrapper or sequence member is an unsupported group kind (e.g., `xs:choice`).
    UnsupportedMemberKind,
    /// Leaf element violates the fixed-binary contract (`nillable`, dynamic occurs, `default`/`fixed`, `repType`, policy, `stringAsXml`, etc.) (`W02`).
    UnsupportedElementContract,
    /// Leaf element's scalar representation is not supported by the fused fixed-binary codecs (`W02`).
    UnsupportedScalarCodec,
    /// Sequence or child bit order mismatches or alignment violates byte/bit constraints.
    BitOrderOrAlignmentMismatch,
    /// Flattening hit the per-plan or schema-wide expanded step budget without aborting general compilation (`W05`).
    StepBudgetExceeded,
    /// Bit length or occurrence count arithmetic overflowed `usize`.
    TotalBitsOverflow,
    /// Group reference traversal exceeded `MAX_COMPILE_GRAPH_DEPTH` or encountered a cycle.
    GraphDepthOrCycle,
}

/// Fused execution plan for pure fixed-width binary sequences (including flattened pure `GroupRef`s).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedBinarySequencePlan {
    /// Required active bitstream `bitOrder` on entry and throughout the sequence.
    pub bit_order: BitOrder,
    /// Required modulo alignment in bits at sequence entry (`1`, `8`, `16`, `32`, or `64`).
    pub required_alignment_bits: usize,
    /// Exact bit length of the full flattened sequence (`sum(bits_per_occ * repeat_count)`).
    pub total_bits: usize,
    /// `true` if any step carries XSD validation facets or `@fixed`.
    pub any_step_has_facets: bool,
    /// `true` when `bit_order` is MSB-first and every step is byte-aligned (`8/16/32/64`-bit scalars).
    pub all_byte_aligned: bool,
    /// Ordered scalar steps flattened across any pure nested `GroupRef`/`Sequence` wrappers.
    pub steps: Vec<FixedBinaryFieldStep>,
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
    /// Optional fused fixed-width binary sequence plan when all members qualify (`Phase B`).
    pub fixed_binary: Option<FixedBinarySequencePlan>,
    /// Typed diagnostic reason when `fixed_binary` is `None` (`W02`).
    pub fixed_binary_ineligibility: Option<FixedBinaryIneligibilityReason>,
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
        let mut budget = MAX_FIXED_BINARY_TOTAL_STEPS;
        Self::try_lower_with_budget(terms, analyses, suspensions, seq_term, seq, &[], &mut budget)
    }

    /// Lowers a [`SequencePlan`] while enforcing a schema-wide remaining step budget for [`FixedBinarySequencePlan`] (`W05`).
    pub fn try_lower_with_budget(
        terms: &[CompiledTerm],
        analyses: &[TermAnalysis],
        suspensions: &[SuspensionPlan],
        seq_term: &CompiledTerm,
        seq: &CompiledSequence,
        term_calendars: &[Option<CalendarPlanId>],
        remaining_total_budget: &mut usize,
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

        let (fixed_binary, fixed_binary_ineligibility) =
            match FixedBinarySequencePlan::try_lower_with_budget(
                terms,
                seq_term,
                seq,
                term_calendars,
                *remaining_total_budget,
            )? {
                Ok(fb) => {
                    *remaining_total_budget = remaining_total_budget.saturating_sub(fb.steps.len());
                    (Some(fb), None)
                }
                Err(reason) => (None, Some(reason)),
            };

        Ok(Self {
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
}

#[inline]
fn gcd_usize(mut a: usize, mut b: usize) -> usize {
    while let Some(r) = a.checked_rem(b) {
        a = b;
        b = r;
    }
    a
}

#[inline]
fn lcm_usize(a: usize, b: usize) -> Option<usize> {
    if a == 0 || b == 0 {
        return Some(1);
    }
    let g = gcd_usize(a, b);
    a.checked_div(g)?.checked_mul(b)
}

#[inline]
fn has_empty_or_absent_delim(prop: Option<&crate::schema::ir::DfdlProp<String>>) -> bool {
    match prop {
        None => false,
        Some(crate::schema::ir::DfdlProp::Constant(s)) => !s.is_empty(),
        Some(crate::schema::ir::DfdlProp::Expression(_)) => true,
    }
}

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

impl FixedBinarySequencePlan {
    /// Attempts to lower a [`FixedBinarySequencePlan`] for `seq_term`, returning `Ok(None)` when
    /// any group wrapper or member requires general DFDL execution.
    pub fn try_lower(
        terms: &[CompiledTerm],
        seq_term: &CompiledTerm,
        seq: &CompiledSequence,
    ) -> DFDLResult<Option<Self>> {
        Ok(Self::try_lower_with_budget(
            terms,
            seq_term,
            seq,
            &[],
            MAX_FIXED_BINARY_TOTAL_STEPS,
        )?
        .ok())
    }

    /// Lowers a [`FixedBinarySequencePlan`] constrained by `remaining_total_budget`, returning either
    /// the qualified plan or the exact [`FixedBinaryIneligibilityReason`].
    pub fn try_lower_with_budget(
        terms: &[CompiledTerm],
        seq_term: &CompiledTerm,
        seq: &CompiledSequence,
        term_calendars: &[Option<CalendarPlanId>],
        remaining_total_budget: usize,
    ) -> DFDLResult<Result<Self, FixedBinaryIneligibilityReason>> {
        if seq.members.is_empty() {
            return Ok(Err(FixedBinaryIneligibilityReason::EmptySequence));
        }
        if seq_term.properties.sequence_kind != SequenceKind::Ordered {
            return Ok(Err(FixedBinaryIneligibilityReason::UnorderedSequence));
        }
        if seq_term.properties.hidden_group_ref().is_some() {
            return Ok(Err(FixedBinaryIneligibilityReason::UnsupportedElementContract));
        }
        if !term_has_no_framing_or_stmts(&seq_term.properties) {
            return Ok(Err(FixedBinaryIneligibilityReason::HasFramingOrStatements));
        }
        if seq_term.properties.alignment_kind != AlignmentKind::Automatic {
            return Ok(Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired));
        }
        let step_cap = MAX_FIXED_BINARY_STEPS_PER_PLAN.min(remaining_total_budget);
        if step_cap == 0 {
            return Ok(Err(FixedBinaryIneligibilityReason::StepBudgetExceeded));
        }
        let bit_order = seq_term.properties.bit_order;
        let mut steps = Vec::new();
        let mut cum_bits: usize = 0;
        let mut req_align: usize = seq_term.properties.alignment_in_bits().max(1);
        if req_align > 64 {
            return Ok(Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired));
        }
        let mut any_step_has_facets = false;
        let mut visited = Vec::new();

        for &member_id in &seq.members {
            visited.clear();
            if let Err(reason) = Self::collect_member(
                terms,
                term_calendars,
                member_id,
                bit_order,
                step_cap,
                0,
                &mut visited,
                &mut steps,
                &mut cum_bits,
                &mut req_align,
                &mut any_step_has_facets,
            ) {
                return Ok(Err(reason));
            }
        }

        if steps.is_empty() || cum_bits == 0 {
            return Ok(Err(FixedBinaryIneligibilityReason::EmptySequence));
        }

        let all_byte_aligned = bit_order == BitOrder::MostSignificantBitFirst
            && cum_bits.is_multiple_of(8)
            && steps.iter().all(|s| {
                s.bits_per_occ.is_multiple_of(8)
                    && match s.codec {
                        FixedBinaryScalarCodec::Int { bits, .. }
                        | FixedBinaryScalarCodec::Bool { bits, .. } => {
                            matches!(bits, 8 | 16 | 32 | 64)
                        }
                        FixedBinaryScalarCodec::Float32 { .. }
                        | FixedBinaryScalarCodec::Float64 { .. }
                        | FixedBinaryScalarCodec::FixedAsciiString { .. }
                        | FixedBinaryScalarCodec::BinaryBcdCalendar { .. } => true,
                    }
            });

        Ok(Ok(Self {
            bit_order,
            required_alignment_bits: req_align,
            total_bits: cum_bits,
            any_step_has_facets,
            all_byte_aligned,
            steps,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_member(
        terms: &[CompiledTerm],
        term_calendars: &[Option<CalendarPlanId>],
        member_id: NodeId,
        expected_bit_order: BitOrder,
        step_cap: usize,
        depth: usize,
        visited: &mut Vec<NodeId>,
        steps: &mut Vec<FixedBinaryFieldStep>,
        cum_bits: &mut usize,
        req_align: &mut usize,
        any_step_has_facets: &mut bool,
    ) -> Result<(), FixedBinaryIneligibilityReason> {
        if depth >= MAX_COMPILE_GRAPH_DEPTH || visited.contains(&member_id) {
            return Err(FixedBinaryIneligibilityReason::GraphDepthOrCycle);
        }
        let Some(term) = find_term(terms, member_id) else {
            return Err(FixedBinaryIneligibilityReason::UnsupportedMemberKind);
        };
        if term.properties.hidden_group_ref().is_some() {
            return Err(FixedBinaryIneligibilityReason::UnsupportedElementContract);
        }
        if !term_has_no_framing_or_stmts(&term.properties) {
            return Err(FixedBinaryIneligibilityReason::HasFramingOrStatements);
        }
        if term.properties.bit_order != expected_bit_order {
            return Err(FixedBinaryIneligibilityReason::BitOrderOrAlignmentMismatch);
        }

        visited.push(member_id);
        let res = match &term.kind {
            TermKind::GroupRef(target_id) => {
                if term.properties.alignment_kind != AlignmentKind::Automatic {
                    Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired)
                } else {
                    let wrapper_align = term.properties.alignment_in_bits().max(1);
                    if wrapper_align > 64 || !cum_bits.is_multiple_of(wrapper_align) {
                        Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired)
                    } else if let Some(next_align) = lcm_usize(*req_align, wrapper_align)
                        .filter(|&a| a <= 64)
                    {
                        *req_align = next_align;
                        Self::collect_member(
                            terms,
                            term_calendars,
                            *target_id,
                            expected_bit_order,
                            step_cap,
                            depth.saturating_add(1),
                            visited,
                            steps,
                            cum_bits,
                            req_align,
                            any_step_has_facets,
                        )
                    } else {
                        Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired)
                    }
                }
            }
            TermKind::Sequence(sub_seq) => {
                if sub_seq.members.is_empty() {
                    Err(FixedBinaryIneligibilityReason::EmptySequence)
                } else if term.properties.sequence_kind != SequenceKind::Ordered {
                    Err(FixedBinaryIneligibilityReason::UnorderedSequence)
                } else if term.properties.alignment_kind != AlignmentKind::Automatic {
                    Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired)
                } else {
                    let wrapper_align = term.properties.alignment_in_bits().max(1);
                    if wrapper_align > 64 || !cum_bits.is_multiple_of(wrapper_align) {
                        Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired)
                    } else if let Some(next_align) = lcm_usize(*req_align, wrapper_align)
                        .filter(|&a| a <= 64)
                    {
                        *req_align = next_align;
                        let mut first_err = Ok(());
                        for &sub_id in &sub_seq.members {
                            if let Err(e) = Self::collect_member(
                                terms,
                                term_calendars,
                                sub_id,
                                expected_bit_order,
                                step_cap,
                                depth.saturating_add(1),
                                visited,
                                steps,
                                cum_bits,
                                req_align,
                                any_step_has_facets,
                            ) {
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
            TermKind::Choice(_) => Err(FixedBinaryIneligibilityReason::UnsupportedMemberKind),
            TermKind::Element(elem) => Self::collect_element_step(
                term,
                term_calendars.get(term.id.0 as usize).copied().flatten(),
                elem,
                expected_bit_order,
                step_cap,
                steps,
                cum_bits,
                req_align,
                any_step_has_facets,
            ),
        };
        let _ = visited.pop();
        res
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_element_step(
        term: &CompiledTerm,
        calendar_id_opt: Option<CalendarPlanId>,
        elem: &CompiledElement,
        expected_bit_order: BitOrder,
        step_cap: usize,
        steps: &mut Vec<FixedBinaryFieldStep>,
        cum_bits: &mut usize,
        req_align: &mut usize,
        any_step_has_facets: &mut bool,
    ) -> Result<(), FixedBinaryIneligibilityReason> {
        if steps.len() >= step_cap {
            return Err(FixedBinaryIneligibilityReason::StepBudgetExceeded);
        }
        let CompiledType::Simple(simple_type) = elem.type_ir else {
            return Err(FixedBinaryIneligibilityReason::UnsupportedMemberKind);
        };
        let props = &term.properties;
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
        if props.bit_order != expected_bit_order {
            return Err(FixedBinaryIneligibilityReason::BitOrderOrAlignmentMismatch);
        }
        let Ok(repeat_count) = u32::try_from(elem.min_occurs) else {
            return Err(FixedBinaryIneligibilityReason::TotalBitsOverflow);
        };

        let Some((codec, bits_per_occ, codec_min_align)) =
            Self::classify_scalar_codec(simple_type, calendar_id_opt, props)
        else {
            return Err(FixedBinaryIneligibilityReason::UnsupportedScalarCodec);
        };
        if bits_per_occ == 0 {
            return Err(FixedBinaryIneligibilityReason::UnsupportedScalarCodec);
        }

        let elem_align = props.alignment_in_bits().max(1);
        let eff_align = elem_align.max(codec_min_align);
        if eff_align > 64 || !cum_bits.is_multiple_of(eff_align) {
            return Err(FixedBinaryIneligibilityReason::BitOrderOrAlignmentMismatch);
        }
        // Each subsequent repetition must preserve alignment without inter-element fill gaps.
        if repeat_count > 1 && !bits_per_occ.is_multiple_of(eff_align) {
            return Err(FixedBinaryIneligibilityReason::BitOrderOrAlignmentMismatch);
        }
        let Some(next_align) = lcm_usize(*req_align, eff_align) else {
            return Err(FixedBinaryIneligibilityReason::BitOrderOrAlignmentMismatch);
        };
        if next_align > 64 {
            return Err(FixedBinaryIneligibilityReason::BitOrderOrAlignmentMismatch);
        }
        let Some(occ_usize) = usize::try_from(repeat_count).ok() else {
            return Err(FixedBinaryIneligibilityReason::TotalBitsOverflow);
        };
        let Some(step_bits) = bits_per_occ.checked_mul(occ_usize) else {
            return Err(FixedBinaryIneligibilityReason::TotalBitsOverflow);
        };
        let Some(new_cum) = cum_bits.checked_add(step_bits) else {
            return Err(FixedBinaryIneligibilityReason::TotalBitsOverflow);
        };

        let has_facets = props_has_validation_facets(props);
        *any_step_has_facets |= has_facets;
        *cum_bits = new_cum;
        *req_align = next_align;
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

    fn classify_scalar_codec(
        simple_type: DfdlSimpleType,
        calendar_id_opt: Option<CalendarPlanId>,
        props: &ResolvedProperties,
    ) -> Option<(FixedBinaryScalarCodec, usize, usize)> {
        let eff_rep = if simple_type == DfdlSimpleType::String {
            Representation::Text
        } else if simple_type == DfdlSimpleType::HexBinary {
            Representation::Binary
        } else {
            props.representation
        };

        // Fixed-width plain ASCII string (`encoding="ascii"`, no trim/pad/truncation/escape).
        if simple_type == DfdlSimpleType::String {
            if eff_rep != Representation::Text
                || props.encoding != EncodingKind::Ascii
                || props.encoding_prop.is_expression()
                || props.encoding_char_bits.is_some()
                || !props.encoding_error_policy_defined
                || props.text_trim_kind != TextTrimKind::None
                || props.text_pad_kind != TextPadKind::None
                || props.truncate_specified_length_string
                || props.escape_scheme.is_some()
            {
                return None;
            }
            let byte_len = match props.length_kind {
                LengthKind::Explicit => {
                    if props.length_prop.as_ref().is_some_and(|p| p.is_expression()) {
                        return None;
                    }
                    let l = props.length?;
                    match props.length_units {
                        LengthUnits::Bytes | LengthUnits::Characters => l,
                        LengthUnits::Bits => {
                            if l == 0 || !l.is_multiple_of(8) {
                                return None;
                            }
                            l / 8
                        }
                    }
                }
                LengthKind::Implicit => {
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
            if byte_len == 0 {
                return None;
            }
            let byte_len_u32 = u32::try_from(byte_len).ok()?;
            let bits = byte_len.checked_mul(8)?;
            return Some((
                FixedBinaryScalarCodec::FixedAsciiString {
                    byte_len: byte_len_u32,
                    replace_invalid: !props.encoding_error_policy_error,
                },
                bits,
                8,
            ));
        }

        if eff_rep != Representation::Binary || props.byte_order_prop.is_expression() {
            return None;
        }
        let byte_order = props.byte_order;

        // Static explicit bit length (None for Implicit).
        let explicit_bits = match props.length_kind {
            LengthKind::Implicit => None,
            LengthKind::Explicit => {
                if props.length_prop.as_ref().is_some_and(|p| p.is_expression()) {
                    return None;
                }
                let l = props.length?;
                let b = match props.length_units {
                    LengthUnits::Bits => l,
                    LengthUnits::Bytes => l.checked_mul(8)?,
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
            if props.binary_number_rep != BinaryNumberRep::Binary {
                return None;
            }
            let bits = explicit_bits.unwrap_or(implicit_bits);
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

        // Binary IEEE float / double.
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

        // Binary boolean.
        if simple_type == DfdlSimpleType::Boolean {
            let bits = explicit_bits.unwrap_or(32);
            if bits == 0 || bits > 32 {
                return None;
            }
            let validate_rep = |rep: i64| -> Option<u64> {
                if rep < 0
                    || rep > i64::from(u32::MAX)
                    || (bits < 32 && (rep as u64) >= (1u64 << bits))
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

        // Binary BCD calendar (`xs:time`/`xs:date`/`xs:dateTime` with explicit pattern & byte length).
        if matches!(
            simple_type,
            DfdlSimpleType::DateTime | DfdlSimpleType::Date | DfdlSimpleType::Time
        ) && props.binary_calendar_rep() == BinaryCalendarRep::Bcd
            && props.calendar_pattern_kind_explicit()
            && !props.calendar_pattern_str().is_none_or(str::is_empty)
            && !props.calendar_pattern_prop().is_some_and(DfdlProp::is_expression)
            && !props.calendar_time_zone_prop().is_some_and(DfdlProp::is_expression)
            && !props.calendar_language_prop().is_some_and(DfdlProp::is_expression)
        {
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

        None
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
