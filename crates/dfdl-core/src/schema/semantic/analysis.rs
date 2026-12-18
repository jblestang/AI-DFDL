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

use crate::schema::ir::{AlignmentKind, DfdlProp, LengthKind, ResolvedProperties};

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
pub struct EffectFlags(u16);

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

    /// Extracts local `EffectFlags` from a term's `ResolvedProperties`.
    ///
    /// Inspects only properties attached directly to this term (child term effects are
    /// propagated separately into `TermAnalysis::subtree_effects` during SIR lowering).
    ///
    /// # Arguments
    ///
    /// - `props`: Scoped HIR property bundle for a single schema term.
    ///
    /// # Returns
    ///
    /// Bitmask summarizing all local statements, dynamic properties, layers, and non-trivial framing.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Statements: `assert`, `discriminator`, variables)
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Delimiters & Prefix Lengths)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (`dfdlx:layer` extension)
    #[must_use]
    pub fn from_properties(props: &ResolvedProperties) -> Self {
        let mut bits = 0u16;
        // Variable scoping statements (`newVariableInstance`, `setVariable`).
        if !props.new_variable_instances_compiled.is_empty() {
            bits |= Self::HAS_NEW_VARIABLE_INSTANCE.0;
        }
        if !props.set_variables_compiled.is_empty() {
            bits |= Self::HAS_SET_VARIABLE.0;
        }
        // Check all discriminator forms (expression, compiled AST, or regex pattern) alongside asserts.
        if !props.asserts.is_empty()
            || props.discriminator.is_some()
            || props.discriminator_ast.is_some()
            || props.discriminator_regex.is_some()
        {
            bits |= Self::HAS_ASSERTS_OR_DISCRIMINATORS.0;
        }
        // Calculated value expressions for parsing (`inputValueCalc`) and unparsing (`outputValueCalc`).
        if props.input_value_calc_prop.is_some() {
            bits |= Self::HAS_INPUT_VALUE_CALC.0;
        }
        if props.output_value_calc_prop.is_some() {
            bits |= Self::HAS_OUTPUT_VALUE_CALC.0;
        }
        // Dynamic `{ ... }` XPath properties affecting parsing, unparsing, or length calculation.
        if has_dynamic_expression_props(props) {
            bits |= Self::HAS_DYNAMIC_EXPRESSION.0;
        }
        // Daffodil `dfdlx:layer` stream transformation.
        if props.layer().is_some() {
            bits |= Self::HAS_LAYER.0;
        }
        // Prefixed lengths introduce an inner prefix element ahead of content.
        if props.length_kind == LengthKind::Prefixed {
            bits |= Self::HAS_PREFIX_LENGTH.0;
        }
        // `dfdlx:repType` separates physical wire representation from logical enum/simple type.
        if props.rep_type().is_some() || props.rep_simple_type().is_some() {
            bits |= Self::HAS_REP_TYPE.0;
        }
        // Non-empty delimiters, leading/trailing skips, automatic >1-bit alignment, or escape schemes.
        if props.initiator_str().is_some_and(|s| !s.is_empty())
            || props.terminator_str().is_some_and(|s| !s.is_empty())
            || props.separator_str().is_some_and(|s| !s.is_empty())
            || props.leading_skip > 0
            || props.trailing_skip > 0
            || (props.alignment > 1 && props.alignment_kind == AlignmentKind::Automatic)
            || props.escape_scheme.is_some()
        {
            bits |= Self::HAS_CUSTOM_FRAMING.0;
        }
        // Dynamic scalar codec overrides that prevent pure static scalar decoding.
        if has_simple_dynamic_override_props(props) {
            bits |= Self::HAS_SIMPLE_DYNAMIC_OVERRIDES.0;
        }
        Self(bits)
    }
}

/// Returns `true` when `props` contains any dynamic override affecting simple value decoding.
///
/// Covers runtime-evaluated encoding/byte-order properties, unsignaled UTF widths (e.g., UTF-16
/// without explicit BOM/endianness resolved statically), dynamic boolean/exponent/calendar
/// tokens, and dynamic `dfdl:binaryFloatRep`.
///
/// # Arguments
///
/// - `props`: Scoped HIR property bundle for a schema term.
///
/// # Returns
///
/// `true` if simple scalar codec execution must inspect runtime overrides rather than relying
/// solely on static format plans.
#[inline]
#[must_use]
pub(crate) fn has_simple_dynamic_override_props(props: &ResolvedProperties) -> bool {
    props.encoding_prop.is_expression()
        || props.unsignaled_utf_bits() != 0
        || props.byte_order_prop.is_expression()
        || props
            .text_boolean_true_rep_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_boolean_false_rep_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_standard_exponent_rep_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .calendar_language_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .calendar_time_zone_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .binary_float_rep_prop()
            .is_some_and(DfdlProp::is_expression)
}

/// Returns `true` if `props` contains any dynamic `{ ... }` expression property that can
/// influence parsing, unparsing, or length measurement.
///
/// # Arguments
///
/// - `props`: Scoped HIR property bundle for a schema term.
///
/// # Returns
///
/// `true` if any representation, length, occurrence, delimiter, nil, text-number, calendar,
/// float-rep, or escape-scheme property uses a dynamic `{ ... }` DFDL expression.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Expression Syntax `{ ... }`)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expressions)
pub(crate) fn has_dynamic_expression_props(props: &ResolvedProperties) -> bool {
    // Escape scheme characters are stored as raw strings rather than `DfdlProp<_>`, so inspect
    // them via `PropertySyntax::parse` to distinguish `{ expr }` from escaped `{{` literals.
    let is_expr_str = |raw_opt: Option<&str>| -> bool {
        raw_opt.is_some_and(|s| {
            matches!(
                crate::expr::PropertySyntax::parse(s),
                crate::expr::PropertySyntax::Expression(_)
            )
        })
    };
    // Core encoding, byte order, explicit length, and occurrence count expressions.
    props.encoding_prop.is_expression()
        || props.byte_order_prop.is_expression()
        || props.length_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.occurs_count_prop.as_ref().is_some_and(DfdlProp::is_expression)
        // Framing delimiters, nil values, and output newline sequences.
        || props.initiator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.terminator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.separator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.nil_value_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.output_new_line_prop().is_some_and(DfdlProp::is_expression)
        // Text number separators, exponent markers, and boolean representations.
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
        // Calendar pattern, locale language, time zone, and binary float format expressions.
        || props.calendar_pattern_prop().is_some_and(DfdlProp::is_expression)
        || props.calendar_language_prop().is_some_and(DfdlProp::is_expression)
        || props.calendar_time_zone_prop().is_some_and(DfdlProp::is_expression)
        || props.binary_float_rep_prop().is_some_and(DfdlProp::is_expression)
        // Dynamic escape character / escape-escape character inside an attached escape scheme.
        || props.escape_scheme.as_ref().is_some_and(|es| {
            is_expr_str(es.escape_character.as_deref())
                || is_expr_str(es.escape_escape_character.as_deref())
        })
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
    constant_content_and_value_bits: Option<usize>,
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
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub const fn new(
        has_representation: bool,
        requires_representation: bool,
        has_required_zero_repr_work: bool,
        can_suspend: bool,
        presence: Presence,
        bit_length: BitLengthBounds,
        local_effects: EffectFlags,
        subtree_effects: EffectFlags,
        can_be_empty_on_unparse: bool,
        constant_content_and_value_bits: Option<usize>,
    ) -> Self {
        Self {
            has_representation,
            requires_representation,
            has_required_zero_repr_work,
            can_suspend,
            presence,
            bit_length,
            local_effects,
            subtree_effects,
            can_be_empty_on_unparse,
            constant_content_and_value_bits,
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
