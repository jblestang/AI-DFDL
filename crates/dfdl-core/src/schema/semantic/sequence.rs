//! Precomputed sequence and occurrence Semantic IR plans (`SequencePlan`, `OccurrencePlan`,
//! `FixedBinarySequencePlan`, and `separator_obligation`).
//!
//! # Purpose and Architecture Role
//!
//! This module sits in the schema semantic-lowering stage (`dfdl-core::schema::semantic`)
//! between raw compiled schema IR (`CompiledTerm`, `CompiledSequence`, `CompiledElement`,
//! `ResolvedProperties`) and the runtime/JIT execution backends (`ParserEngine`, `UnparserEngine`,
//! and `dfdl-jit`). Lowering sequence and occurrence rules once at schema-compile time ensures
//! every execution backend shares one deterministic source of truth for:
//!
//! - **Separator obligation resolution** (`separator_obligation`): normalizes the interaction
//!   of `OccurrenceReprState`, `SeparatorContext`, `dfdl:separatorSuppressionPolicy`, and
//!   `dfdl:separatorPosition` into a pure `Emit` / `Suppress` decision.
//! - **Occurrence bounds and synthesis** (`OccurrencePlan`): classifies scalar vs. array behavior,
//!   `occursCountKind`, EOF statement/nil probes, and missing-occurrence default synthesis.
//! - **Sequence member lookahead** (`SequencePlan`, `SequenceMemberPlan`): computes suffix
//!   representation presence, statement-only empty sequence exemptions, infix trailing-separator
//!   dropping, and adjacent same-QName element caps.
//! - **Fused fixed-width binary specialization** (`FixedBinarySequencePlan`): flattens pure
//!   ordered sequences of fixed-width binary scalars and fixed-length ASCII strings (including
//!   nested `GroupRef` and `Sequence` wrappers) into a contiguous bit-level execution plan, or
//!   records a structured `FixedBinaryIneligibilityReason` (`W01`–`W05`) for diagnostics.
//!
//! # Key Invariants
//!
//! - `SequencePlan::members` is always aligned 1:1 by index with `CompiledSequence::members`.
//! - `FixedBinarySequencePlan` specialization never mutates or rejects valid general schemas:
//!   ineligible sequences fall back cleanly to general DFDL execution with a typed reason.
//! - Recursive traversal across `GroupRef` chains is bounded by `MAX_COMPILE_GRAPH_DEPTH` and
//!   guarded against cycles via explicit `visited` tracking.
//! - Fixed-binary step flattening is bounded both per plan (`MAX_FIXED_BINARY_STEPS_PER_PLAN`)
//!   and schema-wide (`MAX_FIXED_BINARY_TOTAL_STEPS`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default values and unparse synthesis)
//! - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Sequence properties and separator positioning)
//! - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator suppression policy)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind` and array occurrence bounds)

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
    TextJustification, TextPadKind, TextTrimKind,
};
use crate::types::QName;

use super::analysis::TermAnalysis;
use super::calendar::CalendarPlanId;
use super::expr_plan::SuspensionPlan;
use super::framing::DelimiterKind;

/// Physical representation outcome of a single schema term occurrence.
///
/// Captures strictly the intrinsic outcome of the occurrence itself without conflating
/// surrounding sequence context (requiredness, trailing status, or complex emptiness), so
/// `separator_obligation` can combine intrinsic state with `SeparatorContext` uniformly.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Represented vs. non-represented infoset items)
/// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator suppression classification)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OccurrenceReprState {
    /// Occurrence slot is absent (omitted from infoset or beyond populated occurrence count).
    ///
    /// Eligible for separator suppression under every policy except `Never`.
    Absent,
    /// Occurrence is non-represented (`dfdl:inputValueCalc` or non-represented term).
    ///
    /// Never consumes or emits a separator regardless of `separatorSuppressionPolicy`.
    NonRepresented,
    /// Present occurrence produced zero physical content bits (for example, an empty string or
    /// an empty non-nil complex element without framing).
    RepresentedEmpty,
    /// Present occurrence produced one or more physical bits (including nil/default/delimiter framing).
    ///
    /// Always requires a separator under every `separatorSuppressionPolicy`.
    RepresentedNonEmpty,
}

/// Enclosing sequence context supplied when evaluating `separator_obligation`.
///
/// Separates positional and schema-multiplicity context (whether a slot is required, trailing,
/// or an empty non-nil complex element) from the occurrence's intrinsic `OccurrenceReprState`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Potentially trailing and required occurrences)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SeparatorContext {
    /// `true` when this occurrence slot is required by `minOccurs` or `occursCount`
    /// (positional/fixed multiplicity slots that cannot be omitted arbitrarily).
    pub is_required: bool,
    /// `true` when no subsequent occurrence or member in the sequence produces physical output,
    /// making this slot eligible for `TrailingEmpty` / `TrailingEmptyStrict` suppression.
    pub is_trailing: bool,
    /// `true` when a zero-bit occurrence is a non-nil complex element, which receives special
    /// suppression handling under `AnyEmpty` with `separatorPosition="postfix"`.
    pub is_non_nil_complex_empty: bool,
}

/// Static decision indicating whether an occurrence slot requires a sequence separator.
///
/// Returned by `separator_obligation` and consumed symmetrically by parser delimiter matching
/// and unparser separator emission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeparatorObligation {
    /// Emit (on unparse) or require (on parse) the sequence separator for this slot.
    Emit,
    /// Suppress (omit on unparse or allow absent on parse) the sequence separator for this slot.
    Suppress,
}

impl SeparatorObligation {
    /// Returns `true` when the separator must be emitted (unparse) or matched (parse) for the slot.
    ///
    /// # Returns
    ///
    /// `true` if `self` is `SeparatorObligation::Emit`, otherwise `false`.
    #[inline]
    #[must_use]
    pub const fn is_emit(self) -> bool {
        matches!(self, Self::Emit)
    }

    /// Returns `true` when the separator is suppressed for the slot.
    ///
    /// # Returns
    ///
    /// `true` if `self` is `SeparatorObligation::Suppress`, otherwise `false`.
    #[inline]
    #[must_use]
    pub const fn is_suppress(self) -> bool {
        matches!(self, Self::Suppress)
    }
}

/// Evaluates separator obligation from an occurrence's intrinsic physical outcome
/// (`OccurrenceReprState`), surrounding `SeparatorContext`, `dfdl:separatorSuppressionPolicy`,
/// and `dfdl:separatorPosition`.
///
/// # Arguments
///
/// * `state` - Intrinsic physical outcome of the occurrence (`Absent`, `NonRepresented`,
///   `RepresentedEmpty`, or `RepresentedNonEmpty`).
/// * `ctx` - Enclosing sequence context (`is_required`, `is_trailing`, `is_non_nil_complex_empty`).
/// * `policy` - Effective `dfdl:separatorSuppressionPolicy` on the enclosing sequence.
/// * `position` - Effective `dfdl:separatorPosition` (`Prefix`, `Infix`, or `Postfix`).
///
/// # Returns
///
/// `SeparatorObligation::Emit` when the separator must be present in the bitstream, or
/// `SeparatorObligation::Suppress` when the separator must be omitted/suppressed.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`separatorPosition` semantics)
/// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`separatorSuppressionPolicy` matrix)
#[inline]
#[must_use]
pub const fn separator_obligation(
    state: OccurrenceReprState,
    ctx: SeparatorContext,
    policy: SeparatorSuppressionPolicy,
    position: SeparatorPosition,
) -> SeparatorObligation {
    match (state, policy) {
        // Non-represented items (e.g., inputValueCalc) never participate in physical separators.
        (OccurrenceReprState::NonRepresented, _) => SeparatorObligation::Suppress,
        // Non-empty occurrences always need a separator; `Never` forbids suppressing any slot.
        (OccurrenceReprState::RepresentedNonEmpty, _) | (_, SeparatorSuppressionPolicy::Never) => {
            SeparatorObligation::Emit
        }
        // Absent slots suppress separators whenever any suppression policy is active.
        (
            OccurrenceReprState::Absent,
            SeparatorSuppressionPolicy::AnyEmpty
            | SeparatorSuppressionPolicy::TrailingEmpty
            | SeparatorSuppressionPolicy::TrailingEmptyStrict,
        ) => SeparatorObligation::Suppress,
        // Under `AnyEmpty`, optional empty items suppress separators, as do postfix empty
        // non-nil complex elements even when required.
        (OccurrenceReprState::RepresentedEmpty, SeparatorSuppressionPolicy::AnyEmpty) => {
            if !ctx.is_required
                || (matches!(position, SeparatorPosition::Postfix) && ctx.is_non_nil_complex_empty)
            {
                SeparatorObligation::Suppress
            } else {
                SeparatorObligation::Emit
            }
        }
        // Under `TrailingEmpty` / `TrailingEmptyStrict`, only optional trailing empty slots
        // suppress their separators; non-trailing or required slots keep them.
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

/// Classification of how the unparser synthesizes a missing required occurrence.
///
/// Determines the fallback strategy when an infoset item is missing for a required element slot
/// (`minOccurs` or `occursCount`).
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default values on unparsing)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`dfdl:useNilForDefault`)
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
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default value synthesis)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind` and array bounds)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OccurrencePlan {
    /// Declared XML Schema `minOccurs` (0-based lower occurrence bound).
    ///
    /// A value of `0` marks an optional occurrence; `>= 1` requires at least that many slots.
    pub min_occurs: usize,
    /// Declared XML Schema `maxOccurs` (`None` represents `maxOccurs="unbounded"`).
    ///
    /// Together with `min_occurs`, defines static upper bounds for array and optional loops.
    pub max_occurs: Option<usize>,
    /// DFDL `occursCountKind` strategy (`Fixed`, `Implicit`, `Parsed`, `Expression`, or `StopValue`).
    ///
    /// Governs whether occurrence count is fixed by `minOccurs`/`maxOccurs`, driven by
    /// `dfdl:occursCount`, delimited/parsed, or terminated by `dfdl:occursStopValue`.
    pub occurs_count_kind: OccursCountKind,
    /// Constant `dfdl:occursCount` when specified as a static integer literal; `None` when
    /// omitted or specified as a runtime DFDL expression.
    pub occurs_count_constant: Option<usize>,
    /// `true` when `minOccurs == 1 && maxOccurs == Some(1)` (strictly single-occurrence scalar).
    ///
    /// Scalar elements bypass array-loop overhead and ignore `Parsed`/`StopValue` modes.
    pub is_scalar: bool,
    /// `true` when `maxOccurs != Some(1)` (multiple occurrences permitted, optional array, or unbounded).
    pub is_array: bool,
    /// `true` when `occursCountKind == Parsed && !is_scalar`.
    ///
    /// Indicates the parser probes occurrences speculatively until backtrack or limit.
    pub is_parsed: bool,
    /// `true` when `occursCountKind == StopValue && !is_scalar`.
    ///
    /// Indicates array termination relies on matching a sentinel `dfdl:occursStopValue`.
    pub is_stop_value: bool,
    /// `true` for simple-type elements without `dfdl:inputValueCalc`.
    ///
    /// Distinguishes stream-backed primitives from complex containers and calculated values.
    pub is_simple_repr: bool,
    /// `true` when the element carries statements (`discriminator`, `assert`, or
    /// `newVariableInstance`) that must still be attempted when EOF is reached.
    pub has_eof_statements: bool,
    /// `true` when nillable `nilValue` includes `%ES;` or `%WSP*;`, permitting empty EOF nils.
    pub nillable_allows_empty_at_eof: bool,
    /// Classification of missing-occurrence synthesis for unparsing.
    pub default_synthesis: DefaultSynthesisKind,
    /// `dfdl:emptyElementParsePolicy` governing empty simple elements (`TreatAsEmpty` vs. `TreatAsAbsent`).
    pub empty_element_parse_policy: EmptyElementParsePolicy,
    /// `dfdl:useNilForDefault` enabling `xsi:nil="true"` synthesis on missing nillable defaults.
    pub use_nil_for_default: bool,
    /// `true` when unparsing this element can legally produce an empty infoset contribution.
    pub can_be_empty_on_unparse: bool,
}

impl OccurrencePlan {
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
    pub fn lower(
        term: &CompiledTerm,
        elem: &CompiledElement,
        can_be_empty_on_unparse: bool,
    ) -> Self {
        let props = &term.properties;
        // Classify scalar vs. array multiplicity using XSD minOccurs/maxOccurs.
        let is_scalar = elem.min_occurs == 1 && elem.max_occurs == Some(1);
        let is_array = elem.max_occurs != Some(1);
        let occurs_count_kind = props.occurs_count_kind;
        // Extract constant occursCount; dynamic expressions evaluate at runtime instead.
        let occurs_count_constant = match props.occurs_count_prop.as_ref() {
            Some(crate::schema::ir::DfdlProp::Constant(n)) => Some(*n),
            _ => None,
        };
        // Scalar elements ignore Parsed/StopValue array iteration modes.
        let is_parsed = occurs_count_kind == OccursCountKind::Parsed && !is_scalar;
        let is_stop_value = occurs_count_kind == OccursCountKind::StopValue && !is_scalar;
        // Only represented simple elements without inputValueCalc parse directly from the stream.
        let is_simple_repr = matches!(elem.type_ir, CompiledType::Simple(_))
            && props.input_value_calc_prop.is_none();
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
        // Precedence per DFDL §9.4.2: default/fixed value overrides nil default, which overrides
        // empty-complex synthesis, with simple elements lacking defaults classified as None.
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

/// Precomputed per-member plan within a `SequencePlan`.
///
/// Captures static representation flags, statement-only group exemptions, delimiter scoping hints,
/// and following-sibling name collision bounds needed by both parsing and unparsing.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Sequence delimiters and member presence)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SequenceMemberPlan {
    /// Compiled term identifier of this sequence member.
    ///
    /// Matches the corresponding entry in `CompiledSequence::members` at the same index.
    pub member_id: NodeId,
    /// `true` when this member can have a physical bitstream representation.
    ///
    /// Derived from `TermAnalysis::has_representation` (false for `inputValueCalc` and pure
    /// statement-only groups).
    pub has_representation: bool,
    /// `true` when the member is a direct non-hidden empty `xs:sequence` (reserves a separator
    /// slot under `separatorSuppressionPolicy="never"`).
    pub is_empty_non_hidden_seq: bool,
    /// `true` when the member is a direct empty `xs:sequence` or `GroupRef` chain to one.
    ///
    /// Such groups may host DFDL statements (`assert`, `setVariable`, `newVariableInstance`)
    /// without consuming or producing data bits.
    pub is_empty_statement_sequence: bool,
    /// `true` when the member or any descendant can suspend during unparsing.
    ///
    /// Derived from refined `SuspensionPlan` when available, else `TermAnalysis::can_suspend`.
    pub can_suspend: bool,
    /// `true` when the member has no physical representation on unparse (`inputValueCalc` or
    /// non-represented term that is not a bare empty statement sequence).
    pub is_non_repr_ivc: bool,
    /// `true` when a later sibling in the enclosing sequence has representation or is a non-hidden
    /// empty sequence.
    ///
    /// Feeds `SeparatorContext::is_trailing` for `TrailingEmpty` and `TrailingEmptyStrict`.
    pub has_following_rep_in_seq: bool,
    /// `true` when this member occupies a separator slot in its enclosing sequence (`has_representation`
    /// or a non-hidden empty sequence under `separatorSuppressionPolicy="never"`).
    pub group_has_sep_slot: bool,
    /// `true` when parsing an infix sequence removes the trailing separator for this final scalar
    /// member (DFDL §14.2 infix delimiter scoping for sequences with more than one member).
    pub drop_trailing_infix_sep: bool,
    /// Optional cap equal to `element.max_occurs` when a subsequent sibling in the enclosing
    /// sequence can match the same visible element QName, preventing greedy over-consumption of
    /// adjacent siblings during unparsing.
    pub sibling_name_cap: Option<usize>,
}

/// Scalar representation codec eligible for fused fixed-binary sequence execution (`Phase B`).
///
/// Each variant encodes every static DFDL representation property required to parse and unparse
/// a fixed-width leaf element directly from/to a bit/byte slice without consulting general
/// property resolution or expression evaluators at runtime.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Fixed-length text strings)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary integers and IEEE floats)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary booleans)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Binary BCD calendars)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixedBinaryScalarCodec {
    /// Two's-complement or unsigned binary integer (`bits` in `1..=64`; if signed, `bits >= 2`).
    Int {
        /// Underlying XSD integer simple type (`Byte`, `Short`, `Int`, `Long`, or unsigned variants).
        simple_type: DfdlSimpleType,
        /// `true` for signed two's complement, `false` for unsigned binary integer.
        signed: bool,
        /// Exact wire bit width (`1..=64`; `>= 2` when `signed` is `true`).
        bits: u8,
        /// Static schema byte order (`BigEndian` or `LittleEndian`).
        byte_order: ByteOrder,
    },
    /// IEEE-754 32-bit binary float (`xs:float`, `binaryFloatRep="ieee"`).
    Float32 {
        /// Static schema byte order (`BigEndian` or `LittleEndian`).
        byte_order: ByteOrder,
    },
    /// IEEE-754 64-bit binary double (`xs:double`, `binaryFloatRep="ieee"`).
    Float64 {
        /// Static schema byte order (`BigEndian` or `LittleEndian`).
        byte_order: ByteOrder,
    },
    /// Binary `xs:boolean` scalar with pre-validated wire representations.
    Bool {
        /// Wire width in bits (`1..=32`, defaults to 32 for `lengthKind="implicit"`).
        bits: u8,
        /// Static schema byte order (`BigEndian` or `LittleEndian`).
        byte_order: ByteOrder,
        /// Expected integer wire value for `true`, if specified (`None` means non-zero is `true`).
        true_rep: Option<u64>,
        /// Expected integer wire value for `false`, if specified.
        false_rep: Option<u64>,
    },
    /// Fixed-length plain or pad-char trimmed/padded ASCII string without truncation or escape scheme.
    FixedAsciiString {
        /// Exact byte length of each occurrence (`>= 1`).
        byte_len: u32,
        /// Whether non-ASCII bytes replace invalid code units (`encodingErrorPolicy="replace"`).
        replace_invalid: bool,
        /// Optional single-byte ASCII pad character (`0x00..=0x7F`) to trim on parse (`textTrimKind="padChar"`).
        trim_pad_byte: Option<u8>,
        /// Optional single-byte ASCII pad character (`0x00..=0x7F`) to fill on unparse (`textPadKind="padChar"`).
        pad_byte: Option<u8>,
        /// Justification controlling directional trimming and padding (`textStringJustification`).
        justification: TextJustification,
    },
    /// Explicit-length binary BCD calendar scalar (`xs:time`, `xs:date`, `xs:dateTime`).
    BinaryBcdCalendar {
        /// Underlying calendar simple type (`DateTime`, `Date`, or `Time`).
        simple_type: DfdlSimpleType,
        /// Exact byte length of each occurrence (`>= 1`).
        byte_len: u32,
        /// Interned `CalendarPlanId` holding compiled `BcdNumericLayout` when eligible.
        calendar_id: CalendarPlanId,
    },
}

/// Flattened, pre-validated scalar step inside a `FixedBinarySequencePlan`.
///
/// Represents one leaf element (potentially repeated `repeat_count` consecutive times without
/// inter-element alignment fill) along the contiguous bit stream of a fixed-binary sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedBinaryFieldStep {
    /// Target simple element `NodeId` in the enclosing `CompiledSchema`.
    pub term_id: NodeId,
    /// Cached infoset element QName emitted on parse and expected on unparse for each occurrence.
    pub name: QName,
    /// Pre-classified scalar codec governing wire bit decoding and encoding.
    pub codec: FixedBinaryScalarCodec,
    /// Fixed bit width of one occurrence (`>= 1`).
    pub bits_per_occ: usize,
    /// Exact constant occurrence count (`>= 1`, where `minOccurs == maxOccurs`).
    pub repeat_count: u32,
    /// `true` when XSD restriction facets or `@fixed` constraints are attached to this element.
    pub has_facets: bool,
}

/// Structured reason explaining why a `SequencePlan` declined `FixedBinarySequencePlan` specialization (`W01`–`W05`).
///
/// Recorded in `SequencePlan::fixed_binary_ineligibility` so diagnostics, tests, and JIT telemetry
/// can inspect why a sequence executes via the general interpreter rather than the fused binary loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixedBinaryIneligibilityReason {
    /// Sequence contains no members (or flattened steps sum to zero bits).
    ///
    /// Empty sequences carry no fixed-width payload to fuse.
    EmptySequence,
    /// Sequence uses `sequenceKind="unordered"`.
    ///
    /// Unordered sequences require runtime initiator/element dispatch per slot.
    UnorderedSequence,
    /// Enclosing sequence or nested wrapper carries framing, hidden flag, skips, layers, delimiters, or statements.
    ///
    /// Any of these features requires general interpreter/unparser framing hooks.
    HasFramingOrStatements,
    /// Outer sequence or nested wrapper requires manual alignment or non-trivial alignment fill (`W01`).
    ///
    /// Triggered when `alignmentKind != Automatic`, alignment exceeds 64 bits, or wrapper
    /// alignment does not divide `cum_bits`.
    WrapperAlignmentRequired,
    /// Wrapper or sequence member is an unsupported group kind (e.g., `xs:choice` or complex element).
    ///
    /// Fused plans handle only flattened simple elements inside ordered sequences/`GroupRef`s.
    UnsupportedMemberKind,
    /// Leaf element violates the fixed-binary contract (`nillable`, dynamic occurs, `default`/`fixed`, `repType`, policy, `stringAsXml`, etc.) (`W02`).
    UnsupportedElementContract,
    /// Leaf element's scalar representation is not supported by the fused fixed-binary codecs (`W02`).
    UnsupportedScalarCodec,
    /// Sequence or child bit order mismatches or alignment violates byte/bit constraints.
    ///
    /// Includes divergent `bitOrder`, unaligned `cum_bits`, non-divisible array stride, or LCM > 64.
    BitOrderOrAlignmentMismatch,
    /// Flattening hit the per-plan or schema-wide expanded step budget without aborting general compilation (`W05`).
    ///
    /// Bounds compile-time expansion against deeply nested or heavily unrolled schemas.
    StepBudgetExceeded,
    /// Bit length or occurrence count arithmetic overflowed `usize` or `u32`.
    TotalBitsOverflow,
    /// Group reference traversal exceeded `MAX_COMPILE_GRAPH_DEPTH` or encountered a cycle.
    GraphDepthOrCycle,
}

/// Fused execution plan for pure fixed-width binary sequences (including flattened pure `GroupRef`s).
///
/// Guarantees that every occurrence occupies a statically known bit offset and width, with no
/// delimiters, expressions, statements, complex sub-elements, or inter-element fill bits.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and fill constraints)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Ordered sequence groups)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedBinarySequencePlan {
    /// Required active bitstream `bitOrder` on entry and throughout the sequence.
    ///
    /// Both `MostSignificantBitFirst` and `LeastSignificantBitFirst` are supported, provided
    /// every wrapper and leaf element agrees on the same static `bitOrder`.
    pub bit_order: BitOrder,
    /// Required modulo alignment in bits at sequence entry (`1`, `8`, `16`, `32`, or `64`).
    ///
    /// Computed as the least common multiple of the outer sequence, nested wrappers, and every
    /// step's effective alignment requirement.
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
///
/// Summarizes separator configuration, member-level lookahead flags, and optional `Phase B`
/// fixed-binary specialization for runtime execution.
///
/// # Normative References
///
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups)
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`separatorPosition` and `initiatedContent`)
/// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`separatorSuppressionPolicy`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequencePlan {
    /// Ordered vs. unordered member execution kind (`dfdl:sequenceKind`).
    pub kind: SequenceKind,
    /// Static vs. dynamic separator classification.
    ///
    /// `DelimiterKind::None` when no `dfdl:separator` is declared on this sequence.
    pub separator: DelimiterKind,
    /// Positional separator rule (`prefix`, `infix`, or `postfix`).
    pub separator_position: SeparatorPosition,
    /// Separator suppression policy governing empty/absent occurrence slots.
    pub separator_policy: SeparatorSuppressionPolicy,
    /// Whether direct represented branches trigger initiator discrimination (`dfdl:initiatedContent="yes"`).
    pub initiated_content: bool,
    /// `true` when this sequence has zero members.
    ///
    /// Empty sequences act purely as statement containers (e.g., `assert` or `setVariable`).
    pub is_empty_statement_sequence: bool,
    /// Precomputed plan entries aligned 1:1 with `CompiledSequence::members`.
    pub members: Vec<SequenceMemberPlan>,
    /// Optional fused fixed-width binary sequence plan when all members qualify (`Phase B`).
    ///
    /// `Some` enables zero-overhead bit/byte-slice parsing and unparsing in runtime and JIT engines.
    pub fixed_binary: Option<FixedBinarySequencePlan>,
    /// Typed diagnostic reason when `fixed_binary` is `None` (`W02`).
    pub fixed_binary_ineligibility: Option<FixedBinaryIneligibilityReason>,
}

impl SequencePlan {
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
        // Classify sequence separator as absent, static literal, or runtime expression.
        let separator = DelimiterKind::from_prop_and_str(
            props.separator_prop.as_ref(),
            props.separator_str(),
        );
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
            let is_empty_statement_sequence = term_is_empty_statement_sequence_static(
                terms,
                member_id,
                0,
                &mut empty_visited,
            )?;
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

        // Attempt Phase B fixed-binary specialization within the remaining schema-wide budget.
        let (fixed_binary, fixed_binary_ineligibility) =
            match FixedBinarySequencePlan::try_lower_with_budget(
                terms,
                seq_term,
                seq,
                term_calendars,
                *remaining_total_budget,
            )? {
                Ok(fb) => {
                    // Deduct accepted step count so total JIT/plan expansion stays bounded.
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
fn has_empty_or_absent_delim(prop: Option<&crate::schema::ir::DfdlProp<String>>) -> bool {
    match prop {
        None => false,
        Some(crate::schema::ir::DfdlProp::Constant(s)) => !s.is_empty(),
        Some(crate::schema::ir::DfdlProp::Expression(_)) => true,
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

impl FixedBinarySequencePlan {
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

    /// Lowers a `FixedBinarySequencePlan` constrained by `remaining_total_budget`, returning either
    /// the qualified plan or the exact `FixedBinaryIneligibilityReason`.
    ///
    /// # Arguments
    ///
    /// * `terms` - Full compiled term arena for resolving nested group references and members.
    /// * `seq_term` - Enclosing sequence `CompiledTerm`.
    /// * `seq` - Enclosing `CompiledSequence`.
    /// * `term_calendars` - Per-node optional `CalendarPlanId` table indexed by `NodeId`.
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
    pub fn try_lower_with_budget(
        terms: &[CompiledTerm],
        seq_term: &CompiledTerm,
        seq: &CompiledSequence,
        term_calendars: &[Option<CalendarPlanId>],
        remaining_total_budget: usize,
    ) -> DFDLResult<Result<Self, FixedBinaryIneligibilityReason>> {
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
            return Ok(Err(FixedBinaryIneligibilityReason::UnsupportedElementContract));
        }
        // Reject framing, skips, layers, delimiters, statements, or valueCalc on the wrapper.
        if !term_has_no_framing_or_stmts(&seq_term.properties) {
            return Ok(Err(FixedBinaryIneligibilityReason::HasFramingOrStatements));
        }
        // Explicit/implicit non-automatic wrapper alignment cannot be fused without padding steps.
        if seq_term.properties.alignment_kind != AlignmentKind::Automatic {
            return Ok(Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired));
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
            return Ok(Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired));
        }
        let mut any_step_has_facets = false;
        let mut visited = Vec::new();

        // Flatten each direct sequence member recursively in schema order.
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

        // Assemble the immutable fused fixed-binary execution plan.
        Ok(Ok(Self {
            bit_order,
            required_alignment_bits: req_align,
            total_bits: cum_bits,
            any_step_has_facets,
            all_byte_aligned,
            steps,
        }))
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
                    if wrapper_align > 64 || !cum_bits.is_multiple_of(wrapper_align) {
                        Err(FixedBinaryIneligibilityReason::WrapperAlignmentRequired)
                    } else if let Some(next_align) = lcm_usize(*req_align, wrapper_align)
                        .filter(|&a| a <= 64)
                    {
                        *req_align = next_align;
                        let mut first_err = Ok(());
                        // Flatten nested sequence members left-to-right, stopping at first rejection.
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
            // Choices require runtime branch discrimination and cannot be fused.
            TermKind::Choice(_) => Err(FixedBinaryIneligibilityReason::UnsupportedMemberKind),
            // Leaf element: validate contract, classify scalar codec, and advance cumulative bits.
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
            Self::classify_scalar_codec(simple_type, calendar_id_opt, props)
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
        let Some(next_align) = lcm_usize(*req_align, eff_align) else {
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
                || !matches!(props.text_trim_kind, TextTrimKind::None | TextTrimKind::PadChar)
                || !matches!(props.text_pad_kind, TextPadKind::None | TextPadKind::PadChar)
                || props.truncate_specified_length_string
                || props.escape_scheme.is_some()
            {
                return None;
            }
            let justification = props.text_string_justification;
            // Padding with `padChar` requires an explicit left/right/center justification.
            if props.text_pad_kind == TextPadKind::PadChar
                && justification == TextJustification::None
            {
                return None;
            }
            let uses_pad_char = props.text_trim_kind == TextTrimKind::PadChar
                || props.text_pad_kind == TextPadKind::PadChar;
            // Resolve `textPadChar` to a single 7-bit ASCII byte (either raw byte entity or 1-char text).
            let resolved_pad_byte = if uses_pad_char {
                if let Some(rb) = crate::expr::properties::parse_raw_byte_entity(&props.text_pad_char)
                {
                    // Raw byte entities above 0x7F are outside 7-bit ASCII.
                    if rb > 0x7F {
                        return None;
                    }
                    Some(rb)
                } else {
                    // Decode DFDL character entities (e.g., `%SP;`, `%NUL;`) and require 1 ASCII byte.
                    let decoded =
                        crate::expr::properties::decode_dfdl_character_entities(&props.text_pad_char);
                    if decoded.len() == 1 && decoded.is_ascii() {
                        decoded.as_bytes().first().copied()
                    } else {
                        return None;
                    }
                }
            } else {
                None
            };
            // Trimming only applies when justification is non-None; padding applies whenever PadChar is set.
            let trim_pad_byte = if props.text_trim_kind == TextTrimKind::PadChar
                && justification != TextJustification::None
            {
                resolved_pad_byte
            } else {
                None
            };
            let pad_byte = if props.text_pad_kind == TextPadKind::PadChar {
                resolved_pad_byte
            } else {
                None
            };
            // Derive exact constant byte length from either Explicit length or Implicit facets.
            let byte_len = match props.length_kind {
                LengthKind::Explicit => {
                    // Dynamic length expressions are ineligible for static fused plans.
                    if props.length_prop.as_ref().is_some_and(|p| p.is_expression()) {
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
                    justification,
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
                if props.length_prop.as_ref().is_some_and(|p| p.is_expression()) {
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
            && !props.calendar_pattern_prop().is_some_and(DfdlProp::is_expression)
            && !props.calendar_time_zone_prop().is_some_and(DfdlProp::is_expression)
            && !props.calendar_language_prop().is_some_and(DfdlProp::is_expression)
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
