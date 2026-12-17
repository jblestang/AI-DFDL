//! Semantic per-term analysis types (`TermAnalysis`, `Presence`, `BitLengthBounds`, `EffectFlags`).
//!
//! Computes backend-agnostic static properties for each IR node during schema lowering so
//! `ParserEngine`, `UnparserEngine`, and `dfdl-jit` share a single source of truth.

use crate::schema::ir::{AlignmentKind, DfdlProp, LengthKind, ResolvedProperties};

/// Conservative three-state analysis lattice distinguishing proven absence from uncertainty.
///
/// Only [`Requirement::NotRequired`] authorizes omitting runtime tracking or optimizations;
/// [`Requirement::Unknown`] must preserve conservative execution or reject specialized lowering.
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
    #[inline]
    #[must_use]
    pub const fn is_needed(self) -> bool {
        !matches!(self, Self::NotRequired)
    }

    /// Returns `true` only when the requirement is statically proven absent (`NotRequired`).
    #[inline]
    #[must_use]
    pub const fn is_proven_not_required(self) -> bool {
        matches!(self, Self::NotRequired)
    }

    /// Monotone join in the lattice `NotRequired < Unknown < Required`.
    #[inline]
    #[must_use]
    pub const fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Required, _) | (_, Self::Required) => Self::Required,
            (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
            (Self::NotRequired, Self::NotRequired) => Self::NotRequired,
        }
    }
}

/// Static occurrence and calculated-value presence classification for a schema term.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    /// Term is required once, not nillable, and not calculated via `dfdl:inputValueCalc`.
    RequiredSingle,
    /// Element has variable occurrence bounds (`minOccurs != 1 || maxOccurs != 1`) or `nillable="true"`.
    VariableOrNillable,
    /// Term is evaluated from `dfdl:inputValueCalc` and has zero physical wire representation.
    Calculated,
}

/// Static content bit-length bounds inferred for a compiled term.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitLengthBounds {
    /// Exact constant content length in bits (excluding prefix length if any).
    Exact(usize),
    /// Bounded or unbounded variable content length in bits.
    Range {
        /// Minimum possible content length in bits.
        min: usize,
        /// Optional upper bound in bits (`None` if unbounded).
        max: Option<usize>,
    },
}

impl BitLengthBounds {
    /// Returns the exact bit length if this bound is [`BitLengthBounds::Exact`].
    #[inline]
    #[must_use]
    pub const fn exact(&self) -> Option<usize> {
        match *self {
            Self::Exact(bits) => Some(bits),
            Self::Range { .. } => None,
        }
    }

    /// Returns the minimum content length in bits.
    #[inline]
    #[must_use]
    pub const fn min_bits(&self) -> usize {
        match *self {
            Self::Exact(bits) | Self::Range { min: bits, .. } => bits,
        }
    }

    /// Returns the maximum content length in bits, or `None` if unbounded.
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EffectFlags(u16);

impl EffectFlags {
    /// No runtime effects or dynamic hooks.
    pub const NONE: Self = Self(0);
    /// Term introduces one or more `dfdl:newVariableInstance` statements.
    pub const HAS_NEW_VARIABLE_INSTANCE: Self = Self(1 << 0);
    /// Term executes one or more `dfdl:setVariable` statements.
    pub const HAS_SET_VARIABLE: Self = Self(1 << 1);
    /// Term declares `dfdl:assert` or `dfdl:discriminator` checks.
    pub const HAS_ASSERTS_OR_DISCRIMINATORS: Self = Self(1 << 2);
    /// Term computes its value from `dfdl:inputValueCalc`.
    pub const HAS_INPUT_VALUE_CALC: Self = Self(1 << 3);
    /// Term serializes using `dfdl:outputValueCalc`.
    pub const HAS_OUTPUT_VALUE_CALC: Self = Self(1 << 4);
    /// Term uses one or more dynamic XPath `{ ... }` property expressions.
    pub const HAS_DYNAMIC_EXPRESSION: Self = Self(1 << 5);
    /// Term attaches a `dfdlx:layer` / `dfdlx:layerTransform`.
    pub const HAS_LAYER: Self = Self(1 << 6);
    /// Term uses `dfdl:lengthKind="prefixed"`.
    pub const HAS_PREFIX_LENGTH: Self = Self(1 << 7);
    /// Term uses `dfdlx:repType` value-to-enum mapping.
    pub const HAS_REP_TYPE: Self = Self(1 << 8);
    /// Term uses delimiters, skips, automatic alignment > 1 bit, or escape schemes.
    pub const HAS_CUSTOM_FRAMING: Self = Self(1 << 9);
    /// Term declares runtime dynamic overrides for simple scalar decoding (`encoding`, `byteOrder`, etc.).
    pub const HAS_SIMPLE_DYNAMIC_OVERRIDES: Self = Self(1 << 10);

    /// Returns the union of two flag sets.
    #[inline]
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns `true` if all bits in `other` are set in `self`.
    #[inline]
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns `true` if any bit in `other` is set in `self`.
    #[inline]
    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    /// Returns `true` when no flags are set.
    #[inline]
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Extracts local [`EffectFlags`] from a term's [`ResolvedProperties`].
    #[must_use]
    pub fn from_properties(props: &ResolvedProperties) -> Self {
        let mut bits = 0u16;
        if !props.new_variable_instances_compiled.is_empty() {
            bits |= Self::HAS_NEW_VARIABLE_INSTANCE.0;
        }
        if !props.set_variables_compiled.is_empty() {
            bits |= Self::HAS_SET_VARIABLE.0;
        }
        if !props.asserts.is_empty()
            || props.discriminator.is_some()
            || props.discriminator_ast.is_some()
            || props.discriminator_regex.is_some()
        {
            bits |= Self::HAS_ASSERTS_OR_DISCRIMINATORS.0;
        }
        if props.input_value_calc_prop.is_some() {
            bits |= Self::HAS_INPUT_VALUE_CALC.0;
        }
        if props.output_value_calc_prop.is_some() {
            bits |= Self::HAS_OUTPUT_VALUE_CALC.0;
        }
        if has_dynamic_expression_props(props) {
            bits |= Self::HAS_DYNAMIC_EXPRESSION.0;
        }
        if props.layer().is_some() {
            bits |= Self::HAS_LAYER.0;
        }
        if props.length_kind == LengthKind::Prefixed {
            bits |= Self::HAS_PREFIX_LENGTH.0;
        }
        if props.rep_type().is_some() || props.rep_simple_type().is_some() {
            bits |= Self::HAS_REP_TYPE.0;
        }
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
        if has_simple_dynamic_override_props(props) {
            bits |= Self::HAS_SIMPLE_DYNAMIC_OVERRIDES.0;
        }
        Self(bits)
    }
}

/// Returns `true` when `props` contains any dynamic override affecting simple value decoding.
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
pub(crate) fn has_dynamic_expression_props(props: &ResolvedProperties) -> bool {
    let is_expr_str = |raw_opt: Option<&str>| -> bool {
        raw_opt.is_some_and(|s| {
            matches!(
                crate::expr::PropertySyntax::parse(s),
                crate::expr::PropertySyntax::Expression(_)
            )
        })
    };
    props.encoding_prop.is_expression()
        || props.byte_order_prop.is_expression()
        || props.length_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.occurs_count_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.initiator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.terminator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.separator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.nil_value_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.output_new_line_prop().is_some_and(DfdlProp::is_expression)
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
        || props.calendar_pattern_prop().is_some_and(DfdlProp::is_expression)
        || props.calendar_language_prop().is_some_and(DfdlProp::is_expression)
        || props.calendar_time_zone_prop().is_some_and(DfdlProp::is_expression)
        || props.binary_float_rep_prop().is_some_and(DfdlProp::is_expression)
        || props.escape_scheme.as_ref().is_some_and(|es| {
            is_expr_str(es.escape_character.as_deref())
                || is_expr_str(es.escape_escape_character.as_deref())
        })
}

/// Precomputed semantic facts for a single [`CompiledTerm`](crate::schema::ir::CompiledTerm).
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
    /// Constructs a [`TermAnalysis`] value.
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
    #[inline]
    #[must_use]
    pub const fn constant_content_and_value_bits(&self) -> Option<usize> {
        self.constant_content_and_value_bits
    }
}
