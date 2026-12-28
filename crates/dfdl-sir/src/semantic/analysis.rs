//! Semantic per-term analysis types (`TermAnalysis`, `Presence`, `BitLengthBounds`, `EffectFlags`).
//!
//! # Architecture Role
//!
//! Computes backend-agnostic static properties for each IR node during schema lowering so
//! `ParserEngine`, `UnparserEngine`, and `dfdl-jit` share a single source of truth. By
//! materializing representation, bit-length, side-effect, and suspension facts on
//! `SemanticTerm`, runtime engines avoid repeatedly inspecting unlowered HIR
//! `ResolvedProperties` on hot paths.
//!
//! # Key Invariants
//!
//! - **Sound Conservatism**: `Requirement` forms a three-state lattice
//!   `NotRequired < Unknown < Required`; optimizations may skip tracking only when
//!   `Requirement::NotRequired` is proven.
//! - **Representation vs. Zero-Repr Work**: A calculated `dfdl:inputValueCalc` element has
//!   `has_representation == false` yet can still require evaluation at EOF
//!   (`has_required_zero_repr_work == true`).
//! - **Bit-Width Soundness**: `BitLengthBounds` and `constant_content_and_value_bits` measure
//!   content/value bits excluding any outer `dfdl:prefixLength` header and only commit to a
//!   constant width when no padding, delimiter, OVC, or variable hook can alter it.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Representation & Absent/Missing/Nil Semantics)
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Empty Element Parse Policies)
//! - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing & Suspensions)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Content & Value Regions)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Alignment & Delimiters)
//! - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (Choice & Empty Unparsing)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values)
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Forward References & Suspension)

/// Conservative three-state analysis lattice distinguishing proven absence from uncertainty.
///
/// Only `Requirement::NotRequired` authorizes omitting runtime tracking or optimizations;
/// `Requirement::Unknown` must preserve conservative execution or reject specialized lowering.
///
/// # Lattice Ordering
///
/// Ordered monotonically as `NotRequired < Unknown < Required` under `Requirement::join`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Requirement {
    /// Statically proven unnecessary across every reachable schema context.
    NotRequired,
    /// Statically proven required by at least one reachable schema construct.
    Required,
    /// Analysis encountered unresolved paths, unparsed expressions, multi-context ambiguity,
    /// or resource bounds and cannot prove absence.
    #[default]
    Unknown,
}

impl Requirement {
    /// Returns `true` when the runtime must conservatively enable the tracked behavior
    /// (`Required` or `Unknown`).
    ///
    /// # Returns
    ///
    /// `true` for `Requirement::Required` and `Requirement::Unknown`; `false` only for
    /// `Requirement::NotRequired`.
    #[inline]
    #[must_use]
    pub const fn is_needed(self) -> bool {
        // Conservatively treat `Unknown` identically to `Required`.
        !matches!(self, Self::NotRequired)
    }

    /// Returns `true` only when the requirement is statically proven absent (`NotRequired`).
    ///
    /// # Returns
    ///
    /// `true` iff `self` is `Requirement::NotRequired`.
    #[inline]
    #[must_use]
    pub const fn is_proven_not_required(self) -> bool {
        matches!(self, Self::NotRequired)
    }

    /// Monotone join in the lattice `NotRequired < Unknown < Required`.
    ///
    /// # Arguments
    ///
    /// - `self`: Left lattice operand.
    /// - `other`: Right lattice operand.
    ///
    /// # Returns
    ///
    /// The least upper bound of `self` and `other`: `Required` if either is `Required`,
    /// else `Unknown` if either is `Unknown`, else `NotRequired`.
    #[inline]
    #[must_use]
    pub const fn join(self, other: Self) -> Self {
        match (self, other) {
            // `Required` is the top element and dominates both `Unknown` and `NotRequired`.
            (Self::Required, _) | (_, Self::Required) => Self::Required,
            // `Unknown` dominates `NotRequired` when neither branch proves `Required`.
            (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
            // Absence holds only when both combined contexts prove `NotRequired`.
            (Self::NotRequired, Self::NotRequired) => Self::NotRequired,
        }
    }
}

/// Static occurrence and calculated-value presence classification for a schema term.
///
/// Summarizes whether a term always maps to exactly one non-nil physical item, may be
/// optional/repeated/nillable, or is purely derived without wire bits.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Representation & Nil Elements)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable Elements)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays & Optional Elements)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    /// Term is required once (`minOccurs == 1 && maxOccurs == 1`), not nillable, and not
    /// calculated via `dfdl:inputValueCalc`.
    RequiredSingle,
    /// Element has variable occurrence bounds (`minOccurs != 1 || maxOccurs != 1`) or `nillable="true"`.
    VariableOrNillable,
    /// Term is evaluated from `dfdl:inputValueCalc` and has zero physical wire representation.
    Calculated,
}

/// Static content bit-length bounds inferred for a compiled term.
///
/// All quantities are expressed in **bits** (not bytes) and describe the term's content region
/// excluding any outer `dfdl:prefixLength` header.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Content Length & Framing Regions)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Properties)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitLengthBounds {
    /// Exact constant content length in bits (excluding prefix length if any).
    Exact(usize),
    /// Bounded or unbounded variable content length in bits.
    Range {
        /// Minimum possible content length in bits (inclusive).
        min: usize,
        /// Optional upper bound in bits (`None` if unbounded, e.g. unbounded arrays or delimited text).
        max: Option<usize>,
    },
}

impl BitLengthBounds {
    /// Returns the exact bit length if this bound is `BitLengthBounds::Exact`.
    ///
    /// # Returns
    ///
    /// `Some(bits)` for `Exact(bits)`, or `None` for `Range`.
    #[inline]
    #[must_use]
    pub const fn exact(&self) -> Option<usize> {
        match *self {
            Self::Exact(bits) => Some(bits),
            Self::Range { .. } => None,
        }
    }

    /// Returns the minimum content length in bits.
    ///
    /// # Returns
    ///
    /// Exact bit length for `Exact`, or `min` for `Range`.
    #[inline]
    #[must_use]
    pub const fn min_bits(&self) -> usize {
        match *self {
            Self::Exact(bits) | Self::Range { min: bits, .. } => bits,
        }
    }

    /// Returns the maximum content length in bits, or `None` if unbounded.
    ///
    /// # Returns
    ///
    /// `Some(bits)` for `Exact`, or `max` for `Range` (`None` when unbounded).
    #[inline]
    #[must_use]
    pub const fn max_bits(&self) -> Option<usize> {
        match *self {
            Self::Exact(bits) => Some(bits),
            Self::Range { max, .. } => max,
        }
    }
}

/// Bitflag summary of runtime side effects, dynamic expressions, and framing hooks.
///
/// Backends inspect `local_effects` and `subtree_effects` on `TermAnalysis` to determine
/// whether a term or entire subtree is pure fixed-layout data (eligible for direct/JIT paths)
/// or requires variable scopes, assertions, dynamic property evaluation, layers, or framing.
/// Bits `0..=10` are currently assigned; bits `11..=15` are reserved.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EffectFlags(#[doc(hidden)] pub u16);

impl EffectFlags {
    /// No runtime effects or dynamic hooks.
    pub const NONE: Self = Self(0);
    /// Term introduces one or more `dfdl:newVariableInstance` statements (bit 0).
    pub const HAS_NEW_VARIABLE_INSTANCE: Self = Self(1 << 0);
    /// Term executes one or more `dfdl:setVariable` statements (bit 1).
    pub const HAS_SET_VARIABLE: Self = Self(1 << 1);
    /// Term declares `dfdl:assert` or `dfdl:discriminator` checks (bit 2).
    pub const HAS_ASSERTS_OR_DISCRIMINATORS: Self = Self(1 << 2);
    /// Term computes its value from `dfdl:inputValueCalc` (bit 3).
    pub const HAS_INPUT_VALUE_CALC: Self = Self(1 << 3);
    /// Term serializes using `dfdl:outputValueCalc` (bit 4).
    pub const HAS_OUTPUT_VALUE_CALC: Self = Self(1 << 4);
    /// Term uses one or more dynamic XPath `{ ... }` property expressions (bit 5).
    pub const HAS_DYNAMIC_EXPRESSION: Self = Self(1 << 5);
    /// Term attaches a `dfdlx:layer` / `dfdlx:layerTransform` (bit 6).
    pub const HAS_LAYER: Self = Self(1 << 6);
    /// Term uses `dfdl:lengthKind="prefixed"` (bit 7).
    pub const HAS_PREFIX_LENGTH: Self = Self(1 << 7);
    /// Term uses `dfdlx:repType` value-to-enum mapping (bit 8).
    pub const HAS_REP_TYPE: Self = Self(1 << 8);
    /// Term uses delimiters, skips, automatic alignment `> 1` bit, or escape schemes (bit 9).
    pub const HAS_CUSTOM_FRAMING: Self = Self(1 << 9);
    /// Term declares runtime dynamic overrides for simple scalar decoding (`encoding`, `byteOrder`, etc.) (bit 10).
    pub const HAS_SIMPLE_DYNAMIC_OVERRIDES: Self = Self(1 << 10);

    /// Returns the union of two flag sets.
    ///
    /// # Arguments
    ///
    /// - `self`: First flag mask.
    /// - `other`: Second flag mask.
    ///
    /// # Returns
    ///
    /// Combined `EffectFlags` containing every bit set in either `self` or `other`.
    #[inline]
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns `true` if all bits in `other` are set in `self`.
    ///
    /// # Arguments
    ///
    /// - `self`: Superset candidate mask.
    /// - `other`: Subset flag mask to test.
    ///
    /// # Returns
    ///
    /// `true` iff `(self.0 & other.0) == other.0`.
    #[inline]
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns `true` if any bit in `other` is set in `self`.
    ///
    /// # Arguments
    ///
    /// - `self`: First flag mask.
    /// - `other`: Mask of flags to probe for overlap.
    ///
    /// # Returns
    ///
    /// `true` iff `self` and `other` share at least one active bit.
    #[inline]
    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    /// Returns `true` when no flags are set.
    ///
    /// # Returns
    ///
    /// `true` iff `self == EffectFlags::NONE`.
    #[inline]
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Returns the DFDL §12.3.2 / §13.10 implicit wire bit width for fixed-width binary simple types.
///
/// Centralizes the standard 8/16/32/64-bit table shared by lowering and unparser reservation logic
/// (`M06`). Variable-width or arbitrary-precision types (`xs:decimal`, `xs:integer`, `xs:string`,
/// `xs:hexBinary`, calendars) return `None`.
#[inline]
#[must_use]
pub const fn implicit_binary_bit_width(st: dfdl_infoset::DfdlSimpleType) -> Option<usize> {
    use dfdl_infoset::DfdlSimpleType;
    match st {
        DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => Some(8),
        DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => Some(16),
        DfdlSimpleType::Boolean
        | DfdlSimpleType::Int
        | DfdlSimpleType::UnsignedInt
        | DfdlSimpleType::Float => Some(32),
        DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong | DfdlSimpleType::Double => Some(64),
        _ => None,
    }
}

/// Compact 1-byte bitmask of static length/reservation facts stored on [`TermAnalysis`] (`M06`/`M07`).
///
/// Fits into the existing trailing alignment byte of `TermAnalysis` (`size_of == 56` unchanged).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StaticLengthFlags(u8);

impl StaticLengthFlags {
    /// No static length/value-independence flag proved.
    pub const NONE: Self = Self(0);
    /// Explicit constant length in `bits`/`bytes`, excluding text calendars and ICU `textNumberPattern`.
    pub const EXPLICIT_VALUE_INDEPENDENT_STATIC_ENC: Self = Self(1 << 0);
    /// Explicit constant length in `characters`, excluding `xs:hexBinary`, text calendars, and
    /// ICU `textNumberPattern` (value-independent iff effective runtime encoding is fixed-width).
    pub const EXPLICIT_VALUE_INDEPENDENT_IF_FIXED_CHAR_ENC: Self = Self(1 << 1);
    /// Binary simple type with a fixed implicit bit width (`implicit_binary_bit_width(st).is_some()`).
    pub const IMPLICIT_BINARY_FIXED_WIDTH: Self = Self(1 << 2);
    /// `lengthKind="implicit"` binary simple type with a fixed value-independent bit width.
    pub const IMPLICIT_VALUE_INDEPENDENT: Self = Self(1 << 3);
    /// Pure binary simple element without initiator/terminator whose bit width can be reserved
    /// directly via `SemanticTerm::fixed_binary_bit_width`.
    pub const FIXED_BINARY_RESERVABLE: Self = Self(1 << 4);

    /// Returns a flag set containing the bitwise union of `self` and `other`.
    #[inline]
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns `true` when every bit in `other` is set in `self`.
    #[inline]
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns `true` when `FIXED_BINARY_RESERVABLE` is set.
    #[inline]
    #[must_use]
    pub const fn is_fixed_binary_reservable(self) -> bool {
        self.contains(Self::FIXED_BINARY_RESERVABLE)
    }

    /// Returns the raw packed `u8` bitmask for invariant verification and diagnostics.
    #[inline]
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Computes the canonical `StaticLengthFlags` for a simple element (single source of truth
    /// shared by HIR lowering and `SemanticSchema::verify_self_invariants`).
    #[must_use]
    pub const fn compute_for_simple(
        st: dfdl_infoset::DfdlSimpleType,
        framing: &crate::semantic::framing::FramingPlan,
        has_text_number_pattern: bool,
    ) -> Self {
        use crate::types::{LengthKind, LengthUnits, Representation};
        use dfdl_infoset::DfdlSimpleType;
        let mut bits = 0u8;
        let is_binary = matches!(framing.representation, Representation::Binary);
        let is_text = matches!(framing.representation, Representation::Text);
        let is_implicit_bin_fixed = is_binary && implicit_binary_bit_width(st).is_some();
        if is_implicit_bin_fixed {
            bits |= Self::IMPLICIT_BINARY_FIXED_WIDTH.0;
        }
        let is_explicit = matches!(framing.length_kind, LengthKind::Explicit);
        let is_implicit = matches!(framing.length_kind, LengthKind::Implicit);
        let has_explicit_const = is_explicit && framing.explicit_length.is_some();
        let is_reservable = is_binary
            && framing.initiator.is_none()
            && framing.terminator.is_none()
            && (has_explicit_const || (is_implicit && is_implicit_bin_fixed));
        if is_reservable {
            bits |= Self::FIXED_BINARY_RESERVABLE.0;
        }
        let is_text_cal = is_text
            && matches!(
                st,
                DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
            );
        if has_explicit_const && !is_text_cal && !(is_text && has_text_number_pattern) {
            if matches!(framing.length_units, LengthUnits::Bits | LengthUnits::Bytes) {
                bits |= Self::EXPLICIT_VALUE_INDEPENDENT_STATIC_ENC.0;
            } else if matches!(framing.length_units, LengthUnits::Characters)
                && !matches!(st, DfdlSimpleType::HexBinary)
            {
                bits |= Self::EXPLICIT_VALUE_INDEPENDENT_IF_FIXED_CHAR_ENC.0;
            }
        }
        if is_implicit && is_implicit_bin_fixed {
            bits |= Self::IMPLICIT_VALUE_INDEPENDENT.0;
        }
        Self(bits)
    }
}

/// Precomputed semantic facts for a single `CompiledTerm`.
///
/// Computed once during `SemanticLowerer` lowering and attached to every `SemanticTerm`.
/// Provides sound static answers for representation presence, bit-length bounds, side-effect
/// propagation, unparse suspension possibility, empty-unparse legality, and fixed-width fast paths.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Representation Presence)
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Empty Element Semantics)
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing & Suspensions)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermAnalysis {
    /// Whether this term has any physical representation in the wire bitstream (§9.2, §11.3).
    pub has_representation: bool,
    /// Whether this term strictly requires reading or consuming non-empty physical representation
    /// from the bitstream (mandatory simple element, skip/delimiter framing, or all choice branches).
    pub requires_representation: bool,
    /// Whether this term contains mandatory zero-representation evaluation work (such as a required
    /// `dfdl:inputValueCalc` element) that can still fail or succeed at EOF.
    pub has_required_zero_repr_work: bool,
    /// Whether this term or its subtree may suspend during unparsing (§9.7, §17, §18.6).
    pub can_suspend: bool,
    /// Static occurrence / calculated-value presence summary.
    pub presence: Presence,
    /// Static bit-length bounds excluding the term's own prefix length header.
    pub bit_length: BitLengthBounds,
    /// Effects and dynamic hooks declared directly on this term.
    pub local_effects: EffectFlags,
    /// Union of `local_effects` across this term and all reachable descendants.
    pub subtree_effects: EffectFlags,
    /// Whether this term can legally produce zero infoset events when unparsing (§9.4.2, §15.1.3).
    pub can_be_empty_on_unparse: bool,
    /// Sound constant bit width when `contentLength == valueLength == bits` for every non-nil,
    /// non-absent occurrence without executing OVC/variables/padding/delimiters.
    #[doc(hidden)]
    pub constant_content_and_value_bits: Option<usize>,
    /// `true` when this term is an empty statement-only sequence or a `GroupRef` resolving to one (`Lot S5`).
    pub is_empty_statement_sequence: bool,
    /// Precomputed 1-byte static length/reservation bitmask (`M06`/`M07`).
    pub static_length_flags: StaticLengthFlags,
}

/// Named-field constructor bundle for [`TermAnalysis::from_parts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermAnalysisParts {
    /// Whether the term can produce physical wire representation.
    pub has_representation: bool,
    /// Whether the term always consumes/emits wire representation.
    pub requires_representation: bool,
    /// Whether the term performs required zero-representation work (e.g., IVC).
    pub has_required_zero_repr_work: bool,
    /// Whether unparsing the term may suspend.
    pub can_suspend: bool,
    /// Static occurrence/nillability presence summary.
    pub presence: Presence,
    /// Static bit-length bounds.
    pub bit_length: BitLengthBounds,
    /// Local side effects of this term alone.
    pub local_effects: EffectFlags,
    /// Aggregated side effects across the term's subtree.
    pub subtree_effects: EffectFlags,
    /// Whether the term can serialize to empty representation on unparse.
    pub can_be_empty_on_unparse: bool,
    /// Constant bit width when both `contentLength` and `valueLength` equal it.
    pub constant_content_and_value_bits: Option<usize>,
    /// `true` when this term is an empty statement-only sequence or a `GroupRef` resolving to one (`Lot S5`).
    pub is_empty_statement_sequence: bool,
    /// Precomputed 1-byte static length/reservation bitmask (`M06`/`M07`).
    pub static_length_flags: StaticLengthFlags,
}

impl TermAnalysis {
    /// Constructs a `TermAnalysis` value from precomputed lowering facts.
    ///
    /// # Arguments
    ///
    /// - `has_representation`: Whether the term can occupy any physical bits on the wire.
    /// - `requires_representation`: Whether every valid parse must consume non-empty physical bits.
    /// - `has_required_zero_repr_work`: Whether zero-bit evaluation (e.g. `inputValueCalc`) must run.
    /// - `can_suspend`: Whether unparsing this term or a descendant may emit a suspension.
    /// - `presence`: Static occurrence/calculated-value classification.
    /// - `bit_length`: Content bit-length bounds excluding any prefix length header.
    /// - `local_effects`: Effects declared directly on this term.
    /// - `subtree_effects`: Transitive union of `local_effects` over the subtree.
    /// - `can_be_empty_on_unparse`: Whether unparsing may legitimately consume zero infoset events.
    /// - `constant_content_and_value_bits`: Proven constant content/value width in bits, if any.
    ///
    /// # Returns
    ///
    /// A populated `TermAnalysis` record.
    #[must_use]
    pub const fn from_parts(parts: TermAnalysisParts) -> Self {
        Self {
            has_representation: parts.has_representation,
            requires_representation: parts.requires_representation,
            has_required_zero_repr_work: parts.has_required_zero_repr_work,
            can_suspend: parts.can_suspend,
            presence: parts.presence,
            bit_length: parts.bit_length,
            local_effects: parts.local_effects,
            subtree_effects: parts.subtree_effects,
            can_be_empty_on_unparse: parts.can_be_empty_on_unparse,
            constant_content_and_value_bits: parts.constant_content_and_value_bits,
            is_empty_statement_sequence: parts.is_empty_statement_sequence,
            static_length_flags: parts.static_length_flags,
        }
    }

    /// Returns a conservative default `TermAnalysis` for unused or cyclic slots.
    #[must_use]
    pub const fn conservative(presence: Presence) -> Self {
        Self {
            has_representation: false,
            requires_representation: false,
            has_required_zero_repr_work: false,
            can_suspend: false,
            presence,
            bit_length: BitLengthBounds::Range { min: 0, max: None },
            local_effects: EffectFlags::NONE,
            subtree_effects: EffectFlags::NONE,
            can_be_empty_on_unparse: false,
            constant_content_and_value_bits: None,
            is_empty_statement_sequence: false,
            static_length_flags: StaticLengthFlags::NONE,
        }
    }

    /// Returns `Some(bits)` only when both `dfdl:contentLength` and `dfdl:valueLength` (excluding
    /// any outer `prefixLength`) are statically proven equal to `bits` for every valid non-nil,
    /// present occurrence regardless of bitstream offset or element value.
    ///
    /// # Returns
    ///
    /// Constant bit width `Some(bits)` when safe for direct fixed-width length evaluation and JIT
    /// lowering; `None` when alignment, padding, delimiters, OVC, or variable lengths prevent
    /// guaranteeing `contentLength == valueLength == bits`.
    #[inline]
    #[must_use]
    pub const fn constant_content_and_value_bits(&self) -> Option<usize> {
        self.constant_content_and_value_bits
    }
}
