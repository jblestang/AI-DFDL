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
use alloc::vec::Vec;

use crate::types::{
    EmptyElementParsePolicy, NodeId, OccursCountKind, SeparatorPosition,
    SeparatorSuppressionPolicy, SequenceKind, TextJustification,
};
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_infoset::DfdlSimpleType;
use dfdl_types::types::QName;

use super::calendar::CalendarPlanId;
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

/// Declared XSD occurrence cardinality classification (`M05`, OGF GFD.240 §5.3.1).
///
/// Represents **declared** multiplicity only (array iff `maxOccurs > 1` or `unbounded`), with
/// zero duplicated bounds inside variants (`#[repr(u8)]`, `size_of == 1`).
/// Physical acquisition vs. validation behavior for `maxOccurs = 0` stays owned by
/// [`OccurrencePlan::occurs_count_kind`] per GFD.240 §16.1:
/// - `fixed` / `implicit`: acquire/emit 0 occurrences.
/// - `parsed`: acquire speculatively and validate bounds only when validation is enabled.
/// - `expression`: evaluate `dfdl:occursCount` and validate bounds per §16.1.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardinalityKind {
    /// `maxOccurs == Some(0)` — element is declared prohibited (never an array per §5.3.1).
    Prohibited,
    /// `minOccurs == 1 && maxOccurs == Some(1)` — strictly single required scalar.
    RequiredScalar,
    /// `minOccurs == 0 && maxOccurs == Some(1)` — optional scalar element.
    OptionalScalar,
    /// `maxOccurs == Some(n)` with `n > 1` and `minOccurs == n` — fixed-size array.
    FixedArray,
    /// `maxOccurs == Some(n)` with `n > 1` and `minOccurs < n` — bounded variable-size array.
    BoundedArray,
    /// `maxOccurs == None` (`unbounded`) — unbounded array.
    UnboundedArray,
}

impl CardinalityKind {
    /// Classifies XSD `(min_occurs, max_occurs)` bounds into a normalized cardinality variant.
    #[inline]
    #[must_use]
    pub const fn from_bounds(min_occurs: usize, max_occurs: Option<usize>) -> Self {
        match max_occurs {
            Some(0) => Self::Prohibited,
            Some(1) if min_occurs == 1 => Self::RequiredScalar,
            Some(1) => Self::OptionalScalar,
            Some(n) if min_occurs == n => Self::FixedArray,
            Some(_) => Self::BoundedArray,
            None => Self::UnboundedArray,
        }
    }

    /// Returns `true` when `maxOccurs == 0`.
    #[inline]
    #[must_use]
    pub const fn is_prohibited(self) -> bool {
        matches!(self, Self::Prohibited)
    }

    /// Returns `true` when `minOccurs == 1 && maxOccurs == Some(1)`.
    #[inline]
    #[must_use]
    pub const fn is_scalar(self) -> bool {
        matches!(self, Self::RequiredScalar)
    }

    /// Returns `true` when multiple occurrences are permitted (`maxOccurs > 1` or `unbounded`).
    #[inline]
    #[must_use]
    pub const fn is_array(self) -> bool {
        matches!(
            self,
            Self::FixedArray | Self::BoundedArray | Self::UnboundedArray
        )
    }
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
    /// Declared 1-byte cardinality classification matching `min_occurs` and `max_occurs`
    /// (GFD.240 §5.3.1; `occurs_count_kind` owns §16.1 acquisition semantics) (`M05`).
    pub cardinality: CardinalityKind,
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
    /// Returns `true` when `minOccurs == 1 && maxOccurs == Some(1)` (derived from `cardinality`).
    #[inline]
    #[must_use]
    pub const fn is_scalar(&self) -> bool {
        self.cardinality.is_scalar()
    }

    /// Returns `true` when `maxOccurs > 1` or `unbounded` (derived from `cardinality`, GFD.240 §5.3.1).
    #[inline]
    #[must_use]
    pub const fn is_array(&self) -> bool {
        self.cardinality.is_array()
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
    /// `true` when this element member declares `dfdl:floating="yes"` (GFD.240 §14.4).
    pub is_floating: bool,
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
    /// Total leaf element occurrences emitted per execution (`sum(repeat_count)`).
    pub total_occurrences: usize,
    /// `true` if any step carries XSD validation facets or `@fixed`.
    pub any_step_has_facets: bool,
    /// `true` when `bit_order` is MSB-first and every step is byte-aligned (`8/16/32/64`-bit scalars).
    pub all_byte_aligned: bool,
    /// `true` if any step has `repeat_count > 1` and requires array-bounds enforcement.
    pub has_array_steps: bool,
    /// `true` when every `BinaryBcdCalendar` step references a strict, precompiled BCD layout.
    ///
    /// Trivially `true` when the plan contains no BCD calendar steps.
    pub all_bcd_strict_compiled: bool,
    /// `true` when every `BinaryBcdCalendar` step has a compiled `bcd_layout` and fits the
    /// active unparse path (buffered aligned `<= 256` B, or `byte_len <= 8` unbuffered).
    ///
    /// Trivially `true` when the plan contains no BCD calendar steps.
    pub all_bcd_unparse_ready: bool,
    /// Ordered scalar steps flattened across any pure nested `GroupRef`/`Sequence` wrappers.
    pub steps: Vec<FixedBinaryFieldStep>,
}

/// Precomputed metadata for unordered (`sequenceKind="unordered"`) or floating-member sequences (`P2`).
///
/// Stored behind `Option<Box<...>>` on [`SequencePlan`] so ordered sequences without floating
/// members pay only a single null pointer check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnorderedSequenceMeta {
    /// Canonical schema declaration order of descendant element `QName`s (DFS, cycle-guarded).
    pub canonical_child_order: alloc::boxed::Box<[QName]>,
    /// Indices into `SequencePlan::members` for represented `dfdl:floating="yes"` elements.
    pub floating_member_indices: alloc::boxed::Box<[usize]>,
}

/// Precomputed dispatch classification for sequence parsing (`M03`, DFDL 1.0 §14.1–§14.4).
///
/// Priority order when conditions overlap:
/// 1. `Unordered` when `dfdl:sequenceKind="unordered"`.
/// 2. `EmptyStatements` when `members.is_empty()`.
/// 3. `AllFloating` when `has_floating_members` and every represented member is floating.
/// 4. `MixedFloating` when `has_floating_members` and at least one represented member is anchored.
/// 5. `Ordered` otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequenceExecutionKind {
    /// Ordered sequence with zero direct members (statement container only).
    EmptyStatements,
    /// Unordered sequence (`dfdl:sequenceKind="unordered"`).
    Unordered,
    /// Ordered sequence with floating members where every represented member is floating.
    AllFloating,
    /// Ordered sequence mixing anchored and floating represented members.
    MixedFloating,
    /// Standard ordered sequence without floating members.
    Ordered,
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
    /// Precomputed 1-byte dispatch classification eliminating runtime floating-member scans (`M03`).
    pub execution_kind: SequenceExecutionKind,
    /// Precomputed plan entries aligned 1:1 with `CompiledSequence::members`.
    pub members: Vec<SequenceMemberPlan>,
    /// Precomputed canonical element order and floating indices for unordered/floating sequences (`P2`).
    pub unordered_meta: Option<alloc::boxed::Box<UnorderedSequenceMeta>>,
    /// Optional fused fixed-width binary sequence plan when all members qualify (`Phase B`).
    ///
    /// `Some` enables zero-overhead bit/byte-slice parsing and unparsing in runtime and JIT engines.
    pub fixed_binary: Option<FixedBinarySequencePlan>,
    /// Typed diagnostic reason when `fixed_binary` is `None` (`W02`).
    pub fixed_binary_ineligibility: Option<FixedBinaryIneligibilityReason>,
}

impl SequencePlan {
    /// Returns `true` when at least one direct element member declares `dfdl:floating="yes"`
    /// (derived from `execution_kind`).
    #[inline]
    #[must_use]
    pub const fn has_floating_members(&self) -> bool {
        matches!(
            self.execution_kind,
            SequenceExecutionKind::AllFloating | SequenceExecutionKind::MixedFloating
        )
    }
}
