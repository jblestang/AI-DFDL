//! [`SemanticTerm`] struct definition and accessor methods.

extern crate alloc;

use super::{NamespaceEnvId, SemanticSchema, SemanticTermKind};
use crate::common::{CompiledEscapeScheme, PrefixLengthDescriptor, SimpleTypeFacets};
use crate::semantic::analysis::{EffectFlags, TermAnalysis};
use crate::semantic::calendar::CalendarPlan;
use crate::semantic::expr_plan::{SuspensionPlan, SuspensionPlanId, TermExprPlan, TermExprPlanId};
use crate::semantic::format::{BinaryFormatPlan, ExtendedFramingPlan, TextFormatPlan};
use crate::semantic::framing::{FramingPlan, NilPlan};
use crate::semantic::sequence::OccurrencePlan;
use crate::semantic::validation::{
    CompiledValidationPlan, StatementFlags, StatementPlan, StatementPlanId,
};
use crate::types::{LengthKind, LengthUnits, NodeId};
use dfdl_infoset::DfdlSimpleType;

/// Shared empty `StatementPlan` sentinel returned when `SemanticTerm::statement_plan_id` is `None`.
///
/// Keeps statement-free terms to `1 B` `StatementFlags` + `None` without pool entries.
pub(super) static EMPTY_STATEMENT_PLAN: StatementPlan = StatementPlan::EMPTY;
/// Shared empty `TermExprPlan` sentinel returned when `SemanticTerm::expr_plan_id` is `None`.
///
/// Avoids allocating pooled expression lookup tables on constant-property schemas.
pub(super) static EMPTY_TERM_EXPR_PLAN: TermExprPlan = TermExprPlan::EMPTY;
/// Shared constant default `SuspensionPlan` sentinel returned when `SemanticTerm::suspension_plan_id` is `None`.
///
/// Encodes `Requirement::NotRequired` for both suspension and bit-offset tracking.
pub(super) static DEFAULT_SUSPENSION_PLAN: SuspensionPlan = SuspensionPlan::DEFAULT_CONST;

/// Compiled Semantic IR representation for an individual DFDL schema term (`Element`, `Sequence`,
/// `Choice`, or `GroupRef`).
///
/// # Memory Layout & Pooling
///
/// Heavy optional payloads (`StatementPlan`, `TermExprPlan`, `SuspensionPlan`) and shared
/// framing descriptors (`EncodingKind`, `CompiledEscapeScheme`, `NilPlan`, `CalendarPlan`,
/// `TextFormatPlan`, `BinaryFormatPlan`, `CompiledStaticDelimiter`, `ExtendedFramingPlan`)
/// are stored in deduplicated pools on `SemanticSchema` and referenced via compact handles or
/// `Option<...Id>` (`None` denotes empty/default). Inline `stmt_flags` (`1 B`) lets parsers
/// and unparsers skip pool lookups altogether when no statements are present.
#[derive(Debug, Clone, PartialEq)]
pub struct SemanticTerm {
    /// Stable [`NodeId`] matching this term's slot in [`SemanticSchema`].
    pub id: NodeId,
    /// Schema element/group QName metadata (namespace, optional prefix, local name).
    pub name: dfdl_types::types::QName,
    /// Interned in-scope XML namespace environment handle (`dfdl` / XPath prefix resolution).
    pub ns_env_id: NamespaceEnvId,
    /// Static semantic facts (representation, suspension, presence, bit-length bounds, effects).
    pub analysis: TermAnalysis,
    /// DFDL §12 framing and content-boundary metadata (`Copy` descriptor with pooled IDs).
    pub framing: FramingPlan,
    /// Compact inline statement-presence flags (`1 B`) for fast-path checks without pool lookup.
    pub stmt_flags: StatementFlags,
    /// Pooled statement payload handle (`None` when equal to [`StatementPlan::EMPTY`]).
    pub statement_plan_id: Option<StatementPlanId>,
    /// Pooled expression plan handle (`None` when equal to [`TermExprPlan::EMPTY`]).
    pub expr_plan_id: Option<TermExprPlanId>,
    /// Pooled suspension metadata handle (`None` when equal to [`SuspensionPlan::DEFAULT_CONST`]).
    pub suspension_plan_id: Option<SuspensionPlanId>,
    /// Kind-specific lowered plan and structural topology aligned with the owning `TermKind`.
    pub kind: SemanticTermKind,
}

impl SemanticTerm {
    /// Returns `true` when this term is a simple or complex element.
    ///
    /// # Returns
    ///
    /// `true` for `SemanticTermKind::SimpleElement` and `SemanticTermKind::ComplexElement`;
    /// `false` for `Sequence`, `Choice`, and `GroupRef`.
    #[inline]
    #[must_use]
    pub const fn is_element(&self) -> bool {
        matches!(
            self.kind,
            SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. }
        )
    }

    /// Returns the fixed binary reservation width in bits when this term is a pure binary scalar
    /// without initiator/terminator framing (`M06`, DFDL 1.0 §12.3.2 & §18.6).
    #[inline]
    #[must_use]
    pub const fn fixed_binary_bit_width(&self) -> Option<usize> {
        if !self
            .analysis
            .static_length_flags
            .is_fixed_binary_reservable()
        {
            return None;
        }
        let Some(st) = self.simple_type() else {
            return None;
        };
        match self.framing.length_kind {
            LengthKind::Explicit => match self.framing.explicit_length {
                Some(len) => {
                    let unit_bits = match self.framing.encoding_char_bits {
                        Some(cb) => cb as usize,
                        None => self.framing.encoding_unit_bits as usize,
                    };
                    Some(match self.framing.length_units {
                        LengthUnits::Bits => len,
                        LengthUnits::Bytes => len.saturating_mul(8),
                        LengthUnits::Characters => len.saturating_mul(unit_bits),
                    })
                }
                None => None,
            },
            LengthKind::Implicit => crate::semantic::analysis::implicit_binary_bit_width(st),
            _ => None,
        }
    }

    /// Returns the [`DfdlSimpleType`] when this term is a simple element.
    ///
    /// # Returns
    ///
    /// `Some(simple_type)` for `SimpleElement`, or `None` for complex elements and model groups.
    #[inline]
    #[must_use]
    pub const fn simple_type(&self) -> Option<DfdlSimpleType> {
        match self.kind {
            SemanticTermKind::SimpleElement { simple_type, .. } => Some(simple_type),
            _ => None,
        }
    }

    /// Returns the precomputed effective `TextTrimKind` for simple elements, or
    /// `self.framing.text_trim_kind` for non-simple terms (`Lot S5`).
    #[inline]
    #[must_use]
    pub const fn effective_trim_kind(&self) -> crate::types::TextTrimKind {
        match self.kind {
            SemanticTermKind::SimpleElement {
                effective_trim_kind,
                ..
            } => effective_trim_kind,
            _ => self.framing.text_trim_kind,
        }
    }

    /// Returns the precomputed effective `TextJustification` for simple elements, or
    /// `TextJustification::Left` for non-simple terms (`Lot S5`).
    #[inline]
    #[must_use]
    pub const fn effective_justification(&self) -> crate::types::TextJustification {
        match self.kind {
            SemanticTermKind::SimpleElement {
                effective_justification,
                ..
            } => effective_justification,
            _ => crate::types::TextJustification::Left,
        }
    }

    /// Returns the child model-group [`NodeId`] when this term is a complex element.
    ///
    /// # Returns
    ///
    /// `Some(child_id)` pointing to the complex type's `Sequence` or `Choice` for
    /// `ComplexElement`, or `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Complex Types)
    #[inline]
    #[must_use]
    pub const fn complex_child_id(&self) -> Option<NodeId> {
        match self.kind {
            SemanticTermKind::ComplexElement { child_id, .. } => Some(child_id),
            _ => None,
        }
    }

    /// Returns `true` when `nillable="true"` is declared on this element (`false` for groups).
    ///
    /// # Returns
    ///
    /// `true` iff this term is an element with `is_nillable == true`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable Elements)
    #[inline]
    #[must_use]
    pub const fn is_nillable(&self) -> bool {
        match self.kind {
            SemanticTermKind::SimpleElement { is_nillable, .. }
            | SemanticTermKind::ComplexElement { is_nillable, .. } => is_nillable,
            _ => false,
        }
    }

    /// Returns the optional XSD `default` value declared on this element.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlValue)` if `xs:element/@default` was declared, or `None` for elements without
    /// a default and for non-element terms.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Default Values)
    #[inline]
    #[must_use]
    pub fn default_value(&self) -> Option<&dfdl_infoset::DfdlValue> {
        match &self.kind {
            SemanticTermKind::SimpleElement { default_value, .. }
            | SemanticTermKind::ComplexElement { default_value, .. } => default_value.as_deref(),
            _ => None,
        }
    }

    /// Returns the [`OccurrencePlan`] when this term is an element.
    ///
    /// Encapsulates lowered `minOccurs`, `maxOccurs`, `occursCountKind`, and empty/default
    /// policy flags without consulting HIR `ResolvedProperties`.
    ///
    /// # Returns
    ///
    /// `Some(&OccurrencePlan)` for simple or complex elements, or `None` for groups.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays & Optional Elements)
    #[inline]
    #[must_use]
    pub const fn occurrence(&self) -> Option<&OccurrencePlan> {
        match &self.kind {
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => Some(occurrence),
            _ => None,
        }
    }

    /// Returns the [`CompiledValidationPlan`] when this term is an element.
    ///
    /// Holds pre-lowered `@fixed` constraints, simple-type XSD facets, `stringAsXml`, and
    /// `dfdlx:repType` metadata.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledValidationPlan)` for simple or complex elements, or `None` for groups.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (XSD Facets & Constraints)
    #[inline]
    #[must_use]
    pub const fn validation(&self) -> Option<&CompiledValidationPlan> {
        match &self.kind {
            SemanticTermKind::SimpleElement { validation, .. }
            | SemanticTermKind::ComplexElement { validation, .. } => Some(validation),
            _ => None,
        }
    }

    /// Returns `minOccurs` (`0` for non-elements).
    ///
    /// # Returns
    ///
    /// Declared `xs:element/@minOccurs` count, or `0` for `Sequence`, `Choice`, and `GroupRef`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCountKind`)
    #[inline]
    #[must_use]
    pub const fn min_occurs(&self) -> usize {
        match &self.kind {
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => occurrence.min_occurs,
            _ => 0,
        }
    }

    /// Returns `maxOccurs` (`None` for unbounded or non-elements).
    ///
    /// # Returns
    ///
    /// `Some(n)` for bounded elements (`maxOccurs="n"`), or `None` for `maxOccurs="unbounded"`
    /// and non-element terms.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCountKind`)
    #[inline]
    #[must_use]
    pub const fn max_occurs(&self) -> Option<usize> {
        match &self.kind {
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => occurrence.max_occurs,
            _ => None,
        }
    }

    /// Returns the declared `xs:element/@fixed` canonical value when present.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlValue)` if the element declares a `fixed` attribute, or `None` otherwise.
    #[inline]
    #[must_use]
    pub fn fixed_value(&self) -> Option<&dfdl_infoset::DfdlValue> {
        self.validation()
            .and_then(CompiledValidationPlan::fixed_value)
    }

    /// Returns effective synthesis default value (`xs:element/@default` or `@fixed`).
    ///
    /// Used during defaulting (§9.4.3) when an element is missing or empty and requires a
    /// synthesized logical value.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlValue)` preferring `default_value` and falling back to `fixed_value`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Default Values)
    #[inline]
    #[must_use]
    pub fn effective_default_value(&self) -> Option<&dfdl_infoset::DfdlValue> {
        self.default_value().or_else(|| self.fixed_value())
    }

    /// Returns declared XSD simple-type restriction facets when present on an element term.
    ///
    /// # Returns
    ///
    /// `Some(&SimpleTypeFacets)` when validation constraints carry facet bounds, or `None`.
    #[inline]
    #[must_use]
    pub fn facets(&self) -> Option<&SimpleTypeFacets> {
        self.validation()
            .and_then(|v| v.constraints.as_deref())
            .and_then(|c| c.facets.as_deref())
    }

    /// Returns `true` if `xs:integer` carries `minExclusive="0"` (`xs:positiveInteger`).
    ///
    /// # Returns
    ///
    /// `true` when the element's facet constraints specify `minExclusive == "0"`.
    #[inline]
    #[must_use]
    pub fn is_positive_integer(&self) -> bool {
        self.validation()
            .and_then(|v| v.constraints.as_deref())
            .is_some_and(|c| c.min_exclusive() == Some("0"))
    }

    /// Returns effective fixed string length under `dfdl:lengthKind="implicit"` (§12.3).
    ///
    /// Prefers `maxLength` and falls back to `length` facet when `length_kind` is `Implicit`.
    ///
    /// # Returns
    ///
    /// `Some(len)` in characters when `lengthKind="implicit"` and a `maxLength`/`length` facet
    /// is present; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthKind="implicit"` & String Length)
    #[inline]
    #[must_use]
    pub fn implicit_string_length(&self) -> Option<usize> {
        if self.framing.length_kind == LengthKind::Implicit {
            self.facets().and_then(|f| f.max_length.or(f.length))
        } else {
            None
        }
    }

    /// Returns whether a `lengthKind="prefixed"` element has any binary prefix
    /// (`prefixLengthType`) that inherits `byteOrder` from this component.
    ///
    /// # Arguments
    ///
    /// - `schema`: Owning `SemanticSchema` used to look up `ExtendedFramingPlan`.
    ///
    /// # Returns
    ///
    /// `true` if `lengthKind` is `Prefixed` and either no `prefixLengthType` descriptor is
    /// stored or that descriptor inherits binary `byteOrder`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthKind="prefixed"`)
    #[inline]
    #[must_use]
    pub fn prefixed_inherits_byte_order(&self, schema: &SemanticSchema) -> bool {
        self.framing.length_kind == LengthKind::Prefixed
            && schema
                .term_extended_framing(self.id)
                .and_then(|e| e.prefix_length_type.as_deref())
                .is_none_or(PrefixLengthDescriptor::inherits_binary_byte_order)
    }

    /// Returns lowered text-formatting properties for this term, if non-default.
    ///
    /// # Arguments
    ///
    /// - `schema`: Owning `SemanticSchema` holding the deduplicated `text_formats` pool.
    ///
    /// # Returns
    ///
    /// `Some(&TextFormatPlan)` when non-default text formatting was interned; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Representation Properties)
    #[inline]
    #[must_use]
    pub fn text_format<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s TextFormatPlan> {
        schema.term_text_format(self.id)
    }

    /// Returns lowered binary-formatting properties for this term, if non-default.
    ///
    /// # Arguments
    ///
    /// - `schema`: Owning `SemanticSchema` holding the deduplicated `binary_formats` pool.
    ///
    /// # Returns
    ///
    /// `Some(&BinaryFormatPlan)` when non-default binary formatting was interned; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Binary Number Properties)
    #[inline]
    #[must_use]
    pub fn binary_format<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s BinaryFormatPlan> {
        schema.term_binary_format(self.id)
    }

    /// Returns lowered extended framing metadata for this term, if non-default.
    ///
    /// # Arguments
    ///
    /// - `schema`: Owning `SemanticSchema` holding the deduplicated `extended_framing` pool.
    ///
    /// # Returns
    ///
    /// `Some(&ExtendedFramingPlan)` when rare framing metadata (`prefixLengthType`, padding,
    /// fallbacks, etc.) was interned; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing Properties)
    #[inline]
    #[must_use]
    pub fn extended_framing<'s>(
        &self,
        schema: &'s SemanticSchema,
    ) -> Option<&'s ExtendedFramingPlan> {
        schema.term_extended_framing(self.id)
    }

    /// Returns `true` when `dfdl:inputValueCalc` is declared on this term.
    ///
    /// # Returns
    ///
    /// `true` iff `EffectFlags::HAS_INPUT_VALUE_CALC` is set in `self.analysis.local_effects`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
    #[inline]
    #[must_use]
    pub const fn has_ivc(&self) -> bool {
        self.analysis
            .local_effects
            .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
    }

    /// Returns `true` when `dfdl:outputValueCalc` is declared on this term.
    ///
    /// # Returns
    ///
    /// `true` iff `EffectFlags::HAS_OUTPUT_VALUE_CALC` is set in `self.analysis.local_effects`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
    #[inline]
    #[must_use]
    pub const fn has_ovc(&self) -> bool {
        self.analysis
            .local_effects
            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
    }

    /// Returns `true` when `dfdlx:repType` is active on this term.
    ///
    /// # Returns
    ///
    /// `true` iff `EffectFlags::HAS_REP_TYPE` is set in `self.analysis.local_effects`.
    #[inline]
    #[must_use]
    pub const fn has_rep_type(&self) -> bool {
        self.analysis
            .local_effects
            .contains(EffectFlags::HAS_REP_TYPE)
    }

    /// Returns lowered calendar formatting plan for this term, if present.
    ///
    /// # Arguments
    ///
    /// - `schema`: Owning `SemanticSchema` holding the deduplicated `calendars` pool.
    ///
    /// # Returns
    ///
    /// `Some(&CalendarPlan)` when calendar properties were lowered for this term; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Properties)
    #[inline]
    #[must_use]
    pub fn calendar_plan<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s CalendarPlan> {
        schema.term_calendar(self.id)
    }

    /// Returns lowered escape scheme for this term, if present.
    ///
    /// # Arguments
    ///
    /// - `schema`: Owning `SemanticSchema` holding the deduplicated `escape_schemes` pool.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledEscapeScheme)` when `dfdl:escapeSchemeRef` is active; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Define Escape Scheme)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Text Escape Schemes)
    #[inline]
    #[must_use]
    pub fn escape_scheme<'s>(
        &self,
        schema: &'s SemanticSchema,
    ) -> Option<&'s CompiledEscapeScheme> {
        schema.term_escape_scheme(self.id)
    }

    /// Returns lowered nil representation plan for this term, if present.
    ///
    /// # Arguments
    ///
    /// - `schema`: Owning `SemanticSchema` holding the deduplicated `nil_plans` pool.
    ///
    /// # Returns
    ///
    /// `Some(&NilPlan)` when the element is nillable or defines nil properties; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil Representation)
    #[inline]
    #[must_use]
    pub fn nil_plan<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s NilPlan> {
        schema.term_nil_plan(self.id)
    }

    /// Returns the effective pre-parsed pad specification (`Char` or `RawByte`) for `simple_type` (`R10`).
    #[inline]
    #[must_use]
    pub fn effective_pad_spec(
        &self,
        schema: &SemanticSchema,
        simple_type: DfdlSimpleType,
    ) -> super::super::CompiledPadSpec {
        use super::super::CompiledPadSpec;
        let tf = self.text_format(schema);
        let extras = tf.and_then(|t| t.static_extras.as_deref());
        let fallback = extras
            .and_then(|e| e.string_pad_spec)
            .or_else(|| {
                tf.map(|t| {
                    if t.text_pad_char == " " {
                        CompiledPadSpec::Char(' ')
                    } else {
                        CompiledPadSpec::parse(t.text_pad_char.as_str())
                    }
                })
            })
            .unwrap_or(CompiledPadSpec::Char(' '));
        if simple_type.is_numeric() {
            extras
                .and_then(|e| e.number_pad_spec)
                .or_else(|| {
                    tf.and_then(|t| t.text_number_pad_character.as_deref())
                        .map(CompiledPadSpec::parse)
                })
                .unwrap_or(fallback)
        } else if matches!(
            simple_type,
            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
        ) {
            let cal = self.calendar_plan(schema);
            cal.and_then(|c| c.calendar_pad_spec)
                .or_else(|| {
                    cal.and_then(|c| c.text_calendar_pad_character.as_deref())
                        .map(CompiledPadSpec::parse)
                })
                .unwrap_or(fallback)
        } else if simple_type == DfdlSimpleType::Boolean {
            extras
                .and_then(|e| e.boolean_pad_spec)
                .or_else(|| {
                    tf.and_then(|t| t.text_boolean_pad_character.as_deref())
                        .map(CompiledPadSpec::parse)
                })
                .unwrap_or(fallback)
        } else {
            fallback
        }
    }
}
