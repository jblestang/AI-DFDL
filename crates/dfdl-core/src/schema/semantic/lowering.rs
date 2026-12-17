//! Schema-IR to Semantic-IR lowering pass ([`SemanticSchema`]).
//!
//! Computes cycle-safe [`TermAnalysis`] tables, DFDL §12 [`FramingPlan`]s, precompiled
//! [`ChoicePlan`]s, normalized [`ResolvedGroupRef`] metadata, and extended
//! [`PhysicalCodecPlan`] entries for every term in a
//! [`CompiledSchema`](crate::schema::ir::CompiledSchema) via [`SemanticLowerer`].

extern crate alloc;
use alloc::vec;
use alloc::vec::Vec;

use super::analysis::{
    has_dynamic_expression_props, BitLengthBounds, EffectFlags, Presence, Requirement, TermAnalysis,
};
use super::calendar::{CalendarPlan, CalendarPlanId};
use super::choice::{ChoiceParseDispatch, ChoicePlan};
use super::codec::PhysicalCodecPlan;
use super::expr_plan::{
    lower_expr_and_suspension_plans, CompiledExprEntry, ExprId, LoweredExprPlans, RuntimeValue,
    SuspensionPlan, SuspensionPlanId, TermExprPlan, TermExprPlanId,
};
use super::format::{
    BinaryFormatPlan, BinaryFormatPlanId, ExtendedFramingId, ExtendedFramingPlan,
    PropertyIntrospectionId, PropertyIntrospectionPlan, TextFormatPlan, TextFormatPlanId,
};
use super::framing::{
    CompiledStaticDelimiter, ContentBoundary, DelimiterKind, EncodingId, EscapeSchemeId,
    FramingPlan, NilPlan, NilPlanId, StaticDelimId,
};
use super::group_ref::{resolve_group_ref, ResolvedGroupRef};
use super::sequence::{OccurrencePlan, SequencePlan};
use super::validation::{
    CompiledValidationPlan, LoweredVarStmt, StatementFlags, StatementPlan, StatementPlanId,
};
use crate::encoding::EncodingKind;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::variables::VariableMap;
use crate::expr::PropertyKeyName;
use crate::infoset::DfdlSimpleType;
use crate::limits::{MAX_COMPILE_GRAPH_DEPTH, MAX_COMPILE_SCHEMA_TERMS};
use crate::schema::ir::CompiledEscapeScheme;
use crate::schema::ir::{
    BinaryBooleanRep, BinaryCalendarRep, BinaryFloatRep, CompiledSchema, CompiledTerm, CompiledType,
    DfdlProp, LengthKind, NodeId, OccursCountKind, PrefixLengthDescriptor, ResolvedProperties,
    SequenceKind, SimpleTypeFacets, TermKind,
};
use crate::types::UnqualifiedPathStepPolicy;

static DEFAULT_UTF8_ENCODING: EncodingKind = EncodingKind::Utf8;

/// Compact index into [`SemanticSchema`]'s interned XML namespace environment table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct NamespaceEnvId(pub u32);

impl NamespaceEnvId {
    /// Empty namespace environment (`&[]`).
    pub const EMPTY: Self = Self(0);
}

/// Effect flags that disqualify O(1) constant length short-circuiting because evaluating the term
/// may read variables, suspend on OVC, trigger assertions, or invoke dynamic/layer transforms.
const DISALLOWED_CONST_LEN_EFFECTS: EffectFlags = EffectFlags::NONE
    .union(EffectFlags::HAS_NEW_VARIABLE_INSTANCE)
    .union(EffectFlags::HAS_SET_VARIABLE)
    .union(EffectFlags::HAS_ASSERTS_OR_DISCRIMINATORS)
    .union(EffectFlags::HAS_INPUT_VALUE_CALC)
    .union(EffectFlags::HAS_OUTPUT_VALUE_CALC)
    .union(EffectFlags::HAS_DYNAMIC_EXPRESSION)
    .union(EffectFlags::HAS_LAYER)
    .union(EffectFlags::HAS_REP_TYPE);

/// Schema-wide static capability bitflags enabling O(1) fast-path bypasses in parser and unparser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SchemaCapabilities(u16);

impl SchemaCapabilities {
    /// No optional schema capabilities detected.
    pub const NONE: Self = Self(0);
    /// Schema contains one or more hidden groups or hidden elements (§14.5).
    pub const HAS_HIDDEN_GROUPS: Self = Self(1 << 0);
    /// Schema contains one or more `dfdl:contentLength` / `dfdl:valueLength` calls.
    pub const HAS_LENGTH_FN_EXPRS: Self = Self(1 << 1);
    /// Schema contains dynamic `byteOrder`/`encoding` expressions or unsignaled UTF-16/UTF-32.
    pub const HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF: Self = Self(1 << 2);

    /// Returns `true` when at least one term in the schema belongs to a hidden group.
    #[inline]
    #[must_use]
    pub const fn has_hidden_groups(self) -> bool {
        (self.0 & Self::HAS_HIDDEN_GROUPS.0) != 0
    }

    /// Returns `true` when at least one expression calls `dfdl:valueLength` or `dfdl:contentLength`.
    #[inline]
    #[must_use]
    pub const fn has_length_fn_exprs(self) -> bool {
        (self.0 & Self::HAS_LENGTH_FN_EXPRS.0) != 0
    }

    /// Returns `true` when any term declares dynamic `byteOrder`/`encoding` or unsignaled UTF.
    #[inline]
    #[must_use]
    pub const fn has_dynamic_bo_enc_or_unsignaled_utf(self) -> bool {
        (self.0 & Self::HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF.0) != 0
    }

    /// Constructs [`SchemaCapabilities`] from individual boolean flags.
    #[must_use]
    pub const fn from_flags(
        has_hidden_groups: bool,
        has_length_fn_exprs: bool,
        has_dynamic_bo_enc_or_unsignaled_utf: bool,
    ) -> Self {
        let mut bits = 0u16;
        if has_hidden_groups {
            bits |= Self::HAS_HIDDEN_GROUPS.0;
        }
        if has_length_fn_exprs {
            bits |= Self::HAS_LENGTH_FN_EXPRS.0;
        }
        if has_dynamic_bo_enc_or_unsignaled_utf {
            bits |= Self::HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF.0;
        }
        Self(bits)
    }
}

/// Global runtime tunables carried on [`SemanticSchema`] independently of HIR.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeTunables {
    /// Inverse of `allowSignedIntegerLength1Bit` (`true` rejects 1-bit signed binary ints).
    pub disallow_signed_integer_length_1bit: bool,
    /// `maxOccursBounds` tunable (`None` means unlimited).
    pub max_occurs_bounds: Option<usize>,
    /// Policy for resolving unqualified path steps in expressions (§18.4).
    pub unqualified_path_step_policy: UnqualifiedPathStepPolicy,
    /// `maxHexBinaryLengthInBytes` tunable (`None` means unlimited).
    pub max_hex_binary_length_in_bytes: Option<usize>,
    /// `maxSkipLengthInBytes` tunable.
    pub max_skip_length_in_bytes: usize,
    /// Inverse of `allowExpressionResultCoercion`.
    pub disallow_expression_result_coercion: bool,
}

impl Default for RuntimeTunables {
    fn default() -> Self {
        Self {
            disallow_signed_integer_length_1bit: false,
            max_occurs_bounds: None,
            unqualified_path_step_policy: UnqualifiedPathStepPolicy::NoNamespace,
            max_hex_binary_length_in_bytes: None,
            max_skip_length_in_bytes: crate::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            disallow_expression_result_coercion: false,
        }
    }
}

impl AsRef<SemanticSchema> for SemanticSchema {
    #[inline]
    fn as_ref(&self) -> &Self {
        self
    }
}

/// Kind-specific precomputed Semantic IR plan and structural topology for a single schema term.
#[derive(Debug, Clone, PartialEq)]
pub enum SemanticTermKind {
    /// Simple-typed `xs:element` with precomputed physical codec, occurrence, and validation plans.
    SimpleElement {
        /// Logical XSD simple type.
        simple_type: DfdlSimpleType,
        /// Whether `nillable="true"` is declared on the element.
        is_nillable: bool,
        /// Optional XSD `default` value.
        default_value: Option<alloc::boxed::Box<crate::infoset::DfdlValue>>,
        /// Physical wire codec plan.
        codec: PhysicalCodecPlan,
        /// Occurrence / defaulting / representation state plan.
        occurrence: OccurrencePlan,
        /// Logical XSD validation and `dfdlx:repType` mapping summary.
        validation: CompiledValidationPlan,
    },
    /// Complex-typed `xs:element` with its model group child [`NodeId`] and occurrence/validation plans.
    ComplexElement {
        /// Target model-group term [`NodeId`] inside this complex element.
        child_id: NodeId,
        /// Whether `nillable="true"` is declared on the element.
        is_nillable: bool,
        /// Optional XSD `default` value.
        default_value: Option<alloc::boxed::Box<crate::infoset::DfdlValue>>,
        /// Occurrence / defaulting / representation state plan.
        occurrence: OccurrencePlan,
        /// Logical XSD validation summary.
        validation: CompiledValidationPlan,
    },
    /// `xs:sequence` group plan.
    Sequence(SequencePlan),
    /// `xs:choice` group plan.
    Choice(ChoicePlan),
    /// Normalized `xs:group` reference plan.
    GroupRef(ResolvedGroupRef),
}

static EMPTY_STATEMENT_PLAN: StatementPlan = StatementPlan::EMPTY;
static EMPTY_TERM_EXPR_PLAN: TermExprPlan = TermExprPlan::EMPTY;
static DEFAULT_SUSPENSION_PLAN: SuspensionPlan = SuspensionPlan::DEFAULT_CONST;

/// Compiled Semantic IR representation for an individual DFDL schema term (`Element`, `Sequence`,
/// `Choice`, or `GroupRef`).
#[derive(Debug, Clone, PartialEq)]
pub struct SemanticTerm {
    /// Stable [`NodeId`] matching this term's slot in [`SemanticSchema`].
    pub id: NodeId,
    /// Schema element/group QName metadata.
    pub name: crate::types::QName,
    /// Interned in-scope XML namespace environment handle (`dfdl` / XPath prefix resolution).
    pub ns_env_id: NamespaceEnvId,
    /// Static semantic facts (representation, suspension, presence, bit-length bounds, effects).
    pub analysis: TermAnalysis,
    /// DFDL §12 framing and content-boundary metadata.
    pub framing: FramingPlan,
    /// Compact inline statement-presence flags (`1 B`) for fast-path checks without pool lookup.
    pub stmt_flags: StatementFlags,
    /// Pooled statement payload handle (`None` when equal to [`StatementPlan::EMPTY`]).
    pub statement_plan_id: Option<StatementPlanId>,
    /// Pooled expression plan handle (`None` when equal to [`TermExprPlan::EMPTY`]).
    pub expr_plan_id: Option<TermExprPlanId>,
    /// Pooled suspension metadata handle (`None` when equal to [`SuspensionPlan::DEFAULT_CONST`]).
    pub suspension_plan_id: Option<SuspensionPlanId>,
    /// Kind-specific lowered plan and structural topology aligned with the owning [`TermKind`].
    pub kind: SemanticTermKind,
}

impl SemanticTerm {
    /// Returns `true` when this term is a simple or complex element.
    #[inline]
    #[must_use]
    pub const fn is_element(&self) -> bool {
        matches!(
            self.kind,
            SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. }
        )
    }

    /// Returns the [`DfdlSimpleType`] when this term is a simple element.
    #[inline]
    #[must_use]
    pub const fn simple_type(&self) -> Option<DfdlSimpleType> {
        match self.kind {
            SemanticTermKind::SimpleElement { simple_type, .. } => Some(simple_type),
            _ => None,
        }
    }

    /// Returns the child model-group [`NodeId`] when this term is a complex element.
    #[inline]
    #[must_use]
    pub const fn complex_child_id(&self) -> Option<NodeId> {
        match self.kind {
            SemanticTermKind::ComplexElement { child_id, .. } => Some(child_id),
            _ => None,
        }
    }

    /// Returns `true` when `nillable="true"` is declared on this element (`false` for groups).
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
    #[inline]
    #[must_use]
    pub fn default_value(&self) -> Option<&crate::infoset::DfdlValue> {
        match &self.kind {
            SemanticTermKind::SimpleElement { default_value, .. }
            | SemanticTermKind::ComplexElement { default_value, .. } => default_value.as_deref(),
            _ => None,
        }
    }

    /// Returns the [`OccurrencePlan`] when this term is an element.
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
    #[inline]
    #[must_use]
    pub fn fixed_value(&self) -> Option<&crate::infoset::DfdlValue> {
        self.validation()
            .and_then(CompiledValidationPlan::fixed_value)
    }

    /// Returns effective synthesis default value (`xs:element/@default` or `@fixed`).
    #[inline]
    #[must_use]
    pub fn effective_default_value(&self) -> Option<&crate::infoset::DfdlValue> {
        self.default_value().or_else(|| self.fixed_value())
    }

    /// Returns declared XSD simple-type restriction facets when present on an element term.
    #[inline]
    #[must_use]
    pub fn facets(&self) -> Option<&SimpleTypeFacets> {
        self.validation()
            .and_then(|v| v.constraints.as_deref())
            .and_then(|c| c.facets.as_deref())
    }

    /// Returns `true` if `xs:integer` carries `minExclusive="0"` (`xs:positiveInteger`).
    #[inline]
    #[must_use]
    pub fn is_positive_integer(&self) -> bool {
        self.validation()
            .and_then(|v| v.constraints.as_deref())
            .is_some_and(|c| c.min_exclusive() == Some("0"))
    }

    /// Returns effective fixed string length under `dfdl:lengthKind="implicit"` (§12.3.3).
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
    #[inline]
    #[must_use]
    pub fn text_format<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s TextFormatPlan> {
        schema.term_text_format(self.id)
    }

    /// Returns lowered binary-formatting properties for this term, if non-default.
    #[inline]
    #[must_use]
    pub fn binary_format<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s BinaryFormatPlan> {
        schema.term_binary_format(self.id)
    }

    /// Returns lowered extended framing metadata for this term, if non-default.
    #[inline]
    #[must_use]
    pub fn extended_framing<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s ExtendedFramingPlan> {
        schema.term_extended_framing(self.id)
    }

    /// Returns `true` when `dfdl:inputValueCalc` is declared on this term.
    #[inline]
    #[must_use]
    pub const fn has_ivc(&self) -> bool {
        self.analysis
            .local_effects
            .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
    }

    /// Returns `true` when `dfdl:outputValueCalc` is declared on this term.
    #[inline]
    #[must_use]
    pub const fn has_ovc(&self) -> bool {
        self.analysis
            .local_effects
            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
    }

    /// Returns `true` when `dfdlx:repType` is active on this term.
    #[inline]
    #[must_use]
    pub const fn has_rep_type(&self) -> bool {
        self.analysis.local_effects.contains(EffectFlags::HAS_REP_TYPE)
    }

    /// Returns lowered calendar formatting plan for this term, if present.
    #[inline]
    #[must_use]
    pub fn calendar_plan<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s CalendarPlan> {
        schema.term_calendar(self.id)
    }

    /// Returns lowered escape scheme for this term, if present.
    #[inline]
    #[must_use]
    pub fn escape_scheme<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s CompiledEscapeScheme> {
        schema.term_escape_scheme(self.id)
    }

    /// Returns lowered nil representation plan for this term, if present.
    #[inline]
    #[must_use]
    pub fn nil_plan<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s NilPlan> {
        schema.term_nil_plan(self.id)
    }
}

/// Precomputed Semantic IR terms, expression inventory, global context, and deduplicated format pools aligned by `NodeId` slot.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SemanticSchema {
    root_element_id: NodeId,
    terms: Vec<Option<SemanticTerm>>,
    expr_inventory: Vec<CompiledExprEntry>,
    unparsed_start_bits_req: Requirement,
    variable_map: VariableMap,
    has_runtime_variables: bool,
    tunables: RuntimeTunables,
    warnings: Vec<alloc::string::String>,
    source_name: Option<alloc::string::String>,
    /// Deduplicated character encoding pool indexed by [`FramingPlan::encoding_id`].
    encodings: Vec<EncodingKind>,
    /// Deduplicated escape scheme pool indexed by [`FramingPlan::escape_scheme_id`].
    escape_schemes: Vec<CompiledEscapeScheme>,
    /// Deduplicated nil representation plan pool indexed by [`FramingPlan::nil_plan_id`].
    nil_plans: Vec<NilPlan>,
    /// Deduplicated lowered calendar plans indexed by [`CalendarPlanId`].
    calendars: Vec<CalendarPlan>,
    /// Deduplicated text formatting plans indexed by [`FramingPlan::text_format_id`].
    text_formats: Vec<TextFormatPlan>,
    /// Deduplicated binary formatting plans indexed by [`FramingPlan::binary_format_id`].
    binary_formats: Vec<BinaryFormatPlan>,
    /// Deduplicated precompiled static delimiter specifications indexed by [`StaticDelimId`].
    static_delims: Vec<CompiledStaticDelimiter>,
    /// Deduplicated rare operational framing plans indexed by [`FramingPlan::extended_framing_id`].
    extended_framing: Vec<ExtendedFramingPlan>,
    /// Deduplicated cold `dfdl:property()` introspection pool indexed by `term_introspection_ids`.
    property_introspection: Vec<PropertyIntrospectionPlan>,
    /// Per-`NodeId` cold introspection handle (kept off [`SemanticTerm`] to minimize hot-path footprint).
    term_introspection_ids: Vec<Option<PropertyIntrospectionId>>,
    /// Pooled per-term statement payloads indexed by [`SemanticTerm::statement_plan_id`].
    statement_plans: Vec<StatementPlan>,
    /// Pooled per-term expression plans indexed by [`SemanticTerm::expr_plan_id`].
    expr_plans: Vec<TermExprPlan>,
    /// Pooled per-term suspension plans indexed by [`SemanticTerm::suspension_plan_id`].
    suspension_plans: Vec<SuspensionPlan>,
    /// Schema-wide static capabilities enabling O(1) runtime fast-path bypasses.
    capabilities: SchemaCapabilities,
    /// Deduplicated in-scope XML namespace environment pool indexed by [`SemanticTerm::ns_env_id`].
    namespace_envs: Vec<Vec<(alloc::string::String, alloc::string::String)>>,
    /// Per-property namespace binding overrides (only populated when imported/merged formats differ).
    prop_ns_overrides: Vec<(NodeId, PropertyKeyName, NamespaceEnvId)>,
}

/// Interns `item` into `pool`, returning an existing or newly pushed `Id` wrapped via `wrap`.
fn intern_u16_pool<T: PartialEq, Id>(
    pool: &mut Vec<T>,
    item: T,
    wrap: fn(u16) -> Id,
    overflow_msg: &'static str,
) -> DFDLResult<Id> {
    if let Some(pos) = pool.iter().position(|existing| existing == &item) {
        return u16::try_from(pos)
            .map(wrap)
            .map_err(|_| DFDLError::new_static(DFDLErrorKind::ImplementationLimit, overflow_msg));
    }
    let idx = u16::try_from(pool.len())
        .map_err(|_| DFDLError::new_static(DFDLErrorKind::ImplementationLimit, overflow_msg))?;
    pool.push(item);
    Ok(wrap(idx))
}

/// Recursively returns `true` when `ast` invokes `dfdl:valueLength` or `dfdl:contentLength`.
fn expr_ast_uses_length_fn(ast: &crate::expr::ast::ExprAst) -> bool {
    use crate::expr::ast::ExprAst;
    match ast {
        ExprAst::Literal(_) | ExprAst::Variable(_) => false,
        ExprAst::Path(path) => path.steps().iter().any(|step| {
            step.predicate_ast
                .as_ref()
                .is_some_and(|pred| expr_ast_uses_length_fn(pred))
                || step
                    .predicate_expr
                    .as_deref()
                    .is_some_and(|raw| raw.contains("valueLength") || raw.contains("contentLength"))
        }),
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            expr_ast_uses_length_fn(cond)
                || expr_ast_uses_length_fn(then_expr)
                || expr_ast_uses_length_fn(else_expr)
        }
        ExprAst::Unary { expr, .. } => expr_ast_uses_length_fn(expr),
        ExprAst::Binary { left, right, .. } => {
            expr_ast_uses_length_fn(left) || expr_ast_uses_length_fn(right)
        }
        ExprAst::FnCall { name, args } => {
            matches!(name.local_name.as_str(), "valueLength" | "contentLength")
                || args.iter().any(expr_ast_uses_length_fn)
        }
    }
}

/// Recursively returns `true` if `ast` (or any path predicate inside it) references `$var`.
fn expr_ast_references_variable(ast: &crate::expr::ast::ExprAst) -> bool {
    use crate::expr::ast::ExprAst;
    match ast {
        ExprAst::Literal(_) => false,
        ExprAst::Variable(_) => true,
        ExprAst::Path(path) => path.steps().iter().any(|step| {
            step.predicate_ast
                .as_ref()
                .is_some_and(|pred| expr_ast_references_variable(pred))
                || step
                    .predicate_expr
                    .as_deref()
                    .is_some_and(|raw| raw.contains('$'))
        }),
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            expr_ast_references_variable(cond)
                || expr_ast_references_variable(then_expr)
                || expr_ast_references_variable(else_expr)
        }
        ExprAst::Unary { expr, .. } => expr_ast_references_variable(expr),
        ExprAst::Binary { left, right, .. } => {
            expr_ast_references_variable(left) || expr_ast_references_variable(right)
        }
        ExprAst::FnCall { args, .. } => args.iter().any(expr_ast_references_variable),
    }
}

impl SemanticSchema {
    /// Test-only helper lowering a slice of compiled IR terms with an empty variable map
    /// and default root element `NodeId(0)`.
    #[cfg(test)]
    #[must_use]
    #[allow(clippy::unwrap_used)]
    pub(crate) fn lower(terms: &[CompiledTerm]) -> Self {
        Self::lower_with_context(NodeId(0), terms, &VariableMap::new())
    }

    /// Test-only helper lowering compiled IR terms with root and [`VariableMap`] context.
    #[cfg(test)]
    #[must_use]
    #[allow(clippy::unwrap_used)]
    pub(crate) fn lower_with_context(
        root_element_id: NodeId,
        terms: &[CompiledTerm],
        variable_map: &VariableMap,
    ) -> Self {
        Self::try_lower_with_context(
            root_element_id,
            terms,
            variable_map,
            UnqualifiedPathStepPolicy::NoNamespace,
        )
        .unwrap()
    }

    /// Fallible, bounded Semantic-IR lowering pass converting compiled IR terms into [`SemanticSchema`].
    pub(crate) fn try_lower_with_context(
        root_element_id: NodeId,
        terms: &[CompiledTerm],
        variable_map: &VariableMap,
        unqualified_path_step_policy: UnqualifiedPathStepPolicy,
    ) -> DFDLResult<Self> {
        let max_id = terms.iter().map(|t| t.id.0 as usize).max().unwrap_or(0);
        let slot_len = if terms.is_empty() {
            0
        } else {
            max_id.saturating_add(1)
        };
        if terms.len() > MAX_COMPILE_SCHEMA_TERMS || slot_len > MAX_COMPILE_SCHEMA_TERMS {
            return Err(DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Implementation Limit Exceeded: compiled schema term count exceeded MAX_COMPILE_SCHEMA_TERMS",
            ));
        }

        let mut codecs: Vec<Option<PhysicalCodecPlan>> = vec![None; slot_len];
        for term in terms {
            if let (Some(len), Some(DfdlProp::Constant(prop_len))) =
                (term.properties.length, term.properties.length_prop.as_ref())
            {
                if len != *prop_len {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Internal HIR invariant error: conflicting constant length and length_prop",
                    ));
                }
            }
        }
        let mut framings: Vec<Option<FramingPlan>> = vec![None; slot_len];
        let mut validations: Vec<Option<CompiledValidationPlan>> = vec![None; slot_len];
        let mut statements: Vec<Option<StatementPlan>> = vec![None; slot_len];
        let mut local_effects: Vec<EffectFlags> = vec![EffectFlags::NONE; slot_len];

        for term in terms {
            let slot = term.id.0 as usize;
            if let Some(slot_eff) = local_effects.get_mut(slot) {
                *slot_eff = EffectFlags::from_properties(&term.properties);
            }
            if let Some(framing_slot) = framings.get_mut(slot) {
                *framing_slot = Some(FramingPlan::from_term(term));
            }
            if let Some(stmt_slot) = statements.get_mut(slot) {
                *stmt_slot = Some(StatementPlan::from_term(term));
            }
            if let TermKind::Element(ref elem) = term.kind {
                if let Some(val_slot) = validations.get_mut(slot) {
                    *val_slot = Some(CompiledValidationPlan::from_term(term));
                }
                if let CompiledType::Simple(st) = elem.type_ir {
                    if let Some(codec_slot) = codecs.get_mut(slot) {
                        *codec_slot = Some(PhysicalCodecPlan::from_simple_type(st, &term.properties));
                    }
                }
            }
        }

        let mut group_refs: Vec<Option<ResolvedGroupRef>> = vec![None; slot_len];
        for term in terms {
            if let TermKind::GroupRef(target_id) = term.kind {
                let slot = term.id.0 as usize;
                if let Some(gref_slot) = group_refs.get_mut(slot) {
                    *gref_slot = Some(resolve_group_ref(
                        terms,
                        &framings,
                        &local_effects,
                        term.id,
                        target_id,
                    ));
                }
            }
        }

        let mut can_be_empty: Vec<bool> = vec![false; slot_len];
        let mut can_be_empty_done: Vec<bool> = vec![false; slot_len];
        let mut skippable: Vec<bool> = vec![false; slot_len];
        let mut skippable_done: Vec<bool> = vec![false; slot_len];
        let mut visited: Vec<NodeId> = Vec::new();
        for term in terms {
            let slot = term.id.0 as usize;
            if !can_be_empty_done.get(slot).copied().unwrap_or(false) {
                let _ = compute_can_be_empty(
                    terms,
                    term.id,
                    0,
                    &mut visited,
                    &mut can_be_empty_done,
                    &mut can_be_empty,
                )?;
            }
            if !skippable_done.get(slot).copied().unwrap_or(false) {
                let _ = compute_skippable_for_choice_match(
                    terms,
                    term.id,
                    0,
                    &mut visited,
                    &mut skippable_done,
                    &mut skippable,
                )?;
            }
        }

        let mut choices: Vec<Option<ChoicePlan>> = vec![None; slot_len];
        for term in terms {
            if let TermKind::Choice(ref ch) = term.kind {
                let slot = term.id.0 as usize;
                if let Some(choice_slot) = choices.get_mut(slot) {
                    *choice_slot = Some(ChoicePlan::lower(
                        terms,
                        term,
                        ch,
                        &can_be_empty,
                        &skippable,
                    ));
                }
            }
        }

        let default_analysis = TermAnalysis::new(
            false,
            false,
            false,
            false,
            Presence::RequiredSingle,
            BitLengthBounds::Range { min: 0, max: None },
            EffectFlags::NONE,
            EffectFlags::NONE,
            false,
            None,
        );
        let mut analyses: Vec<TermAnalysis> = vec![default_analysis; slot_len];
        let mut computed: Vec<bool> = vec![false; slot_len];
        let mut visiting: Vec<bool> = vec![false; slot_len];

        for term in terms {
            lower_term_recursive(
                terms,
                term.id,
                0,
                &codecs,
                &framings,
                &local_effects,
                &can_be_empty,
                &mut visiting,
                &mut computed,
                &mut analyses,
            )?;
        }

        let LoweredExprPlans {
            expr_plans,
            suspensions,
            expr_inventory,
            unparsed_start_bits_req,
        } = lower_expr_and_suspension_plans(
            root_element_id,
            terms,
            variable_map,
            unqualified_path_step_policy,
            slot_len,
        )?;

        for entry in &expr_inventory {
            if let Some(Some(sp)) = statements.get_mut(entry.owner.0 as usize) {
                match entry.origin {
                    super::expr_plan::ExprOrigin::Discriminator => {
                        sp.discriminator_expr = Some(entry.id);
                    }
                    super::expr_plan::ExprOrigin::Assert(_) => {
                        sp.assert_exprs.push(entry.id);
                    }
                    _ => {}
                }
            }
        }

        let mut calendars: Vec<CalendarPlan> = Vec::new();
        let mut term_calendars: Vec<Option<CalendarPlanId>> = vec![None; slot_len];
        for term in terms {
            let elem_simple_type = match term.kind {
                TermKind::Element(ref elem) => match elem.type_ir {
                    CompiledType::Simple(st) => Some(st),
                    CompiledType::Complex(_) => None,
                },
                _ => None,
            };
            if let Some(plan) = CalendarPlan::from_props_any(elem_simple_type, &term.properties) {
                let cal_id = intern_u16_pool(
                    &mut calendars,
                    plan,
                    CalendarPlanId,
                    "Implementation Limit Exceeded: calendar pool index overflow",
                )?;
                if let Some(slot_ref) = term_calendars.get_mut(term.id.0 as usize) {
                    *slot_ref = Some(cal_id);
                }
            }
        }

        let mut occurrences: Vec<Option<OccurrencePlan>> = vec![None; slot_len];
        let mut sequences: Vec<Option<SequencePlan>> = vec![None; slot_len];
        let mut fixed_binary_budget = crate::limits::MAX_FIXED_BINARY_TOTAL_STEPS;
        for term in terms {
            let slot = term.id.0 as usize;
            match &term.kind {
                TermKind::Element(elem) => {
                    let elem_can_be_empty = can_be_empty.get(slot).copied().unwrap_or(false);
                    if let Some(occ_slot) = occurrences.get_mut(slot) {
                        *occ_slot = Some(OccurrencePlan::lower(term, elem, elem_can_be_empty));
                    }
                }
                TermKind::Sequence(seq) => {
                    if let Some(seq_slot) = sequences.get_mut(slot) {
                        *seq_slot = Some(SequencePlan::try_lower_with_budget(
                            terms,
                            &analyses,
                            &suspensions,
                            term,
                            seq,
                            &term_calendars,
                            &mut fixed_binary_budget,
                        )?);
                    }
                }
                TermKind::Choice(_) | TermKind::GroupRef(_) => {}
            }
        }

        let mut encodings: Vec<EncodingKind> = alloc::vec![EncodingKind::Utf8];
        let mut statement_plans: Vec<StatementPlan> = Vec::new();
        let mut pooled_expr_plans: Vec<TermExprPlan> = Vec::new();
        let mut pooled_suspensions: Vec<SuspensionPlan> = Vec::new();
        let mut escape_schemes: Vec<CompiledEscapeScheme> = Vec::new();
        let mut nil_plans: Vec<NilPlan> = Vec::new();
        let mut text_formats: Vec<TextFormatPlan> = Vec::new();
        let mut binary_formats: Vec<BinaryFormatPlan> = Vec::new();
        let mut static_delims: Vec<CompiledStaticDelimiter> = Vec::new();
        let mut extended_framing: Vec<ExtendedFramingPlan> = Vec::new();
        let mut property_introspection: Vec<PropertyIntrospectionPlan> = Vec::new();
        let mut term_introspection_ids: Vec<Option<PropertyIntrospectionId>> = vec![None; slot_len];
        let mut has_hidden_groups = false;
        let mut has_dynamic_bo_enc_or_unsignaled_utf = false;
        let mut has_length_fn_fallback_raw = false;
        let mut namespace_envs: Vec<Vec<(alloc::string::String, alloc::string::String)>> =
            alloc::vec![Vec::new()];
        let mut prop_ns_overrides: Vec<(NodeId, PropertyKeyName, NamespaceEnvId)> = Vec::new();
        let intern_ns = |pool: &mut Vec<Vec<(alloc::string::String, alloc::string::String)>>,
                         ns: &[(alloc::string::String, alloc::string::String)]|
         -> DFDLResult<NamespaceEnvId> {
            if let Some(pos) = pool.iter().position(|existing| existing.as_slice() == ns) {
                return u32::try_from(pos).map(NamespaceEnvId).map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Implementation Limit Exceeded: namespace environment pool index overflow",
                    )
                });
            }
            let idx = u32::try_from(pool.len()).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::ImplementationLimit,
                    "Implementation Limit Exceeded: namespace environment pool index overflow",
                )
            })?;
            pool.push(ns.to_vec());
            Ok(NamespaceEnvId(idx))
        };

        let mut semantic_terms: Vec<Option<SemanticTerm>> = vec![None; slot_len];
        for term in terms {
            let slot = term.id.0 as usize;
            let Some(analysis) = analyses.get(slot).cloned() else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR lowering error: missing TermAnalysis slot",
                ));
            };
            let Some(mut framing) = framings.get_mut(slot).and_then(Option::take) else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR lowering error: missing FramingPlan slot",
                ));
            };
            framing.encoding_id = intern_u16_pool(
                &mut encodings,
                term.properties.encoding.clone(),
                EncodingId,
                "Implementation Limit Exceeded: encoding pool index overflow",
            )?;
            framing.escape_scheme_id = match term.properties.escape_scheme.as_deref() {
                Some(scheme) => Some(intern_u16_pool(
                    &mut escape_schemes,
                    scheme.clone(),
                    EscapeSchemeId,
                    "Implementation Limit Exceeded: escape scheme pool index overflow",
                )?),
                None => None,
            };
            framing.nil_plan_id = match NilPlan::from_term(term) {
                Some(plan) => Some(intern_u16_pool(
                    &mut nil_plans,
                    plan,
                    NilPlanId,
                    "Implementation Limit Exceeded: nil plan pool index overflow",
                )?),
                None => None,
            };
            framing.calendar_plan_id = term_calendars.get(slot).copied().flatten();
            framing.text_format_id = match TextFormatPlan::from_props(&term.properties) {
                Some(plan) => Some(intern_u16_pool(
                    &mut text_formats,
                    plan,
                    TextFormatPlanId,
                    "Implementation Limit Exceeded: text format pool index overflow",
                )?),
                None => None,
            };
            framing.binary_format_id = match BinaryFormatPlan::from_props(&term.properties) {
                Some(plan) => Some(intern_u16_pool(
                    &mut binary_formats,
                    plan,
                    BinaryFormatPlanId,
                    "Implementation Limit Exceeded: binary format pool index overflow",
                )?),
                None => None,
            };
            let mut intern_static_delim = |prop: Option<&DfdlProp<alloc::string::String>>,
                                           raw: Option<&str>|
             -> DFDLResult<DelimiterKind> {
                let lit_opt = match prop {
                    Some(DfdlProp::Constant(s)) => (!s.is_empty()).then_some(s.as_str()),
                    Some(DfdlProp::Expression(_)) => return Ok(DelimiterKind::Dynamic),
                    None => raw.filter(|s| !s.is_empty()),
                };
                match lit_opt {
                    Some(s) => {
                        let id = intern_u16_pool(
                            &mut static_delims,
                            CompiledStaticDelimiter::compile(s),
                            StaticDelimId,
                            "Implementation Limit Exceeded: static delimiter pool index overflow",
                        )?;
                        Ok(DelimiterKind::Static(id))
                    }
                    None => Ok(DelimiterKind::None),
                }
            };
            framing.initiator = intern_static_delim(
                term.properties.initiator_prop.as_ref(),
                term.properties.initiator_str(),
            )?;
            framing.terminator = intern_static_delim(
                term.properties.terminator_prop.as_ref(),
                term.properties.terminator_str(),
            )?;
            framing.separator = intern_static_delim(
                term.properties.separator_prop.as_ref(),
                term.properties.separator_str(),
            )?;

            let ext_framing_plan = ExtendedFramingPlan::from_props(&term.properties);
            if let Some(ref ef) = ext_framing_plan {
                if ef.ivc_fallback_raw.as_deref().is_some_and(|s| {
                    s.contains("valueLength") || s.contains("contentLength")
                }) || ef.ovc_fallback_raw.as_deref().is_some_and(|s| {
                    s.contains("valueLength") || s.contains("contentLength")
                }) {
                    has_length_fn_fallback_raw = true;
                }
            }
            framing.extended_framing_id = match ext_framing_plan {
                Some(plan) => Some(intern_u16_pool(
                    &mut extended_framing,
                    plan,
                    ExtendedFramingId,
                    "Implementation Limit Exceeded: extended framing pool index overflow",
                )?),
                None => None,
            };
            if let Some(pi_slot) = term_introspection_ids.get_mut(slot) {
                *pi_slot = match PropertyIntrospectionPlan::from_term(term) {
                    Some(plan) => Some(intern_u16_pool(
                        &mut property_introspection,
                        plan,
                        PropertyIntrospectionId,
                        "Implementation Limit Exceeded: property introspection pool index overflow",
                    )?),
                    None => None,
                };
            }
            if framing.is_hidden || term.properties.hidden_group_ref().is_some() {
                has_hidden_groups = true;
            }
            if framing.unsignaled_utf_bits != 0
                || framing.has_dynamic_byte_order
                || framing.has_dynamic_encoding
                || !term.properties.byte_order_prop.is_constant()
                || !term.properties.encoding_prop.is_constant()
            {
                has_dynamic_bo_enc_or_unsignaled_utf = true;
            }
            let ns_env_id = intern_ns(&mut namespace_envs, &term.properties.in_scope_namespaces)?;
            if let Some(ref ext) = term.properties.ext {
                for (prop_key, ns) in &ext.binding_ns_envs {
                    if !ns.is_empty()
                        && (prop_key
                            .as_known()
                            .is_some_and(|pk| pk.allows_expression())
                            || matches!(
                                prop_key.as_str(),
                                "discriminator"
                                    | "discriminatorMessage"
                                    | "escapeCharacter"
                                    | "escapeEscapeCharacter"
                            ))
                    {
                        let override_id = intern_ns(&mut namespace_envs, ns)?;
                        if override_id != ns_env_id {
                            prop_ns_overrides.push((term.id, prop_key.clone(), override_id));
                        }
                    }
                }
            }
            let Some(mut statements) = statements.get_mut(slot).and_then(Option::take) else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR lowering error: missing StatementPlan slot",
                ));
            };
            let Some(expr_plan) = expr_plans.get(slot).cloned() else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR lowering error: missing TermExprPlan slot",
                ));
            };
            if let Some(set_vars) = statements.set_vars.as_mut() {
                for (idx, dst) in set_vars.iter_mut().enumerate() {
                    dst.slot = expr_plan.set_var_slots.get(idx).copied().flatten();
                    if term
                        .properties
                        .set_variables_compiled
                        .get(idx)
                        .is_some_and(|(_, ast_opt, _)| ast_opt.is_some())
                    {
                        dst.expr_id = expr_plan.set_var_exprs.get(idx).copied().flatten();
                    }
                }
            } else if !expr_plan.set_var_slots.is_empty() {
                let set_var_lines = term
                    .properties
                    .ext
                    .as_deref()
                    .map(|e| e.set_variable_lines.as_slice())
                    .unwrap_or(&[]);
                statements.set_vars = Some(
                    term.properties
                        .set_variables_compiled
                        .iter()
                        .enumerate()
                        .map(|(idx, (qn, ast_opt, raw))| LoweredVarStmt {
                            var_name: qn.clone(),
                            slot: expr_plan.set_var_slots.get(idx).copied().flatten(),
                            expr_id: if ast_opt.is_some() {
                                expr_plan.set_var_exprs.get(idx).copied().flatten()
                            } else {
                                None
                            },
                            literal_value: ast_opt.is_none().then(|| raw.clone()),
                            source_line: set_var_lines.get(idx).copied().flatten(),
                        })
                        .collect::<Vec<_>>()
                        .into_boxed_slice(),
                );
            }
            if let Some(nvi_vars) = statements.nvi_vars.as_mut() {
                for (idx, dst) in nvi_vars.iter_mut().enumerate() {
                    dst.slot = expr_plan.nvi_var_slots.get(idx).copied().flatten();
                    if term
                        .properties
                        .new_variable_instances_compiled
                        .get(idx)
                        .is_some_and(|(_, ast_opt, _)| ast_opt.is_some())
                    {
                        dst.expr_id = expr_plan.nvi_exprs.get(idx).copied().flatten();
                    }
                }
            } else if !expr_plan.nvi_var_slots.is_empty() {
                let nvi_lines = term
                    .properties
                    .ext
                    .as_deref()
                    .map(|e| e.new_variable_instance_lines.as_slice())
                    .unwrap_or(&[]);
                statements.nvi_vars = Some(
                    term.properties
                        .new_variable_instances_compiled
                        .iter()
                        .enumerate()
                        .map(|(idx, (qn, ast_opt, raw_opt))| LoweredVarStmt {
                            var_name: qn.clone(),
                            slot: expr_plan.nvi_var_slots.get(idx).copied().flatten(),
                            expr_id: if ast_opt.is_some() {
                                expr_plan.nvi_exprs.get(idx).copied().flatten()
                            } else {
                                None
                            },
                            literal_value: if ast_opt.is_none() {
                                raw_opt.clone()
                            } else {
                                None
                            },
                            source_line: nvi_lines.get(idx).copied().flatten(),
                        })
                        .collect::<Vec<_>>()
                        .into_boxed_slice(),
                );
            }
            let Some(suspension) = suspensions.get(slot).cloned() else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR lowering error: missing SuspensionPlan slot",
                ));
            };
            let kind = match &term.kind {
                TermKind::Element(elem) => {
                    let Some(occurrence) = occurrences.get_mut(slot).and_then(Option::take) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Internal SIR lowering error: missing OccurrencePlan slot",
                        ));
                    };
                    let Some(validation) = validations.get_mut(slot).and_then(Option::take) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Internal SIR lowering error: missing CompiledValidationPlan slot",
                        ));
                    };
                    match elem.type_ir {
                        CompiledType::Simple(st) => {
                            let Some(mut codec) = codecs.get_mut(slot).and_then(Option::take) else {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::InternalInvariant,
                                    "Internal SIR lowering error: missing PhysicalCodecPlan for simple element",
                                ));
                            };
                            codec.bind_expr_ids(&expr_plan);
                            SemanticTermKind::SimpleElement {
                                simple_type: st,
                                is_nillable: elem.is_nillable,
                                default_value: elem.default_value.clone().map(alloc::boxed::Box::new),
                                codec,
                                occurrence,
                                validation,
                            }
                        }
                        CompiledType::Complex(child_id) => SemanticTermKind::ComplexElement {
                            child_id,
                            is_nillable: elem.is_nillable,
                            default_value: elem.default_value.clone().map(alloc::boxed::Box::new),
                            occurrence,
                            validation,
                        },
                    }
                }
                TermKind::Sequence(_) => {
                    let Some(mut seq_plan) = sequences.get_mut(slot).and_then(Option::take) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Internal SIR lowering error: missing SequencePlan slot",
                        ));
                    };
                    seq_plan.separator = framing.separator;
                    SemanticTermKind::Sequence(seq_plan)
                }
                TermKind::Choice(_) => {
                    let Some(choice_plan) = choices.get_mut(slot).and_then(Option::take) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Internal SIR lowering error: missing ChoicePlan slot",
                        ));
                    };
                    SemanticTermKind::Choice(choice_plan)
                }
                TermKind::GroupRef(_) => {
                    let Some(gref_plan) = group_refs.get_mut(slot).and_then(Option::take) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Internal SIR lowering error: missing ResolvedGroupRef slot",
                        ));
                    };
                    SemanticTermKind::GroupRef(gref_plan)
                }
            };
            let stmt_flags = StatementFlags::from_plan(&statements);
            let statement_plan_id = if statements == StatementPlan::EMPTY {
                None
            } else {
                Some(intern_u16_pool(
                    &mut statement_plans,
                    statements,
                    StatementPlanId,
                    "Implementation Limit Exceeded: statement plan pool index overflow",
                )?)
            };
            let expr_plan_id = if expr_plan == TermExprPlan::EMPTY {
                None
            } else {
                let idx = u32::try_from(pooled_expr_plans.len()).map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Implementation Limit Exceeded: expression plan pool index overflow",
                    )
                })?;
                pooled_expr_plans.push(expr_plan);
                Some(TermExprPlanId(idx))
            };
            let suspension_plan_id = if suspension == SuspensionPlan::DEFAULT_CONST {
                None
            } else if pooled_suspensions.len() < 128 {
                if let Some(pos) = pooled_suspensions.iter().position(|e| e == &suspension) {
                    let idx = u32::try_from(pos).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit Exceeded: suspension plan pool index overflow",
                        )
                    })?;
                    Some(SuspensionPlanId(idx))
                } else {
                    let idx = u32::try_from(pooled_suspensions.len()).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit Exceeded: suspension plan pool index overflow",
                        )
                    })?;
                    pooled_suspensions.push(suspension);
                    Some(SuspensionPlanId(idx))
                }
            } else {
                let idx = u32::try_from(pooled_suspensions.len()).map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Implementation Limit Exceeded: suspension plan pool index overflow",
                    )
                })?;
                pooled_suspensions.push(suspension);
                Some(SuspensionPlanId(idx))
            };
            if let Some(dst) = semantic_terms.get_mut(slot) {
                *dst = Some(SemanticTerm {
                    id: term.id,
                    name: term.name.clone(),
                    ns_env_id,
                    analysis,
                    framing,
                    stmt_flags,
                    statement_plan_id,
                    expr_plan_id,
                    suspension_plan_id,
                    kind,
                });
            }
        }
        prop_ns_overrides.sort_by_key(|(nid, _, _)| nid.0);

        let has_length_fn_exprs = has_length_fn_fallback_raw
            || expr_inventory.iter().any(|entry| {
                !entry.parsed
                    || entry.deps.uses_length_fn
                    || entry.deps.uses_dynamic_property_fn
                    || entry.ast.as_ref().is_some_and(expr_ast_uses_length_fn)
            });
        let capabilities = SchemaCapabilities::from_flags(
            has_hidden_groups,
            has_length_fn_exprs,
            has_dynamic_bo_enc_or_unsignaled_utf,
        );

        let has_runtime_variables = variable_map.variables.len() > 4
            || local_effects.iter().any(|eff| {
                eff.intersects(
                    EffectFlags::HAS_SET_VARIABLE
                        .union(EffectFlags::HAS_NEW_VARIABLE_INSTANCE)
                        .union(EffectFlags::HAS_LAYER),
                )
            })
            || expr_inventory
                .iter()
                .any(|entry| entry.ast.as_ref().is_some_and(expr_ast_references_variable));

        Ok(Self {
            root_element_id,
            terms: semantic_terms,
            expr_inventory,
            unparsed_start_bits_req,
            variable_map: variable_map.clone(),
            has_runtime_variables,
            tunables: RuntimeTunables {
                unqualified_path_step_policy,
                ..Default::default()
            },
            warnings: Vec::new(),
            source_name: None,
            encodings,
            escape_schemes,
            nil_plans,
            calendars,
            text_formats,
            binary_formats,
            static_delims,
            extended_framing,
            property_introspection,
            term_introspection_ids,
            statement_plans,
            expr_plans: pooled_expr_plans,
            suspension_plans: pooled_suspensions,
            capabilities,
            namespace_envs,
            prop_ns_overrides,
        })
    }

    /// Verifies post-lowering Semantic IR structural completeness, graph correspondence,
    /// bound [`ExprId`] integrity, physical/logical type compatibility, and optimization invariants.
    pub(crate) fn verify_invariants(&self, terms: &[CompiledTerm]) -> DFDLResult<()> {
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
        let verify_expr_id = |eid: ExprId, expected_owner: NodeId| -> DFDLResult<()> {
            let Some(entry) = self.expr_entry(eid) else {
                return missing("Internal SIR invariant error: out-of-bounds ExprId handle");
            };
            if entry.id != eid || entry.owner != expected_owner {
                return missing(
                    "Internal SIR invariant error: ExprId entry id/owner mismatch",
                );
            }
            Ok(())
        };

        for term in terms {
            let Some(sem_term) = self.semantic_term(term.id) else {
                return missing("Internal SIR invariant error: missing SemanticTerm slot");
            };
            if self.encoding(sem_term.framing.encoding_id) != &term.properties.encoding {
                return missing(
                    "Internal SIR invariant error: FramingPlan encoding pool mismatch",
                );
            }
            if self.term_escape_scheme(term.id) != term.properties.escape_scheme.as_deref() {
                return missing(
                    "Internal SIR invariant error: FramingPlan escape scheme pool mismatch",
                );
            }
            if self.term_nil_plan(term.id) != NilPlan::from_term(term).as_ref() {
                return missing(
                    "Internal SIR invariant error: FramingPlan nil plan pool mismatch",
                );
            }
            let elem_simple_type = match term.kind {
                TermKind::Element(ref elem) => match elem.type_ir {
                    CompiledType::Simple(st) => Some(st),
                    CompiledType::Complex(_) => None,
                },
                _ => None,
            };
            if self.term_calendar(term.id)
                != CalendarPlan::from_props_any(elem_simple_type, &term.properties).as_ref()
            {
                return missing(
                    "Internal SIR invariant error: FramingPlan calendar plan pool mismatch",
                );
            }
            if self.term_text_format(term.id)
                != TextFormatPlan::from_props(&term.properties).as_ref()
            {
                return missing(
                    "Internal SIR invariant error: FramingPlan text format pool mismatch",
                );
            }
            if self.term_binary_format(term.id)
                != BinaryFormatPlan::from_props(&term.properties).as_ref()
            {
                return missing(
                    "Internal SIR invariant error: FramingPlan binary format pool mismatch",
                );
            }
            if let (Some(len), Some(DfdlProp::Constant(prop_len))) =
                (term.properties.length, term.properties.length_prop.as_ref())
            {
                if len != *prop_len {
                    return missing(
                        "Internal HIR invariant error: conflicting constant length and length_prop",
                    );
                }
            }
            let expected_const_len = term
                .properties
                .length
                .or_else(|| term.properties.length_prop.as_ref().and_then(|p| p.as_constant().copied()));
            if sem_term.framing.explicit_length != expected_const_len {
                return missing(
                    "Internal SIR invariant error: FramingPlan explicit_length mismatch with HIR constant length",
                );
            }
            if self.term_extended_framing(term.id)
                != ExtendedFramingPlan::from_props(&term.properties).as_ref()
            {
                return missing(
                    "Internal SIR invariant error: FramingPlan extended framing pool mismatch",
                );
            }
            if self.term_property_introspection(term.id)
                != PropertyIntrospectionPlan::from_term(term).as_ref()
            {
                return missing(
                    "Internal SIR invariant error: SemanticSchema property introspection pool mismatch",
                );
            }
            for (kind, prop, raw) in [
                (
                    sem_term.framing.initiator,
                    term.properties.initiator_prop.as_ref(),
                    term.properties.initiator_str(),
                ),
                (
                    sem_term.framing.terminator,
                    term.properties.terminator_prop.as_ref(),
                    term.properties.terminator_str(),
                ),
                (
                    sem_term.framing.separator,
                    term.properties.separator_prop.as_ref(),
                    term.properties.separator_str(),
                ),
            ] {
                if let DelimiterKind::Static(sd_id) = kind {
                    let expected = match prop {
                        Some(DfdlProp::Constant(s)) => Some(s.as_str()),
                        Some(DfdlProp::Expression(_)) => None,
                        None => raw,
                    };
                    if self.static_delim(sd_id).map(|sd| sd.raw.as_ref()) != expected {
                        return missing(
                            "Internal SIR invariant error: FramingPlan static delimiter pool mismatch",
                        );
                    }
                }
            }
            let expected_stmts = StatementPlan::from_term(term);
            let Some(sem_stmts) = self.statement_plan(sem_term.id) else {
                return missing("Internal SIR invariant error: out-of-bounds StatementPlanId handle");
            };
            if sem_term.stmt_flags != StatementFlags::from_plan(sem_stmts) {
                return missing(
                    "Internal SIR invariant error: SemanticTerm stmt_flags mismatch with StatementPlan",
                );
            }
            if sem_stmts.asserts != expected_stmts.asserts
                || sem_stmts.discriminator != expected_stmts.discriminator
            {
                return missing(
                    "Internal SIR invariant error: StatementPlan asserts/discriminator mismatch",
                );
            }
            if self.namespaces(sem_term.ns_env_id) != term.properties.in_scope_namespaces.as_slice()
            {
                return missing(
                    "Internal SIR invariant error: SemanticTerm namespace environment pool mismatch",
                );
            }

            if let Some(max_bits) = sem_term.analysis.bit_length.max_bits() {
                if sem_term.analysis.bit_length.min_bits() > max_bits {
                    return missing(
                        "Internal SIR invariant error: TermAnalysis bit_length min > max",
                    );
                }
            }
            if let Some(const_bits) = sem_term.analysis.constant_content_and_value_bits() {
                if sem_term
                    .analysis
                    .local_effects
                    .intersects(DISALLOWED_CONST_LEN_EFFECTS)
                    || sem_term
                        .analysis
                        .subtree_effects
                        .intersects(DISALLOWED_CONST_LEN_EFFECTS)
                {
                    return missing(
                        "Internal SIR invariant error: constant_content_and_value_bits set despite disallowed effect flags",
                    );
                }
                if sem_term.analysis.bit_length.min_bits() > const_bits
                    || sem_term
                        .analysis
                        .bit_length
                        .max_bits()
                        .is_some_and(|max_b| max_b < const_bits)
                {
                    return missing(
                        "Internal SIR invariant error: constant_content_and_value_bits inconsistent with bit_length bounds",
                    );
                }
            }

            let Some(ep) = self.expr_plan(sem_term.id) else {
                return missing("Internal SIR invariant error: out-of-bounds TermExprPlanId handle");
            };
            for &eid in &ep.expr_ids {
                verify_expr_id(eid, term.id)?;
            }
            for direct in [
                ep.ivc_expr,
                ep.ovc_expr,
                ep.length_expr,
                ep.occurs_count_expr,
                ep.choice_dispatch_expr,
                ep.discriminator_expr,
                ep.discriminator_msg_expr,
                ep.initiator_expr,
                ep.terminator_expr,
                ep.separator_expr,
                ep.encoding_expr,
                ep.byte_order_expr,
                ep.binary_float_rep_expr,
            ]
            .into_iter()
            .flatten()
            {
                verify_expr_id(direct, term.id)?;
            }
            for &(test_eid, msg_eid) in &ep.assert_exprs {
                if let Some(eid) = test_eid {
                    verify_expr_id(eid, term.id)?;
                }
                if let Some(eid) = msg_eid {
                    verify_expr_id(eid, term.id)?;
                }
            }
            for &sv_eid in ep.set_var_exprs.iter().flatten() {
                verify_expr_id(sv_eid, term.id)?;
            }
            for &nvi_eid in ep.nvi_exprs.iter().flatten() {
                verify_expr_id(nvi_eid, term.id)?;
            }

            match (&term.kind, &sem_term.kind) {
                (TermKind::Element(elem), SemanticTermKind::SimpleElement { codec, .. }) => {
                    let CompiledType::Simple(st) = elem.type_ir else {
                        return missing(
                            "Internal SIR invariant error: SimpleElement plan attached to non-simple element",
                        );
                    };
                    if !codec_matches_simple_type(codec, st) {
                        return missing(
                            "Internal SIR invariant error: PhysicalCodecPlan incompatible with element simple type",
                        );
                    }
                    self.verify_codec_runtime_values(term.id, codec, ep)?;
                }
                (TermKind::Element(elem), SemanticTermKind::ComplexElement { .. }) => {
                    let CompiledType::Complex(child_id) = elem.type_ir else {
                        return missing(
                            "Internal SIR invariant error: SemanticTerm kind mismatch for complex element",
                        );
                    };
                    if self.semantic_term(child_id).is_none() {
                        return missing(
                            "Internal SIR invariant error: ComplexElement child missing SemanticTerm slot",
                        );
                    }
                }
                (TermKind::Sequence(seq), SemanticTermKind::Sequence(seq_plan)) => {
                    if seq_plan.members.len() != seq.members.len() {
                        return missing(
                            "Internal SIR invariant error: SequencePlan member count mismatch",
                        );
                    }
                    for (mp, &mid) in seq_plan.members.iter().zip(seq.members.iter()) {
                        if mp.member_id != mid || self.semantic_term(mid).is_none() {
                            return missing(
                                "Internal SIR invariant error: SequencePlan member mismatch or missing slot",
                            );
                        }
                    }
                    if let Some(ref fb) = seq_plan.fixed_binary {
                        if fb.steps.is_empty() || fb.total_bits == 0 {
                            return missing(
                                "Internal SIR invariant error: FixedBinarySequencePlan must have at least one step and non-zero total_bits",
                            );
                        }
                        let mut sum_bits: usize = 0;
                        for step in &fb.steps {
                            let Some(step_term) = find_term(terms, step.term_id) else {
                                return missing(
                                    "Internal SIR invariant error: FixedBinaryFieldStep term_id out of bounds",
                                );
                            };
                            if !matches!(step_term.kind, TermKind::Element(_)) {
                                return missing(
                                    "Internal SIR invariant error: FixedBinaryFieldStep must reference Element",
                                );
                            }
                            if step.repeat_count == 0 || step.bits_per_occ == 0 {
                                return missing(
                                    "Internal SIR invariant error: FixedBinaryFieldStep repeat_count and bits_per_occ must be positive",
                                );
                            }
                            let Some(step_total) = usize::try_from(step.repeat_count)
                                .ok()
                                .and_then(|r| step.bits_per_occ.checked_mul(r))
                            else {
                                return missing(
                                    "Internal SIR invariant error: FixedBinaryFieldStep bit count overflow",
                                );
                            };
                            let Some(next_sum) = sum_bits.checked_add(step_total) else {
                                return missing(
                                    "Internal SIR invariant error: FixedBinarySequencePlan total_bits overflow",
                                );
                            };
                            sum_bits = next_sum;
                        }
                        if sum_bits != fb.total_bits {
                            return missing(
                                "Internal SIR invariant error: FixedBinarySequencePlan total_bits mismatch",
                            );
                        }
                    }
                }
                (TermKind::Choice(ch), SemanticTermKind::Choice(ch_plan)) => {
                    if ch_plan.branches.len() != ch.branches.len() {
                        return missing(
                            "Internal SIR invariant error: ChoicePlan branch count mismatch",
                        );
                    }
                    for (bp, &bid) in ch_plan.branches.iter().zip(ch.branches.iter()) {
                        if bp.branch_id != bid || self.semantic_term(bid).is_none() {
                            return missing(
                                "Internal SIR invariant error: ChoicePlan branch mismatch or missing slot",
                            );
                        }
                    }
                    if let ChoiceParseDispatch::Direct {
                        exact_keys,
                        key_ranges,
                        ..
                    } = &ch_plan.parse_dispatch
                    {
                        for &bid in exact_keys.values() {
                            if !ch.branches.contains(&bid) {
                                return missing(
                                    "Internal SIR invariant error: ChoicePlan exact key references non-branch NodeId",
                                );
                            }
                        }
                        for kr in key_ranges {
                            if !ch.branches.contains(&kr.branch_id) {
                                return missing(
                                    "Internal SIR invariant error: ChoicePlan key range references non-branch NodeId",
                                );
                            }
                        }
                    }
                    if let Some(def_bid) = ch_plan.default_empty_branch {
                        if !ch.branches.contains(&def_bid) {
                            return missing(
                                "Internal SIR invariant error: ChoicePlan default_empty_branch not in branches",
                            );
                        }
                    }
                }
                (TermKind::GroupRef(target_id), SemanticTermKind::GroupRef(gr_plan)) => {
                    if gr_plan.immediate_target != *target_id
                        || self.semantic_term(gr_plan.immediate_target).is_none()
                        || self.semantic_term(gr_plan.ultimate_target).is_none()
                    {
                        return missing(
                            "Internal SIR invariant error: ResolvedGroupRef target mismatch or missing slot",
                        );
                    }
                    if let Some(target_sem) = self.semantic_term(gr_plan.ultimate_target) {
                        if matches!(target_sem.kind, SemanticTermKind::GroupRef(_))
                            && !group_ref_has_cycle(terms, term.id)
                            && (gr_plan.chain_depth as usize)
                                < crate::limits::MAX_COMPILE_GRAPH_DEPTH
                        {
                            return missing(
                                "Internal SIR invariant error: non-cyclic GroupRef ultimate_target unresolved",
                            );
                        }
                    }
                }
                (TermKind::Element(elem), _)
                    if matches!(elem.type_ir, CompiledType::Simple(_)) =>
                {
                    return missing(
                        "Internal SIR invariant error: missing PhysicalCodecPlan for simple element",
                    );
                }
                (TermKind::Element(_), _) => {
                    return missing(
                        "Internal SIR invariant error: SemanticTerm kind mismatch for complex element",
                    );
                }
                (TermKind::Sequence(_), _) => {
                    return missing("Internal SIR invariant error: missing SequencePlan slot");
                }
                (TermKind::Choice(_), _) => {
                    return missing("Internal SIR invariant error: missing ChoicePlan slot");
                }
                (TermKind::GroupRef(_), _) => {
                    return missing("Internal SIR invariant error: missing ResolvedGroupRef slot");
                }
            }
        }
        for entry in &self.expr_inventory {
            if let Some(ref bound) = entry.bound_op {
                if !entry.parsed || entry.ast.is_none() {
                    return missing(
                        "Internal SIR invariant error: BoundExprOp attached to unparsed or AST-less CompiledExprEntry",
                    );
                }
                if let super::expr_plan::BoundExprOp::LookAheadU64 { offset, bits, .. } = bound {
                    if *bits > 64 || offset.saturating_add(*bits) > 512 {
                        return missing(
                            "Internal SIR invariant error: BoundExprOp::LookAheadU64 exceeds 64-bit / 512-bit bounds",
                        );
                    }
                }
            }
        }
        self.verify_capabilities()?;
        Ok(())
    }

    /// Attaches schema-level tunables, warnings, and source name during finalization.
    pub(crate) fn set_schema_metadata(
        &mut self,
        tunables: RuntimeTunables,
        warnings: Vec<alloc::string::String>,
        source_name: Option<alloc::string::String>,
    ) {
        self.tunables = tunables;
        self.warnings = warnings;
        self.source_name = source_name;
    }

    /// Extracts [`RuntimeTunables`] from an HIR [`CompiledSchema`].
    #[inline]
    fn tunables_from_hir(hir: &CompiledSchema) -> RuntimeTunables {
        RuntimeTunables {
            disallow_signed_integer_length_1bit: hir.disallow_signed_integer_length_1bit(),
            max_occurs_bounds: hir.max_occurs_bounds(),
            unqualified_path_step_policy: hir.unqualified_path_step_policy(),
            max_hex_binary_length_in_bytes: hir.max_hex_binary_length_in_bytes(),
            max_skip_length_in_bytes: hir.max_skip_length_in_bytes(),
            disallow_expression_result_coercion: hir.disallow_expression_result_coercion(),
        }
    }

    /// Returns the root entry element [`NodeId`].
    #[inline]
    #[must_use]
    pub const fn root_element_id(&self) -> NodeId {
        self.root_element_id
    }

    /// Returns the root [`SemanticTerm`] of the schema graph.
    #[inline]
    #[must_use]
    pub fn root_term(&self) -> Option<&SemanticTerm> {
        self.semantic_term(self.root_element_id)
    }

    /// Iterates over every lowered [`SemanticTerm`] present in this schema.
    #[inline]
    pub fn terms_iter(&self) -> impl Iterator<Item = &SemanticTerm> {
        self.terms.iter().filter_map(Option::as_ref)
    }

    /// Returns the number of populated [`SemanticTerm`] slots in this schema.
    #[inline]
    #[must_use]
    pub fn term_count(&self) -> usize {
        self.terms.iter().filter(|t| t.is_some()).count()
    }

    /// Returns the read-only schema-level [`VariableMap`] (§7).
    #[inline]
    #[must_use]
    pub const fn variable_map(&self) -> &VariableMap {
        &self.variable_map
    }

    /// Returns `true` when the schema declares user variables, variable statements, layers,
    /// or expressions referencing `$var`, requiring an engine-local mutable `VariableMap`.
    #[inline]
    #[must_use]
    pub const fn has_runtime_variables(&self) -> bool {
        self.has_runtime_variables
    }

    /// Returns global runtime tunables carried on this schema.
    #[inline]
    #[must_use]
    pub const fn tunables(&self) -> RuntimeTunables {
        self.tunables
    }

    /// Test-only helper copying runtime tunables onto a synthetic lowered test schema.
    #[cfg(test)]
    #[inline]
    pub(crate) fn set_tunables_for_test(&mut self, tunables: RuntimeTunables) {
        self.tunables = tunables;
    }

    /// Returns `true` when 1-bit signed binary integers are disallowed (`allowSignedIntegerLength1Bit=false`).
    #[inline]
    #[must_use]
    pub const fn disallow_signed_integer_length_1bit(&self) -> bool {
        self.tunables.disallow_signed_integer_length_1bit
    }

    /// Returns the configured `maxOccursBounds` tunable (`None` means unlimited).
    #[inline]
    #[must_use]
    pub const fn max_occurs_bounds(&self) -> Option<usize> {
        self.tunables.max_occurs_bounds
    }

    /// Returns the policy for resolving unqualified path steps in expressions (§18.4).
    #[inline]
    #[must_use]
    pub const fn unqualified_path_step_policy(&self) -> UnqualifiedPathStepPolicy {
        self.tunables.unqualified_path_step_policy
    }

    /// Returns the configured `maxHexBinaryLengthInBytes` tunable (`None` means unlimited).
    #[inline]
    #[must_use]
    pub const fn max_hex_binary_length_in_bytes(&self) -> Option<usize> {
        self.tunables.max_hex_binary_length_in_bytes
    }

    /// Returns the configured `maxSkipLengthInBytes` tunable.
    #[inline]
    #[must_use]
    pub const fn max_skip_length_in_bytes(&self) -> usize {
        self.tunables.max_skip_length_in_bytes
    }

    /// Returns `true` when automatic expression result coercion is disallowed.
    #[inline]
    #[must_use]
    pub const fn disallow_expression_result_coercion(&self) -> bool {
        self.tunables.disallow_expression_result_coercion
    }

    /// Returns Schema Definition Warnings emitted during schema compilation.
    #[inline]
    #[must_use]
    pub fn warnings(&self) -> &[alloc::string::String] {
        &self.warnings
    }

    /// Returns `self` with compilation warnings filtered by `keep`.
    #[must_use]
    pub fn with_filtered_warnings(mut self, mut keep: impl FnMut(&str) -> bool) -> Self {
        self.warnings.retain(|w| keep(w.as_str()));
        self
    }

    /// Appends a diagnostic warning onto this schema.
    #[inline]
    pub(crate) fn push_warning(&mut self, msg: alloc::string::String) {
        self.warnings.push(msg);
    }

    /// Consumes this schema and yields its collected compilation warnings.
    #[inline]
    #[must_use]
    pub(crate) fn into_warnings(self) -> Vec<alloc::string::String> {
        self.warnings
    }

    /// Returns the optional source file or model identifier associated with this schema.
    #[inline]
    #[must_use]
    pub fn source_name(&self) -> Option<&str> {
        self.source_name.as_deref()
    }

    /// Finds a term [`NodeId`] by local name.
    #[must_use]
    pub fn find_term_by_name(&self, name: &str) -> Option<NodeId> {
        let clean = name.split(':').next_back().unwrap_or(name);
        self.terms_iter()
            .find(|t| t.name.local_name == clean)
            .map(|t| t.id)
    }

    /// Determines whether `term_id` has physical representation in the data stream (§9.2, §11.3).
    #[inline]
    #[must_use]
    pub fn term_has_representation(&self, term_id: NodeId) -> bool {
        self.term_analysis(term_id)
            .is_some_and(|a| a.has_representation)
    }

    /// Returns `true` if `term_id` strictly requires consuming non-empty physical representation.
    #[inline]
    #[must_use]
    pub fn term_requires_representation(&self, term_id: NodeId) -> bool {
        self.term_analysis(term_id)
            .is_some_and(|a| a.requires_representation)
    }

    /// Returns `true` if `term_id` contains mandatory zero-representation evaluation work.
    #[inline]
    #[must_use]
    pub fn term_has_required_zero_repr_work(&self, term_id: NodeId) -> bool {
        self.term_analysis(term_id)
            .is_some_and(|a| a.has_required_zero_repr_work)
    }

    /// Evaluates backend capability compatibility from lowered Semantic IR for the root element.
    #[inline]
    #[must_use]
    pub fn check_capability(
        &self,
        profile: super::capability::BackendProfile,
    ) -> super::capability::CapabilityReport {
        super::capability::analyze_capability(self, self.root_element_id, profile)
    }

    /// Evaluates backend capability compatibility from lowered Semantic IR for subtree `root_id`.
    #[inline]
    #[must_use]
    pub fn check_subtree_capability(
        &self,
        root_id: NodeId,
        profile: super::capability::BackendProfile,
    ) -> super::capability::CapabilityReport {
        super::capability::analyze_capability(self, root_id, profile)
    }

    /// Evaluates backend capability compatibility for a single `xs:choice` branch `branch_id`.
    #[inline]
    #[must_use]
    pub fn check_choice_branch_capability(
        &self,
        branch_id: NodeId,
        profile: super::capability::BackendProfile,
    ) -> super::capability::CapabilityReport {
        super::capability::analyze_choice_branch_capability(self, branch_id, profile)
    }

    /// Returns `true` when `id` maps to a declared term slot in this lowered schema.
    #[inline]
    #[must_use]
    pub(crate) fn has_term_slot(&self, id: NodeId) -> bool {
        (id.0 as usize) < self.terms.len()
    }

    /// Verifies that every [`RuntimeValue::Dynamic`] property in `codec` carries a bound,
    /// owner-valid [`ExprId`] matching `ep` and the expected dynamic property origin.
    fn verify_codec_runtime_values(
        &self,
        term_id: NodeId,
        codec: &PhysicalCodecPlan,
        ep: &TermExprPlan,
    ) -> DFDLResult<()> {
        let check = |prop_name: &'static str,
                     prop_expr: Option<ExprId>,
                     ep_expr: Option<ExprId>|
         -> DFDLResult<()> {
            let Some(eid) = prop_expr else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR invariant error: RuntimeValue::Dynamic(None) retained on lowered SemanticSchema",
                ));
            };
            let Some(entry) = self.expr_entry(eid) else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR invariant error: out-of-bounds codec RuntimeValue ExprId",
                ));
            };
            if entry.id != eid
                || entry.owner != term_id
                || entry.origin != super::expr_plan::ExprOrigin::DynamicProperty(prop_name)
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR invariant error: codec RuntimeValue ExprId owner or origin mismatch",
                ));
            }
            if ep_expr != Some(eid) {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR invariant error: codec RuntimeValue ExprId disagrees with TermExprPlan",
                ));
            }
            Ok(())
        };
        match codec {
            PhysicalCodecPlan::BinaryStandardInt { byte_order, .. }
            | PhysicalCodecPlan::BinaryDecimalOrBigInt { byte_order, .. }
            | PhysicalCodecPlan::BinaryBoolean { byte_order, .. }
            | PhysicalCodecPlan::BinaryHex { byte_order, .. } => {
                if let RuntimeValue::Dynamic(bo_eid) = *byte_order {
                    check("byteOrder", bo_eid, ep.byte_order_expr)?;
                }
            }
            PhysicalCodecPlan::BinaryFloat {
                byte_order,
                float_rep,
                ..
            } => {
                if let RuntimeValue::Dynamic(bo_eid) = *byte_order {
                    check("byteOrder", bo_eid, ep.byte_order_expr)?;
                }
                if let RuntimeValue::Dynamic(fr_eid) = *float_rep {
                    check("binaryFloatRep", fr_eid, ep.binary_float_rep_expr)?;
                }
            }
            PhysicalCodecPlan::TextString { encoding, .. }
            | PhysicalCodecPlan::TextNumber { encoding, .. }
            | PhysicalCodecPlan::TextBoolean { encoding, .. }
            | PhysicalCodecPlan::TextCalendar { encoding, .. }
            | PhysicalCodecPlan::TextHexBinary { encoding, .. } => {
                if let RuntimeValue::Dynamic(enc_eid) = *encoding {
                    check("encoding", enc_eid, ep.encoding_expr)?;
                }
            }
            PhysicalCodecPlan::BinaryPacked { .. }
            | PhysicalCodecPlan::BinaryBcd { .. }
            | PhysicalCodecPlan::BinaryCalendar { .. }
            | PhysicalCodecPlan::BinaryString { .. } => {}
            PhysicalCodecPlan::RepType { wire_plan, .. } => {
                self.verify_codec_runtime_values(term_id, wire_plan, ep)?;
            }
        }
        Ok(())
    }

    /// Verifies that [`SchemaCapabilities`] conservatively reflects every semantic requirement
    /// present in terms, expressions, extended framing fallbacks, and suspension plans.
    pub(crate) fn verify_capabilities(&self) -> DFDLResult<()> {
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
        let needs_hidden = self.terms.iter().flatten().any(|sem| {
            sem.framing.is_hidden
                || matches!(sem.kind, SemanticTermKind::GroupRef(ref gr) if gr.chain_is_hidden)
        });
        if needs_hidden && !self.capabilities.has_hidden_groups() {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities missing HAS_HIDDEN_GROUPS",
            );
        }
        let needs_dynamic_bo_enc_or_utf = self.terms.iter().flatten().any(|sem| {
            sem.framing.unsignaled_utf_bits != 0
                || sem.framing.has_dynamic_byte_order
                || sem.framing.has_dynamic_encoding
        });
        if needs_dynamic_bo_enc_or_utf && !self.capabilities.has_dynamic_bo_enc_or_unsignaled_utf() {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities missing HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF",
            );
        }
        let needs_length_fn = self.expr_inventory.iter().any(|entry| {
            !entry.parsed
                || entry.deps.uses_length_fn
                || entry.deps.uses_dynamic_property_fn
                || entry.ast.as_ref().is_some_and(expr_ast_uses_length_fn)
        }) || self.suspension_plans.iter().any(|sp| sp.uses_length_fn)
            || self.expr_plans.iter().any(|ep| ep.dynamic_prop_has_length_fn)
            || self.extended_framing.iter().any(|ef| {
                ef.ivc_fallback_raw.as_deref().is_some_and(|s| {
                    s.contains("valueLength") || s.contains("contentLength")
                }) || ef.ovc_fallback_raw.as_deref().is_some_and(|s| {
                    s.contains("valueLength") || s.contains("contentLength")
                })
            });
        if needs_length_fn && !self.capabilities.has_length_fn_exprs() {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities missing HAS_LENGTH_FN_EXPRS",
            );
        }
        Ok(())
    }

    /// Verifies Semantic IR self-consistency directly against `SemanticSchema` without consulting HIR.
    pub(crate) fn verify_self_invariants(&self) -> DFDLResult<()> {
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
        if self.semantic_term(self.root_element_id).is_none() {
            return missing("Internal SIR invariant error: missing root SemanticTerm slot");
        }
        for sem in self.terms_iter() {
            if (sem.framing.encoding_id.0 as usize) >= self.encodings.len() {
                return missing(
                    "Internal SIR invariant error: out-of-bounds EncodingId handle",
                );
            }
            if let Some(es_id) = sem.framing.escape_scheme_id {
                if (es_id.0 as usize) >= self.escape_schemes.len() || !sem.framing.has_escape_scheme
                {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds EscapeSchemeId handle",
                    );
                }
            }
            if let Some(np_id) = sem.framing.nil_plan_id {
                if (np_id.0 as usize) >= self.nil_plans.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds NilPlanId handle",
                    );
                }
            }
            if let Some(cal_id) = sem.framing.calendar_plan_id {
                if (cal_id.0 as usize) >= self.calendars.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds CalendarPlanId handle",
                    );
                }
            }
            if let Some(tf_id) = sem.framing.text_format_id {
                if (tf_id.0 as usize) >= self.text_formats.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds TextFormatPlanId handle",
                    );
                }
            }
            if let Some(bf_id) = sem.framing.binary_format_id {
                if (bf_id.0 as usize) >= self.binary_formats.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds BinaryFormatPlanId handle",
                    );
                }
            }
            if let Some(ef_id) = sem.framing.extended_framing_id {
                if ef_id.as_usize() >= self.extended_framing.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds ExtendedFramingId handle",
                    );
                }
            }
            for delim in [
                sem.framing.initiator,
                sem.framing.terminator,
                sem.framing.separator,
            ] {
                if let DelimiterKind::Static(sd_id) = delim {
                    if sd_id.as_usize() >= self.static_delims.len() {
                        return missing(
                            "Internal SIR invariant error: out-of-bounds StaticDelimId handle",
                        );
                    }
                }
            }
            if let SemanticTermKind::Sequence(ref seq) = sem.kind {
                if let DelimiterKind::Static(sd_id) = seq.separator {
                    if sd_id.as_usize() >= self.static_delims.len() {
                        return missing(
                            "Internal SIR invariant error: out-of-bounds SequencePlan StaticDelimId handle",
                        );
                    }
                }
            }
            if let Some(Some(pi_id)) = self.term_introspection_ids.get(sem.id.0 as usize) {
                if pi_id.as_usize() >= self.property_introspection.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds PropertyIntrospectionId handle",
                    );
                }
            }
            if let Some(sp_id) = sem.statement_plan_id {
                if sp_id.as_usize() >= self.statement_plans.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds StatementPlanId handle",
                    );
                }
            }
            if let Some(ep_id) = sem.expr_plan_id {
                if ep_id.as_usize() >= self.expr_plans.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds TermExprPlanId handle",
                    );
                }
            }
            if let Some(susp_id) = sem.suspension_plan_id {
                if susp_id.as_usize() >= self.suspension_plans.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds SuspensionPlanId handle",
                    );
                }
            }
            let Some(sem_stmts) = self.statement_plan(sem.id) else {
                return missing(
                    "Internal SIR invariant error: missing StatementPlan for SemanticTerm",
                );
            };
            if sem.stmt_flags != StatementFlags::from_plan(sem_stmts) {
                return missing(
                    "Internal SIR invariant error: SemanticTerm stmt_flags mismatch with StatementPlan",
                );
            }
            for stmt in sem_stmts
                .set_vars
                .iter()
                .flat_map(|s| s.iter())
                .chain(sem_stmts.nvi_vars.iter().flat_map(|s| s.iter()))
            {
                if let Some(eid) = stmt.expr_id {
                    let Some(entry) = self.expr_entry(eid) else {
                        return missing("Internal SIR invariant error: out-of-bounds variable stmt ExprId handle");
                    };
                    if entry.id != eid || entry.owner != sem.id {
                        return missing("Internal SIR invariant error: variable stmt ExprId entry id/owner mismatch");
                    }
                }
            }
            if (sem.ns_env_id.0 as usize) >= self.namespace_envs.len() {
                return missing(
                    "Internal SIR invariant error: out-of-bounds NamespaceEnvId handle",
                );
            }
            if let Some(max_bits) = sem.analysis.bit_length.max_bits() {
                if sem.analysis.bit_length.min_bits() > max_bits {
                    return missing(
                        "Internal SIR invariant error: TermAnalysis bit_length min > max",
                    );
                }
            }
            let Some(ep) = self.expr_plan(sem.id) else {
                return missing(
                    "Internal SIR invariant error: missing TermExprPlan for SemanticTerm",
                );
            };
            for &eid in &ep.expr_ids {
                let Some(entry) = self.expr_entry(eid) else {
                    return missing("Internal SIR invariant error: out-of-bounds ExprId handle");
                };
                if entry.id != eid || entry.owner != sem.id {
                    return missing("Internal SIR invariant error: ExprId entry id/owner mismatch");
                }
            }
            match &sem.kind {
                SemanticTermKind::SimpleElement {
                    simple_type,
                    codec,
                    ..
                } => {
                    if !codec_matches_simple_type(codec, *simple_type) {
                        return missing(
                            "Internal SIR invariant error: PhysicalCodecPlan incompatible with element simple type",
                        );
                    }
                    self.verify_codec_runtime_values(sem.id, codec, ep)?;
                }
                SemanticTermKind::ComplexElement { child_id, .. } => {
                    if self.semantic_term(*child_id).is_none() {
                        return missing(
                            "Internal SIR invariant error: ComplexElement child missing SemanticTerm slot",
                        );
                    }
                }
                SemanticTermKind::Sequence(seq_plan) => {
                    for mp in &seq_plan.members {
                        if self.semantic_term(mp.member_id).is_none() {
                            return missing(
                                "Internal SIR invariant error: SequencePlan member missing slot",
                            );
                        }
                    }
                }
                SemanticTermKind::Choice(ch_plan) => {
                    for bp in &ch_plan.branches {
                        if self.semantic_term(bp.branch_id).is_none() {
                            return missing(
                                "Internal SIR invariant error: ChoicePlan branch missing slot",
                            );
                        }
                    }
                }
                SemanticTermKind::GroupRef(gr_plan) => {
                    if self.semantic_term(gr_plan.immediate_target).is_none()
                        || self.semantic_term(gr_plan.ultimate_target).is_none()
                    {
                        return missing(
                            "Internal SIR invariant error: ResolvedGroupRef target missing slot",
                        );
                    }
                }
            }
        }
        self.verify_capabilities()?;
        Ok(())
    }

    /// Returns the complete [`SemanticTerm`] bundle for `id`, if present.
    #[inline]
    #[must_use]
    pub fn semantic_term(&self, id: NodeId) -> Option<&SemanticTerm> {
        self.terms.get(id.0 as usize).and_then(Option::as_ref)
    }

    /// Returns the precomputed [`TermAnalysis`] for `id`, if present.
    #[inline]
    #[must_use]
    pub fn term_analysis(&self, id: NodeId) -> Option<&TermAnalysis> {
        self.semantic_term(id).map(|t| &t.analysis)
    }

    /// Returns the precomputed [`PhysicalCodecPlan`] for `id` (present for simple elements).
    #[inline]
    #[must_use]
    pub fn codec_plan(&self, id: NodeId) -> Option<&PhysicalCodecPlan> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::SimpleElement { codec, .. } => Some(codec),
            _ => None,
        })
    }

    /// Returns the precomputed [`FramingPlan`] for `id`, if present.
    #[inline]
    #[must_use]
    pub fn framing_plan(&self, id: NodeId) -> Option<&FramingPlan> {
        self.semantic_term(id).map(|t| &t.framing)
    }

    /// Returns the precomputed [`ChoicePlan`] for `id`, if `id` is a `Choice`.
    #[inline]
    #[must_use]
    pub fn choice_plan(&self, id: NodeId) -> Option<&ChoicePlan> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::Choice(choice) => Some(choice),
            _ => None,
        })
    }

    /// Returns the precomputed [`ResolvedGroupRef`] for `id`, if `id` is a `GroupRef`.
    #[inline]
    #[must_use]
    pub fn group_ref_plan(&self, id: NodeId) -> Option<&ResolvedGroupRef> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::GroupRef(gref) => Some(gref),
            _ => None,
        })
    }

    /// Returns the precomputed [`OccurrencePlan`] for `id`, if `id` is an `Element`.
    #[inline]
    #[must_use]
    pub fn occurrence_plan(&self, id: NodeId) -> Option<&OccurrencePlan> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => Some(occurrence),
            _ => None,
        })
    }

    /// Returns the precomputed [`SequencePlan`] for `id`, if `id` is a `Sequence`.
    #[inline]
    #[must_use]
    pub fn sequence_plan(&self, id: NodeId) -> Option<&SequencePlan> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::Sequence(seq) => Some(seq),
            _ => None,
        })
    }

    /// Returns the precomputed [`CompiledValidationPlan`] for `id`, if `id` is an `Element`.
    #[inline]
    #[must_use]
    pub fn validation_plan(&self, id: NodeId) -> Option<&CompiledValidationPlan> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::SimpleElement { validation, .. }
            | SemanticTermKind::ComplexElement { validation, .. } => Some(validation),
            _ => None,
        })
    }

    /// Returns the precomputed [`StatementPlan`] for `id`, if present.
    #[inline]
    #[must_use]
    pub fn statement_plan(&self, id: NodeId) -> Option<&StatementPlan> {
        self.semantic_term(id).and_then(|t| match t.statement_plan_id {
            Some(pid) => self.statement_plans.get(pid.as_usize()),
            None => Some(&EMPTY_STATEMENT_PLAN),
        })
    }

    /// Returns the precomputed [`TermExprPlan`] for `id`, if present.
    #[inline]
    #[must_use]
    pub fn expr_plan(&self, id: NodeId) -> Option<&TermExprPlan> {
        self.semantic_term(id).and_then(|t| match t.expr_plan_id {
            Some(pid) => self.expr_plans.get(pid.as_usize()),
            None => Some(&EMPTY_TERM_EXPR_PLAN),
        })
    }

    /// Returns the precomputed [`SuspensionPlan`] for `id`, if present.
    #[inline]
    #[must_use]
    pub fn suspension_plan(&self, id: NodeId) -> Option<&SuspensionPlan> {
        self.semantic_term(id).and_then(|t| match t.suspension_plan_id {
            Some(pid) => self.suspension_plans.get(pid.as_usize()),
            None => Some(&DEFAULT_SUSPENSION_PLAN),
        })
    }

    /// Returns the complete unified [`ExprId`] expression inventory for this schema.
    #[inline]
    #[must_use]
    pub fn expr_inventory(&self) -> &[CompiledExprEntry] {
        &self.expr_inventory
    }

    /// Looks up a [`CompiledExprEntry`] by [`ExprId`].
    #[inline]
    #[must_use]
    pub fn expr_entry(&self, id: ExprId) -> Option<&CompiledExprEntry> {
        self.expr_inventory.get(id.0 as usize)
    }

    /// Looks up the [`CompiledExprEntry`] owned by `term_id` matching `origin`, using O(1)
    /// direct [`ExprId`] handles on [`TermExprPlan`] whenever indexed.
    #[inline]
    #[must_use]
    pub fn term_expr_entry(
        &self,
        term_id: NodeId,
        origin: super::expr_plan::ExprOrigin,
    ) -> Option<&CompiledExprEntry> {
        let ep = self.expr_plan(term_id)?;
        if let Some(direct) = ep.direct_expr_id(origin) {
            return direct.and_then(|eid| self.expr_entry(eid));
        }
        ep.expr_ids
            .iter()
            .filter_map(|&eid| self.expr_entry(eid))
            .find(|entry| entry.origin == origin)
    }

    /// Looks up the pre-parsed [`ExprAst`](crate::expr::ExprAst) owned by `term_id` matching `origin`.
    #[inline]
    #[must_use]
    pub fn term_expr_ast(
        &self,
        term_id: NodeId,
        origin: super::expr_plan::ExprOrigin,
    ) -> Option<&crate::expr::ExprAst> {
        self.term_expr_entry(term_id, origin)?.ast.as_ref()
    }

    /// Returns the conservative 3-state suspension [`Requirement`] for `id`.
    #[inline]
    #[must_use]
    pub fn term_suspension_requirement(&self, id: NodeId) -> Requirement {
        self.suspension_plan(id)
            .map_or(Requirement::Unknown, |p| p.suspension_req)
    }

    /// Returns the authoritative suspension reachability for `id` (true for `Required` or `Unknown`).
    #[inline]
    #[must_use]
    pub fn term_can_suspend_refined(&self, id: NodeId) -> bool {
        self.term_suspension_requirement(id).is_needed()
    }

    /// Returns `true` when `id` or any descendant depends on the start bit offset for
    /// `dfdl:contentLength` / `dfdl:valueLength` measurement (including `Unknown` uncertainty).
    #[inline]
    #[must_use]
    pub fn term_content_depends_on_bit_offset(&self, id: NodeId) -> bool {
        self.suspension_plan(id)
            .is_none_or(|p| p.bit_offset_req.is_needed())
    }

    /// Returns the 3-state [`Requirement`] governing whether unparsed start bit offsets must be tracked.
    #[inline]
    #[must_use]
    pub const fn unparsed_start_bits_requirement(&self) -> Requirement {
        self.unparsed_start_bits_req
    }

    /// Returns `true` when unparsed start bit tracking is required or conservatively `Unknown`.
    #[inline]
    #[must_use]
    pub const fn needs_unparsed_start_bits(&self) -> bool {
        self.unparsed_start_bits_req.is_needed()
    }

    /// Resolves an interned [`EncodingId`] from this schema's encoding pool.
    #[inline]
    #[must_use]
    pub fn encoding(&self, id: EncodingId) -> &EncodingKind {
        self.encodings
            .get(id.0 as usize)
            .unwrap_or(&DEFAULT_UTF8_ENCODING)
    }

    /// Resolves a pooled [`CalendarPlan`] referenced by [`CalendarPlanId`].
    #[inline]
    #[must_use]
    pub fn calendar(&self, id: CalendarPlanId) -> Option<&CalendarPlan> {
        self.calendars.get(usize::from(id.0))
    }

    /// Returns the lowered [`CalendarPlan`] bound to term `id`, if any.
    #[inline]
    #[must_use]
    pub fn term_calendar(&self, id: NodeId) -> Option<&CalendarPlan> {
        self.semantic_term(id)
            .and_then(|t| t.framing.calendar_plan_id)
            .and_then(|cal_id| self.calendar(cal_id))
    }

    /// Resolves a pooled [`TextFormatPlan`] referenced by [`TextFormatPlanId`].
    #[inline]
    #[must_use]
    pub fn text_format(&self, id: TextFormatPlanId) -> Option<&TextFormatPlan> {
        self.text_formats.get(id.as_usize())
    }

    /// Returns the lowered [`TextFormatPlan`] bound to term `id`, if non-default.
    #[inline]
    #[must_use]
    pub fn term_text_format(&self, id: NodeId) -> Option<&TextFormatPlan> {
        self.semantic_term(id)
            .and_then(|t| t.framing.text_format_id)
            .and_then(|tf_id| self.text_format(tf_id))
    }

    /// Resolves a pooled [`BinaryFormatPlan`] referenced by [`BinaryFormatPlanId`].
    #[inline]
    #[must_use]
    pub fn binary_format(&self, id: BinaryFormatPlanId) -> Option<&BinaryFormatPlan> {
        self.binary_formats.get(id.as_usize())
    }

    /// Returns the lowered [`BinaryFormatPlan`] bound to term `id`, if non-default.
    #[inline]
    #[must_use]
    pub fn term_binary_format(&self, id: NodeId) -> Option<&BinaryFormatPlan> {
        self.semantic_term(id)
            .and_then(|t| t.framing.binary_format_id)
            .and_then(|bf_id| self.binary_format(bf_id))
    }

    /// Returns schema-wide precomputed capability flags enabling fast-path runtime bypasses.
    #[inline]
    #[must_use]
    pub const fn capabilities(&self) -> SchemaCapabilities {
        self.capabilities
    }

    /// Resolves a precompiled [`CompiledStaticDelimiter`] by [`StaticDelimId`].
    #[inline]
    #[must_use]
    pub fn static_delim(&self, id: StaticDelimId) -> Option<&CompiledStaticDelimiter> {
        self.static_delims.get(id.as_usize())
    }

    /// Resolves the [`CompiledStaticDelimiter`] for a [`DelimiterKind::Static`], returning `None`
    /// for absent or dynamic delimiters.
    #[inline]
    #[must_use]
    pub fn delimiter_static(&self, kind: DelimiterKind) -> Option<&CompiledStaticDelimiter> {
        kind.static_id().and_then(|id| self.static_delim(id))
    }

    /// Returns the raw static delimiter literal string when `kind` is [`DelimiterKind::Static`].
    #[inline]
    #[must_use]
    pub fn static_delim_raw(&self, kind: DelimiterKind) -> Option<&str> {
        self.delimiter_static(kind).map(|sd| sd.raw.as_ref())
    }

    /// Resolves a pooled [`ExtendedFramingPlan`] referenced by [`ExtendedFramingId`].
    #[inline]
    #[must_use]
    pub fn extended_framing(&self, id: ExtendedFramingId) -> Option<&ExtendedFramingPlan> {
        self.extended_framing.get(id.as_usize())
    }

    /// Returns the lowered [`ExtendedFramingPlan`] bound to term `id`, if non-default.
    #[inline]
    #[must_use]
    pub fn term_extended_framing(&self, id: NodeId) -> Option<&ExtendedFramingPlan> {
        self.semantic_term(id)
            .and_then(|t| t.framing.extended_framing_id)
            .and_then(|ef_id| self.extended_framing(ef_id))
    }

    /// Resolves a cold [`PropertyIntrospectionPlan`] referenced by [`PropertyIntrospectionId`].
    #[inline]
    #[must_use]
    pub fn property_introspection(
        &self,
        id: PropertyIntrospectionId,
    ) -> Option<&PropertyIntrospectionPlan> {
        self.property_introspection.get(id.as_usize())
    }

    /// Returns the cold [`PropertyIntrospectionPlan`] bound to term `id`, if non-default.
    #[inline]
    #[must_use]
    pub fn term_property_introspection(&self, id: NodeId) -> Option<&PropertyIntrospectionPlan> {
        self.term_introspection_ids
            .get(id.0 as usize)
            .copied()
            .flatten()
            .and_then(|pi_id| self.property_introspection(pi_id))
    }

    /// Returns the static declared character [`EncodingKind`] for `id` (defaults to `UTF-8`).
    #[inline]
    #[must_use]
    pub fn term_encoding(&self, id: NodeId) -> &EncodingKind {
        self.semantic_term(id)
            .map_or(&DEFAULT_UTF8_ENCODING, |t| self.encoding(t.framing.encoding_id))
    }

    /// Resolves an interned [`EscapeSchemeId`] from this schema's escape scheme pool.
    #[inline]
    #[must_use]
    pub fn escape_scheme(&self, id: EscapeSchemeId) -> Option<&CompiledEscapeScheme> {
        self.escape_schemes.get(id.0 as usize)
    }

    /// Returns the lowered [`CompiledEscapeScheme`] bound to term `id`, if any.
    #[inline]
    #[must_use]
    pub fn term_escape_scheme(&self, id: NodeId) -> Option<&CompiledEscapeScheme> {
        self.semantic_term(id)
            .and_then(|t| t.framing.escape_scheme_id)
            .and_then(|es_id| self.escape_scheme(es_id))
    }

    /// Resolves an interned [`NilPlanId`] from this schema's nil plan pool.
    #[inline]
    #[must_use]
    pub fn nil_plan(&self, id: NilPlanId) -> Option<&NilPlan> {
        self.nil_plans.get(id.0 as usize)
    }

    /// Returns the lowered [`NilPlan`] bound to term `id`, if any.
    #[inline]
    #[must_use]
    pub fn term_nil_plan(&self, id: NodeId) -> Option<&NilPlan> {
        self.semantic_term(id)
            .and_then(|t| t.framing.nil_plan_id)
            .and_then(|np_id| self.nil_plan(np_id))
    }

    /// Resolves an interned [`NamespaceEnvId`] into its `(prefix, uri)` slice.
    #[inline]
    #[must_use]
    pub fn namespaces(&self, id: NamespaceEnvId) -> &[(alloc::string::String, alloc::string::String)] {
        self.namespace_envs
            .get(id.0 as usize)
            .map_or(&[], Vec::as_slice)
    }

    /// Returns the in-scope XML namespace slice `(prefix, uri)` for `id`.
    #[inline]
    #[must_use]
    pub fn term_namespaces(&self, id: NodeId) -> &[(alloc::string::String, alloc::string::String)] {
        self.semantic_term(id)
            .map_or(&[], |t| self.namespaces(t.ns_env_id))
    }

    /// Formats an arbitrary element [`QName`](crate::types::QName) using its explicit prefix or
    /// a matching prefix from `term`'s interned SIR namespace environment.
    #[must_use]
    pub fn format_element_qname(
        &self,
        term: &SemanticTerm,
        name: &crate::types::QName,
    ) -> alloc::string::String {
        if let Some(ref p) = name.prefix {
            if !p.is_empty() {
                return alloc::format!("{}:{}", p, name.local_name);
            }
        }
        if let Some(ref ns) = name.namespace {
            if let Some((pfx, _)) = self
                .namespaces(term.ns_env_id)
                .iter()
                .find(|(p, u)| !p.is_empty() && u.as_str() == ns.as_str())
            {
                return alloc::format!("{}:{}", pfx, name.local_name);
            }
        }
        name.local_name.clone()
    }

    /// Formats the [`QName`](crate::types::QName) of term `id` using its explicit prefix or a
    /// matching prefix from its interned SIR namespace environment.
    #[must_use]
    pub fn format_term_qname(&self, id: NodeId) -> Option<alloc::string::String> {
        let term = self.semantic_term(id)?;
        Some(self.format_element_qname(term, &term.name))
    }

    #[inline]
    fn lookup_prop_ns_override(
        &self,
        term_id: NodeId,
        pk: &PropertyKeyName,
    ) -> Option<&[(alloc::string::String, alloc::string::String)]> {
        if self.prop_ns_overrides.is_empty() {
            return None;
        }
        let start = self
            .prop_ns_overrides
            .partition_point(|(nid, _, _)| nid.0 < term_id.0);
        self.prop_ns_overrides
            .get(start..)
            .unwrap_or(&[])
            .iter()
            .take_while(|(nid, _, _)| *nid == term_id)
            .find(|(_, key, _)| key == pk)
            .map(|(_, _, env_id)| self.namespaces(*env_id))
    }

    /// Returns per-property lexical namespace bindings if the property originated in a different scope.
    #[inline]
    #[must_use]
    pub fn term_prop_namespaces(
        &self,
        term_id: NodeId,
        key: impl Into<PropertyKeyName>,
    ) -> &[(alloc::string::String, alloc::string::String)] {
        let pk = key.into();
        self.lookup_prop_ns_override(term_id, &pk)
            .unwrap_or_else(|| self.term_namespaces(term_id))
    }

    /// Returns the effective in-scope namespace slice `(prefix, uri)` for expression `origin`
    /// declared on `term_id`, matching schema compilation binding scope.
    #[must_use]
    pub fn term_origin_namespaces(
        &self,
        term_id: NodeId,
        origin: super::expr_plan::ExprOrigin,
    ) -> &[(alloc::string::String, alloc::string::String)] {
        if let Some(entry) = self.term_expr_entry(term_id, origin) {
            return entry
                .ns_env
                .as_deref()
                .unwrap_or_else(|| self.term_namespaces(term_id));
        }
        if let Some(pk) = origin.property_key_name() {
            if let Some(over) = self.lookup_prop_ns_override(term_id, &pk) {
                return over;
            }
        }
        self.term_namespaces(term_id)
    }

    /// Evaluates lowered facets (or `stringAsXml`) against `val` and pushes formatted validation
    /// errors into `out`. Returns the number of diagnostics dropped if `out` could not grow.
    pub fn push_facet_validation_errors(
        &self,
        term: &SemanticTerm,
        val: &crate::infoset::DfdlValue,
        elem_name: &crate::types::QName,
        byte_pos: Option<usize>,
        out: &mut Vec<DFDLError>,
    ) -> usize {
        let qname = self.format_element_qname(term, elem_name);
        let string_as_xml = term.validation().is_some_and(|v| v.string_as_xml);
        super::validation::push_facet_validation_errors_with(
            &qname,
            string_as_xml,
            term.facets(),
            val,
            byte_pos,
            out,
        )
    }

    /// Validates `val` against lowered `xs:element/@fixed` and pushes a `Validation` error
    /// into `out` on mismatch. Returns `false` if the diagnostic could not be appended.
    pub fn push_fixed_value_validation_error(
        &self,
        term: &SemanticTerm,
        val: &crate::infoset::DfdlValue,
        st: DfdlSimpleType,
        elem_name: &crate::types::QName,
        byte_pos: Option<usize>,
        out: &mut Vec<DFDLError>,
    ) -> bool {
        let qname = self.format_element_qname(term, elem_name);
        super::validation::push_fixed_value_validation_error_with(
            &qname,
            term.fixed_value(),
            val,
            st,
            byte_pos,
            out,
        )
    }

    /// Finds a semantic element term by traversing an [`InfosetPath`](crate::types::InfosetPath)
    /// from schema root.
    #[must_use]
    pub fn find_term_by_path(&self, path: &crate::types::InfosetPath) -> Option<&SemanticTerm> {
        let steps = path.steps();
        if steps.is_empty() {
            return self.root_term();
        }
        let root = self.root_term()?;
        let clean_root = root
            .name
            .local_name
            .split(':')
            .next_back()
            .unwrap_or(&root.name.local_name);

        let mut idx = 0;
        if let Some(first) = steps.first() {
            let clean_first = first.local_name();
            if clean_first == clean_root {
                idx = 1;
            }
        }

        let mut stack: Vec<&SemanticTerm> = alloc::vec![root];
        while idx < steps.len() {
            let step = steps.get(idx)?;
            if step.is_self() {
                idx = idx.saturating_add(1);
                continue;
            }
            if step.is_parent() {
                if stack.len() <= 1 {
                    return None;
                }
                stack.pop();
                idx = idx.saturating_add(1);
                continue;
            }

            let curr_term = *stack.last()?;
            let mut match_ids: Vec<NodeId> = Vec::new();
            let mut visited: Vec<NodeId> = Vec::new();
            crate::schema::ir::path_match::collect_direct_child_element_ids_semantic(
                self,
                curr_term.id,
                step,
                &[],
                self.unqualified_path_step_policy(),
                true,
                &mut visited,
                &mut match_ids,
            );
            let found_id = match_ids.first().copied()?;
            let found = self.semantic_term(found_id)?;
            stack.push(found);
            idx = idx.saturating_add(1);
        }

        stack.last().copied()
    }

    /// Counts total deduplicated entries stored across all SIR format and framing pools
    /// (`encodings`, `escape_schemes`, `nil_plans`, `calendars`, `text_formats`,
    /// `binary_formats`, `static_delims`, `extended_framing`, and `property_introspection`).
    #[must_use]
    pub fn unique_format_pool_entries(&self) -> usize {
        self.encodings
            .len()
            .saturating_add(self.escape_schemes.len())
            .saturating_add(self.nil_plans.len())
            .saturating_add(self.calendars.len())
            .saturating_add(self.text_formats.len())
            .saturating_add(self.binary_formats.len())
            .saturating_add(self.static_delims.len())
            .saturating_add(self.extended_framing.len())
            .saturating_add(self.property_introspection.len())
    }

    /// Test-only helper stripping an entire [`SemanticTerm`] slot to verify fail-fast `InternalInvariant`.
    #[cfg(test)]
    pub(crate) fn clear_term_for_test(&mut self, id: NodeId) {
        if let Some(slot) = self.terms.get_mut(id.0 as usize) {
            *slot = None;
        }
    }

    /// Test-only helper corrupting a simple element's codec slot to verify `verify_invariants` failure detection.
    #[cfg(test)]
    pub(crate) fn clear_codec_plan_for_test(&mut self, id: NodeId) {
        if let Some(Some(term)) = self.terms.get_mut(id.0 as usize) {
            if let SemanticTermKind::SimpleElement {
                is_nillable,
                default_value,
                occurrence,
                validation,
                ..
            } = &term.kind
            {
                term.kind = SemanticTermKind::ComplexElement {
                    child_id: NodeId(0),
                    is_nillable: *is_nillable,
                    default_value: default_value.clone(),
                    occurrence: *occurrence,
                    validation: validation.clone(),
                };
            }
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn branch_matches_qname_for_test(
        &self,
        branch_id: NodeId,
        target: &crate::types::QName,
    ) -> bool {
        super::choice::branch_matches_qname_for_test(&self.terms, branch_id, target)
    }

    /// Test-only helper mutating a [`SemanticTerm`] slot in place for negative invariant verification.
    #[cfg(test)]
    pub(crate) fn mutate_semantic_term_for_test<F: FnOnce(&mut SemanticTerm)>(
        &mut self,
        id: NodeId,
        f: F,
    ) {
        if let Some(Some(sem)) = self.terms.get_mut(id.0 as usize) {
            f(sem);
        }
    }

    /// Test-only helper mutating a [`TermExprPlan`] slot (pushing a mutable entry if needed) for negative invariant verification.
    #[cfg(test)]
    pub(crate) fn mutate_expr_plan_for_test<F: FnOnce(&mut TermExprPlan)>(
        &mut self,
        id: NodeId,
        f: F,
    ) {
        let ep_id_opt = self.semantic_term(id).and_then(|t| t.expr_plan_id);
        let target_id = match ep_id_opt {
            Some(pid) => pid,
            None => {
                let Ok(idx) = u32::try_from(self.expr_plans.len()) else {
                    return;
                };
                self.expr_plans.push(TermExprPlan::EMPTY);
                let pid = TermExprPlanId(idx);
                if let Some(Some(sem)) = self.terms.get_mut(id.0 as usize) {
                    sem.expr_plan_id = Some(pid);
                }
                pid
            }
        };
        if let Some(ep) = self.expr_plans.get_mut(target_id.as_usize()) {
            f(ep);
        }
    }

    /// Test-only helper mutating `expr_inventory` in place for negative invariant verification.
    #[cfg(test)]
    pub(crate) fn mutate_expr_inventory_for_test<
        F: FnOnce(&mut Vec<super::expr_plan::CompiledExprEntry>),
    >(
        &mut self,
        f: F,
    ) {
        f(&mut self.expr_inventory);
    }

    /// Test-only helper overriding `capabilities` for negative invariant verification.
    #[cfg(test)]
    pub(crate) fn set_capabilities_for_test(&mut self, caps: SchemaCapabilities) {
        self.capabilities = caps;
    }
}

/// Explicit HIR-to-SIR lowering driver converting an HIR [`CompiledSchema`] into a standalone
/// [`SemanticSchema`] without coupling HIR storage to runtime SIR plans.
#[derive(Debug, Clone, Copy, Default)]
pub struct SemanticLowerer;

impl SemanticLowerer {
    /// Consumes an HIR [`CompiledSchema`], lowers all SIR plans, verifies SIR invariants and
    /// SIR-level semantic rules, transfers metadata/warnings, and returns [`SemanticSchema`].
    pub fn lower(hir: CompiledSchema) -> DFDLResult<SemanticSchema> {
        let mut semantic = SemanticSchema::try_lower_with_context(
            hir.root_element_id(),
            hir.terms(),
            hir.variable_map(),
            hir.unqualified_path_step_policy(),
        )?;
        semantic.verify_invariants(hir.terms())?;
        crate::schema::builder::validate_sir_semantic_parts(&hir, &semantic)?;
        let tunables = SemanticSchema::tunables_from_hir(&hir);
        let parts = hir.into_parts();
        semantic.set_schema_metadata(tunables, parts.warnings, parts.source_name);
        Ok(semantic)
    }

    /// Borrows an HIR [`CompiledSchema`], lowers all SIR plans, verifies SIR invariants and
    /// SIR-level semantic rules, and returns a standalone [`SemanticSchema`].
    pub fn lower_ref(hir: &CompiledSchema) -> DFDLResult<SemanticSchema> {
        let mut semantic = SemanticSchema::try_lower_with_context(
            hir.root_element_id(),
            hir.terms(),
            hir.variable_map(),
            hir.unqualified_path_step_policy(),
        )?;
        semantic.verify_invariants(hir.terms())?;
        crate::schema::builder::validate_sir_semantic_parts(hir, &semantic)?;
        semantic.set_schema_metadata(
            SemanticSchema::tunables_from_hir(hir),
            hir.warnings().to_vec(),
            hir.source_name().map(alloc::string::String::from),
        );
        Ok(semantic)
    }

    /// Consumes an HIR [`CompiledSchema`], lowers to [`SemanticSchema`], and executes static XPath
    /// query-style path and expression-signature validation across all enclosing contexts (`SIR-04`).
    pub fn lower_with_path_validation(
        hir: CompiledSchema,
    ) -> Result<SemanticSchema, (DFDLError, Vec<alloc::string::String>)> {
        let mut semantic = match SemanticSchema::try_lower_with_context(
            hir.root_element_id(),
            hir.terms(),
            hir.variable_map(),
            hir.unqualified_path_step_policy(),
        ) {
            Ok(s) => s,
            Err(err) => return Err((err, hir.into_warnings())),
        };
        if let Err(err) = semantic.verify_invariants(hir.terms()) {
            return Err((err, hir.into_warnings()));
        }
        if let Err(err) = crate::schema::builder::validate_sir_semantic_parts(&hir, &semantic) {
            return Err((err, hir.into_warnings()));
        }
        semantic.set_schema_metadata(
            SemanticSchema::tunables_from_hir(&hir),
            hir.warnings().to_vec(),
            hir.source_name().map(alloc::string::String::from),
        );
        if let Err(err) = hir.validate_query_style_paths(&mut semantic) {
            return Err((err, semantic.into_warnings()));
        }
        Ok(semantic)
    }

    /// Borrows an HIR [`CompiledSchema`], lowers to [`SemanticSchema`], and executes static XPath
    /// query-style path and expression-signature validation without consuming `hir`.
    pub fn lower_ref_with_path_validation(
        hir: &CompiledSchema,
    ) -> Result<SemanticSchema, (DFDLError, Vec<alloc::string::String>)> {
        let mut semantic = Self::lower_ref(hir).map_err(|err| (err, hir.warnings().to_vec()))?;
        if let Err(err) = hir.validate_query_style_paths(&mut semantic) {
            return Err((err, semantic.into_warnings()));
        }
        Ok(semantic)
    }

    /// Test-only lenient lowering for synthetic or intentionally malformed fixtures created via
    /// [`CompiledSchema::new_for_test`].
    #[cfg(test)]
    #[must_use]
    pub(crate) fn lower_for_test(hir: &CompiledSchema) -> SemanticSchema {
        let mut semantic = SemanticSchema::try_lower_with_context(
            hir.root_element_id(),
            hir.terms(),
            hir.variable_map(),
            hir.unqualified_path_step_policy(),
        )
        .unwrap_or_default();
        semantic.set_schema_metadata(
            SemanticSchema::tunables_from_hir(hir),
            hir.warnings().to_vec(),
            hir.source_name().map(alloc::string::String::from),
        );
        semantic
    }
}

fn codec_matches_simple_type(codec: &PhysicalCodecPlan, st: DfdlSimpleType) -> bool {
    match codec {
        PhysicalCodecPlan::BinaryStandardInt { simple_type, .. }
        | PhysicalCodecPlan::BinaryDecimalOrBigInt { simple_type, .. }
        | PhysicalCodecPlan::BinaryPacked { simple_type, .. }
        | PhysicalCodecPlan::BinaryBcd { simple_type, .. }
        | PhysicalCodecPlan::BinaryCalendar { simple_type, .. }
        | PhysicalCodecPlan::TextNumber { simple_type, .. }
        | PhysicalCodecPlan::TextCalendar { simple_type, .. } => *simple_type == st,
        PhysicalCodecPlan::BinaryFloat { is_double, .. } => {
            (*is_double && st == DfdlSimpleType::Double)
                || (!*is_double && st == DfdlSimpleType::Float)
        }
        PhysicalCodecPlan::BinaryBoolean { .. } | PhysicalCodecPlan::TextBoolean { .. } => {
            st == DfdlSimpleType::Boolean
        }
        PhysicalCodecPlan::BinaryHex { .. } | PhysicalCodecPlan::TextHexBinary { .. } => {
            st == DfdlSimpleType::HexBinary
        }
        PhysicalCodecPlan::BinaryString { .. } | PhysicalCodecPlan::TextString { .. } => {
            st == DfdlSimpleType::String
        }
        PhysicalCodecPlan::RepType {
            logical_type,
            rep_simple_type,
            wire_plan,
        } => {
            *logical_type == st
                && rep_simple_type.is_none_or(|rst| codec_matches_simple_type(wire_plan, rst))
        }
    }
}

fn group_ref_has_cycle(terms: &[CompiledTerm], start: NodeId) -> bool {
    let mut visited = Vec::new();
    let mut cur = start;
    while visited.len() <= terms.len() {
        if visited.contains(&cur) {
            return true;
        }
        visited.push(cur);
        match find_term(terms, cur).map(|t| &t.kind) {
            Some(TermKind::GroupRef(next)) => cur = *next,
            _ => return false,
        }
    }
    true
}

/// Resolves a term by `NodeId`, using O(1) index fast-path when IDs match indices.
#[inline]
fn find_term(terms: &[CompiledTerm], id: NodeId) -> Option<&CompiledTerm> {
    if let Some(t) = terms.get(id.0 as usize) {
        if t.id == id {
            return Some(t);
        }
    }
    terms.iter().find(|t| t.id == id)
}

/// Returns `true` when a term's own properties may trigger unparse suspension.
fn has_local_suspension_props(props: &ResolvedProperties) -> bool {
    // Match historical unparser suspension rules: `nil_value_prop` expressions do not trigger
    // separate unparse suspension entries unless another suspension-inducing property is present.
    let is_expr_str = |raw_opt: Option<&str>| -> bool {
        raw_opt.is_some_and(|s| {
            matches!(
                crate::expr::PropertySyntax::parse(s),
                crate::expr::PropertySyntax::Expression(_)
            )
        })
    };
    props.output_value_calc_prop.is_some()
        || !props.set_variables_compiled.is_empty()
        || !props.new_variable_instances_compiled.is_empty()
        || props.encoding_prop.is_expression()
        || props.byte_order_prop.is_expression()
        || props.length_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.occurs_count_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.initiator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.terminator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.separator_prop.as_ref().is_some_and(DfdlProp::is_expression)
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

/// Checks whether a term can legally produce zero infoset events during unparsing (§9.4.2, §15.1.3).
fn compute_can_be_empty(
    terms: &[CompiledTerm],
    term_id: NodeId,
    depth: usize,
    visited: &mut Vec<NodeId>,
    done: &mut [bool],
    out: &mut [bool],
) -> DFDLResult<(bool, bool)> {
    if depth > MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH during empty-footprint lowering",
        ));
    }
    let slot = term_id.0 as usize;
    if done.get(slot).copied().unwrap_or(false) {
        return Ok((out.get(slot).copied().unwrap_or(false), false));
    }
    if visited.contains(&term_id) {
        return Ok((false, true));
    }
    let Some(term) = find_term(terms, term_id) else {
        return Ok((false, false));
    };
    visited.push(term_id);
    let mut hit_cycle = false;
    let next_depth = depth.saturating_add(1);
    let empty_ok = match &term.kind {
        TermKind::Element(el) => {
            if el.min_occurs == 0 {
                true
            } else if term.properties.input_value_calc_prop.is_some() {
                false
            } else if term.properties.output_value_calc_prop.is_some() {
                true
            } else if term.properties.occurs_count_kind == OccursCountKind::Expression {
                false
            } else {
                let eff_def = el
                    .default_value
                    .as_ref()
                    .or_else(|| term.properties.fixed_value());
                if (el.is_nillable && term.properties.use_nil_for_default()) || eff_def.is_some() {
                    true
                } else {
                    match el.type_ir {
                        CompiledType::Complex(complex_id) => {
                            let (res, cyc) = compute_can_be_empty(
                                terms,
                                complex_id,
                                next_depth,
                                visited,
                                done,
                                out,
                            )?;
                            hit_cycle |= cyc;
                            res
                        }
                        CompiledType::Simple(_) => false,
                    }
                }
            }
        }
        TermKind::Sequence(seq) => {
            let mut all = true;
            for &m_id in &seq.members {
                let (res, cyc) =
                    compute_can_be_empty(terms, m_id, next_depth, visited, done, out)?;
                hit_cycle |= cyc;
                if !res {
                    all = false;
                    break;
                }
            }
            all
        }
        TermKind::Choice(ch) => {
            let mut any = false;
            for &b_id in &ch.branches {
                let (res, cyc) =
                    compute_can_be_empty(terms, b_id, next_depth, visited, done, out)?;
                hit_cycle |= cyc;
                if res {
                    any = true;
                    break;
                }
            }
            any
        }
        TermKind::GroupRef(target_id) => {
            let (res, cyc) =
                compute_can_be_empty(terms, *target_id, next_depth, visited, done, out)?;
            hit_cycle |= cyc;
            res
        }
    };
    let _ = visited.pop();
    if !hit_cycle {
        if let Some(d) = done.get_mut(slot) {
            *d = true;
        }
        if let Some(o) = out.get_mut(slot) {
            *o = empty_ok;
        }
    }
    Ok((empty_ok, hit_cycle))
}

/// Checks whether a term has zero visible infoset footprint when matching choice branch starts.
fn compute_skippable_for_choice_match(
    terms: &[CompiledTerm],
    term_id: NodeId,
    depth: usize,
    visited: &mut Vec<NodeId>,
    done: &mut [bool],
    out: &mut [bool],
) -> DFDLResult<(bool, bool)> {
    if depth > MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH during choice-match lowering",
        ));
    }
    let slot = term_id.0 as usize;
    if done.get(slot).copied().unwrap_or(false) {
        return Ok((out.get(slot).copied().unwrap_or(false), false));
    }
    if visited.contains(&term_id) {
        return Ok((false, true));
    }
    let Some(term) = find_term(terms, term_id) else {
        return Ok((false, false));
    };
    if term.properties.is_hidden {
        if let Some(d) = done.get_mut(slot) {
            *d = true;
        }
        if let Some(o) = out.get_mut(slot) {
            *o = true;
        }
        return Ok((true, false));
    }
    visited.push(term_id);
    let mut hit_cycle = false;
    let next_depth = depth.saturating_add(1);
    let skip = match &term.kind {
        TermKind::Element(_) => false,
        TermKind::Sequence(seq) => {
            let mut all = true;
            for &m_id in &seq.members {
                let (res, cyc) = compute_skippable_for_choice_match(
                    terms,
                    m_id,
                    next_depth,
                    visited,
                    done,
                    out,
                )?;
                hit_cycle |= cyc;
                if !res {
                    all = false;
                    break;
                }
            }
            all
        }
        TermKind::Choice(ch) => {
            let mut any = false;
            for &b_id in &ch.branches {
                let (res, cyc) = compute_skippable_for_choice_match(
                    terms,
                    b_id,
                    next_depth,
                    visited,
                    done,
                    out,
                )?;
                hit_cycle |= cyc;
                if res {
                    any = true;
                    break;
                }
            }
            any
        }
        TermKind::GroupRef(g_id) => {
            let (res, cyc) = compute_skippable_for_choice_match(
                terms,
                *g_id,
                next_depth,
                visited,
                done,
                out,
            )?;
            hit_cycle |= cyc;
            res
        }
    };
    let _ = visited.pop();
    if !hit_cycle {
        if let Some(d) = done.get_mut(slot) {
            *d = true;
        }
        if let Some(o) = out.get_mut(slot) {
            *o = skip;
        }
    }
    Ok((skip, hit_cycle))
}

/// Checks if every `BinaryBoolean` rep value fits in `bits` and does not collide (avoiding hidden SDEs).
fn boolean_reps_valid_for_bits(
    true_rep: BinaryBooleanRep,
    false_rep: BinaryBooleanRep,
    bits: usize,
) -> bool {
    let fits = |rep: BinaryBooleanRep| -> Option<Option<u64>> {
        match rep {
            BinaryBooleanRep::Value(v) => {
                if v < 0 || v > i64::from(u32::MAX) {
                    return None;
                }
                let u = v as u64;
                if bits < 32 {
                    let limit = 1u64.checked_shl(bits as u32)?;
                    if u >= limit {
                        return None;
                    }
                }
                Some(Some(u))
            }
            BinaryBooleanRep::NotSpecified | BinaryBooleanRep::Empty => Some(None),
        }
    };
    let (Some(t), Some(f)) = (fits(true_rep), fits(false_rep)) else {
        return false;
    };
    !matches!((t, f), (Some(tv), Some(fv)) if tv == fv)
}

/// Cycle-safe, depth-bounded memoized lowering for `term_id` and its descendants.
#[allow(clippy::too_many_arguments)]
fn lower_term_recursive(
    terms: &[CompiledTerm],
    term_id: NodeId,
    depth: usize,
    codecs: &[Option<PhysicalCodecPlan>],
    framings: &[Option<FramingPlan>],
    local_effects: &[EffectFlags],
    can_be_empty: &[bool],
    visiting: &mut [bool],
    computed: &mut [bool],
    analyses: &mut [TermAnalysis],
) -> DFDLResult<TermAnalysis> {
    if depth > MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH during term lowering",
        ));
    }
    let slot = term_id.0 as usize;
    if computed.get(slot).copied().unwrap_or(false) {
        if let Some(a) = analyses.get(slot) {
            return Ok(a.clone());
        }
    }
    if visiting.get(slot).copied().unwrap_or(false) {
        // Recursive schema cycle (only possible in malformed/manually mutated graphs): fail closed.
        return Ok(TermAnalysis::new(
            false,
            false,
            false,
            false,
            Presence::VariableOrNillable,
            BitLengthBounds::Range { min: 0, max: None },
            EffectFlags::NONE,
            EffectFlags::NONE,
            false,
            None,
        ));
    }
    let Some(term) = find_term(terms, term_id) else {
        return Ok(TermAnalysis::new(
            false,
            false,
            false,
            false,
            Presence::VariableOrNillable,
            BitLengthBounds::Range { min: 0, max: None },
            EffectFlags::NONE,
            EffectFlags::NONE,
            false,
            None,
        ));
    };

    if let Some(v) = visiting.get_mut(slot) {
        *v = true;
    }

    let props = &term.properties;
    let default_framing = FramingPlan::from_term(term);
    let framing = framings
        .get(slot)
        .and_then(Option::as_ref)
        .unwrap_or(&default_framing);
    let local_eff = local_effects.get(slot).copied().unwrap_or(EffectFlags::NONE);
    let can_be_empty_flag = can_be_empty.get(slot).copied().unwrap_or(false);
    let presence = if props.input_value_calc_prop.is_some() {
        Presence::Calculated
    } else if let TermKind::Element(ref elem) = term.kind {
        if elem.min_occurs == 1 && elem.max_occurs == Some(1) && !elem.is_nillable {
            Presence::RequiredSingle
        } else {
            Presence::VariableOrNillable
        }
    } else {
        Presence::RequiredSingle
    };

    let framing_implies_rep = framing.implies_representation();
    let local_suspends = has_local_suspension_props(props);
    let mut subtree_eff = local_eff;
    let mut child_has_rep = false;
    let mut child_requires_rep = false;
    let mut child_has_zero_repr_work = false;
    let mut child_suspends = false;
    let next_depth = depth.saturating_add(1);

    let (bit_length, constant_bits) = match &term.kind {
        TermKind::Element(elem) => match elem.type_ir {
            CompiledType::Simple(_) => {
                child_has_rep = true;
                child_requires_rep = true;
                let codec_opt = codecs.get(slot).and_then(Option::as_ref);
                compute_simple_bounds_and_constant(props, framing, local_eff, codec_opt)
            }
            CompiledType::Complex(child_id) => {
                let child = lower_term_recursive(
                    terms,
                    child_id,
                    next_depth,
                    codecs,
                    framings,
                    local_effects,
                    can_be_empty,
                    visiting,
                    computed,
                    analyses,
                )?;
                subtree_eff = subtree_eff.union(child.subtree_effects);
                child_suspends = child.can_suspend;
                let explicit_complex_len = matches!(
                    framing.content_boundary,
                    ContentBoundary::ExplicitExpr(_)
                        | ContentBoundary::ExplicitUnspecified
                        | ContentBoundary::FixedBits(_)
                        | ContentBoundary::FixedChars(_)
                        | ContentBoundary::Prefixed
                        | ContentBoundary::Pattern
                );
                child_has_rep = explicit_complex_len || child.has_representation;
                child_requires_rep = explicit_complex_len || child.requires_representation;
                child_has_zero_repr_work = child.has_required_zero_repr_work;

                compute_complex_element_bounds(
                    terms,
                    props,
                    framing,
                    framings,
                    elem.is_nillable,
                    child_id,
                    &child,
                    local_eff,
                    subtree_eff,
                )
            }
        },
        TermKind::Sequence(seq) => {
            let mut sum_min = 0usize;
            let mut sum_max: Option<usize> = Some(0);
            let mut const_sum: Option<usize> = if props.sequence_kind == SequenceKind::Ordered
                && framing.has_no_delimiter_or_skip_framing()
                && !local_eff.intersects(DISALLOWED_CONST_LEN_EFFECTS)
                && framing.content_boundary == ContentBoundary::Implicit
            {
                Some(0)
            } else {
                None
            };

            for &member_id in &seq.members {
                let member = lower_term_recursive(
                    terms,
                    member_id,
                    next_depth,
                    codecs,
                    framings,
                    local_effects,
                    can_be_empty,
                    visiting,
                    computed,
                    analyses,
                )?;
                subtree_eff = subtree_eff.union(member.subtree_effects);
                child_has_rep |= member.has_representation;
                child_suspends |= member.can_suspend;

                let member_term = find_term(terms, member_id);
                let member_is_optional_elem = matches!(
                    member_term,
                    Some(CompiledTerm {
                        kind: TermKind::Element(me),
                        ..
                    }) if me.min_occurs == 0
                );
                if !member_is_optional_elem {
                    child_requires_rep |= member.requires_representation;
                    child_has_zero_repr_work |= member.has_required_zero_repr_work;
                }

                let member_term = find_term(terms, member_id);
                let member_framing = framings.get(member_id.0 as usize).and_then(Option::as_ref);
                let (min_mult, max_mult, member_offset_ok) = if let Some(mt) = member_term {
                    let ok = member_framing.is_some_and(|mf| {
                        mf.is_offset_invariant_aligned() && mf.has_no_delimiter_or_skip_framing()
                    });
                    match mt.kind {
                        TermKind::Element(ref me) => (me.min_occurs, me.max_occurs, ok),
                        _ => (1, Some(1), ok),
                    }
                } else {
                    (0, None, false)
                };

                sum_min = sum_min.saturating_add(member.bit_length.min_bits().saturating_mul(min_mult));
                sum_max = match (sum_max, member.bit_length.max_bits(), max_mult) {
                    (Some(cur), Some(m_max), Some(mult)) => {
                        m_max.checked_mul(mult).and_then(|v| cur.checked_add(v))
                    }
                    _ => None,
                };

                const_sum = if let (Some(acc), Some(m_const), true) = (
                    const_sum,
                    member.constant_content_and_value_bits(),
                    member.presence == Presence::RequiredSingle
                        && member_offset_ok
                        && !member.can_suspend,
                ) {
                    acc.checked_add(m_const)
                } else {
                    None
                };
            }

            if !framing.has_no_delimiter_or_skip_framing()
                || !framing.is_offset_invariant_aligned()
                || has_dynamic_expression_props(props)
            {
                const_sum = None;
                sum_max = None;
            }
            if subtree_eff.intersects(DISALLOWED_CONST_LEN_EFFECTS) {
                const_sum = None;
            }
            let bounds = match (const_sum, sum_max) {
                (Some(exact), _) => BitLengthBounds::Exact(exact),
                (None, Some(max))
                    if min_eq_max_static(props, framing, &seq.members, framings, analyses)
                        && sum_min == max =>
                {
                    BitLengthBounds::Exact(max)
                }
                (None, max) => BitLengthBounds::Range { min: sum_min, max },
            };
            (bounds, const_sum)
        }
        TermKind::Choice(choice) => {
            let mut min_bits = usize::MAX;
            let mut max_bits: Option<usize> = Some(0);
            let mut common_exact: Option<usize> = None;
            let mut all_exact_same = !choice.branches.is_empty();
            let mut all_branches_require_rep = !choice.branches.is_empty();
            let mut all_branches_zero_repr_work = !choice.branches.is_empty();

            for (idx, &branch_id) in choice.branches.iter().enumerate() {
                let br = lower_term_recursive(
                    terms,
                    branch_id,
                    next_depth,
                    codecs,
                    framings,
                    local_effects,
                    can_be_empty,
                    visiting,
                    computed,
                    analyses,
                )?;
                subtree_eff = subtree_eff.union(br.subtree_effects);
                child_has_rep |= br.has_representation;
                child_suspends |= br.can_suspend;

                let branch_is_optional_elem = matches!(
                    find_term(terms, branch_id),
                    Some(CompiledTerm {
                        kind: TermKind::Element(be),
                        ..
                    }) if be.min_occurs == 0
                );
                if branch_is_optional_elem {
                    all_branches_require_rep = false;
                    all_branches_zero_repr_work = false;
                } else {
                    all_branches_require_rep &= br.requires_representation;
                    all_branches_zero_repr_work &= br.has_required_zero_repr_work;
                }

                min_bits = min_bits.min(br.bit_length.min_bits());
                max_bits = match (max_bits, br.bit_length.max_bits()) {
                    (Some(cur), Some(bmax)) => Some(cur.max(bmax)),
                    _ => None,
                };
                match (idx, br.bit_length.exact(), common_exact) {
                    (0, Some(b), _) => common_exact = Some(b),
                    (_, Some(b), Some(prev)) if b == prev => {}
                    _ => all_exact_same = false,
                }
            }
            if choice.branches.is_empty() {
                min_bits = 0;
            }
            let bounds = if all_exact_same
                && framing.has_no_delimiter_or_skip_framing()
                && framing.content_boundary == ContentBoundary::Implicit
            {
                if let Some(exact) = common_exact {
                    BitLengthBounds::Exact(exact)
                } else {
                    BitLengthBounds::Range {
                        min: min_bits,
                        max: max_bits,
                    }
                }
            } else {
                BitLengthBounds::Range {
                    min: min_bits,
                    max: max_bits,
                }
            };
            child_requires_rep = all_branches_require_rep;
            child_has_zero_repr_work = all_branches_zero_repr_work;
            (bounds, None)
        }
        TermKind::GroupRef(target_id) => {
            let target = lower_term_recursive(
                terms,
                *target_id,
                next_depth,
                codecs,
                framings,
                local_effects,
                can_be_empty,
                visiting,
                computed,
                analyses,
            )?;
            subtree_eff = subtree_eff.union(target.subtree_effects);
            child_has_rep = target.has_representation;
            child_requires_rep = target.requires_representation;
            child_has_zero_repr_work = target.has_required_zero_repr_work;
            child_suspends = target.can_suspend;

            let framing_clean =
                framing.has_no_delimiter_or_skip_framing() && framing.is_offset_invariant_aligned();
            let target_offset_ok = framings
                .get(target_id.0 as usize)
                .and_then(Option::as_ref)
                .is_some_and(FramingPlan::is_offset_invariant_aligned);
            let const_bits = if framing_clean
                && target_offset_ok
                && !local_suspends
                && !subtree_eff.intersects(DISALLOWED_CONST_LEN_EFFECTS)
                && target.presence == Presence::RequiredSingle
            {
                target.constant_content_and_value_bits()
            } else {
                None
            };
            let bounds = if framing_clean {
                target.bit_length
            } else {
                BitLengthBounds::Range {
                    min: target.bit_length.min_bits(),
                    max: None,
                }
            };
            (bounds, const_bits)
        }
    };

    let has_representation = if props.input_value_calc_prop.is_some() {
        false
    } else if framing_implies_rep {
        true
    } else {
        child_has_rep
    };

    let requires_representation = if props.input_value_calc_prop.is_some() {
        false
    } else if framing.leading_skip_bits > 0
        || framing.trailing_skip_bits > 0
        || !framing.initiator.is_none()
        || !framing.terminator.is_none()
    {
        true
    } else {
        child_requires_rep
    };

    let has_required_zero_repr_work = if props.input_value_calc_prop.is_some() {
        true
    } else {
        child_has_zero_repr_work
    };

    let can_suspend = local_suspends || child_suspends;

    let final_bounds = if props.input_value_calc_prop.is_some() {
        BitLengthBounds::Exact(0)
    } else {
        bit_length
    };
    let final_const = if props.input_value_calc_prop.is_some() {
        None
    } else {
        constant_bits
    };

    let analysis = TermAnalysis::new(
        has_representation,
        requires_representation,
        has_required_zero_repr_work,
        can_suspend,
        presence,
        final_bounds,
        local_eff,
        subtree_eff,
        can_be_empty_flag,
        final_const,
    );

    if let Some(v) = visiting.get_mut(slot) {
        *v = false;
    }
    if let Some(c) = computed.get_mut(slot) {
        *c = true;
    }
    if let Some(dst) = analyses.get_mut(slot) {
        *dst = analysis.clone();
    }
    Ok(analysis)
}

/// Checks if every sequence member is `RequiredSingle` with no delimiters or dynamic expressions.
fn min_eq_max_static(
    seq_props: &ResolvedProperties,
    seq_framing: &FramingPlan,
    members: &[NodeId],
    framings: &[Option<FramingPlan>],
    analyses: &[TermAnalysis],
) -> bool {
    seq_props.sequence_kind == SequenceKind::Ordered
        && seq_framing.has_no_delimiter_or_skip_framing()
        && seq_framing.is_offset_invariant_aligned()
        && members.iter().all(|&mid| {
            analyses
                .get(mid.0 as usize)
                .is_some_and(|a| a.presence == Presence::RequiredSingle)
                && framings
                    .get(mid.0 as usize)
                    .and_then(Option::as_ref)
                    .is_some_and(|mf| {
                        mf.has_no_delimiter_or_skip_framing() && mf.is_offset_invariant_aligned()
                    })
        })
}

/// Computes bit-length bounds from a wire [`PhysicalCodecPlan`] and element [`FramingPlan`].
fn compute_wire_codec_bounds(
    codec: &PhysicalCodecPlan,
    framing: &FramingPlan,
) -> BitLengthBounds {
    match codec {
        PhysicalCodecPlan::BinaryStandardInt {
            implicit_bits,
            explicit_bits,
            dynamic_length,
            ..
        } => {
            if *dynamic_length {
                BitLengthBounds::Range {
                    min: 0,
                    max: Some(*implicit_bits as usize),
                }
            } else {
                BitLengthBounds::Exact(explicit_bits.unwrap_or(*implicit_bits as usize))
            }
        }
        PhysicalCodecPlan::BinaryFloat {
            is_double,
            explicit_bits,
            dynamic_length,
            ..
        } => {
            let natural = if *is_double { 64 } else { 32 };
            if *dynamic_length {
                BitLengthBounds::Range {
                    min: 0,
                    max: Some(natural),
                }
            } else {
                BitLengthBounds::Exact(explicit_bits.unwrap_or(natural))
            }
        }
        PhysicalCodecPlan::BinaryBoolean {
            explicit_bits,
            dynamic_length,
            ..
        } => {
            if *dynamic_length {
                BitLengthBounds::Range {
                    min: 0,
                    max: Some(32),
                }
            } else {
                BitLengthBounds::Exact(explicit_bits.unwrap_or(32))
            }
        }
        PhysicalCodecPlan::BinaryHex {
            explicit_bits,
            dynamic_length,
            ..
        }
        | PhysicalCodecPlan::BinaryDecimalOrBigInt {
            explicit_bits,
            dynamic_length,
            ..
        } => {
            if !*dynamic_length {
                if let Some(bits) = explicit_bits {
                    BitLengthBounds::Exact(*bits)
                } else {
                    BitLengthBounds::Range { min: 0, max: None }
                }
            } else {
                BitLengthBounds::Range { min: 0, max: None }
            }
        }
        PhysicalCodecPlan::BinaryCalendar { rep, .. } => {
            if let Some(bits) = framing.explicit_bits() {
                BitLengthBounds::Exact(bits)
            } else if framing.content_boundary == ContentBoundary::Implicit {
                match rep {
                    BinaryCalendarRep::BinarySeconds => BitLengthBounds::Exact(32),
                    BinaryCalendarRep::BinaryMilliseconds => BitLengthBounds::Exact(64),
                    BinaryCalendarRep::Packed
                    | BinaryCalendarRep::Bcd
                    | BinaryCalendarRep::Ibm4690Packed => BitLengthBounds::Range { min: 0, max: None },
                }
            } else {
                BitLengthBounds::Range { min: 0, max: None }
            }
        }
        PhysicalCodecPlan::BinaryPacked { .. } | PhysicalCodecPlan::BinaryBcd { .. } => {
            if let Some(bits) = framing.explicit_bits() {
                BitLengthBounds::Exact(bits)
            } else {
                BitLengthBounds::Range { min: 0, max: None }
            }
        }
        PhysicalCodecPlan::BinaryString { explicit_bits } => {
            if let Some(bits) = explicit_bits {
                BitLengthBounds::Exact(*bits)
            } else {
                BitLengthBounds::Range { min: 0, max: None }
            }
        }
        PhysicalCodecPlan::TextString {
            fixed_bit_length, ..
        } => {
            if let Some(bits) = fixed_bit_length {
                BitLengthBounds::Exact(*bits)
            } else {
                BitLengthBounds::Range { min: 0, max: None }
            }
        }
        PhysicalCodecPlan::TextNumber { .. }
        | PhysicalCodecPlan::TextBoolean { .. }
        | PhysicalCodecPlan::TextCalendar { .. }
        | PhysicalCodecPlan::TextHexBinary { .. } => BitLengthBounds::Range { min: 0, max: None },
        PhysicalCodecPlan::RepType { wire_plan, .. } => {
            compute_wire_codec_bounds(wire_plan, framing)
        }
    }
}

/// Computes static bounds and sound `constant_content_and_value_bits` for a simple element.
fn compute_simple_bounds_and_constant(
    props: &ResolvedProperties,
    framing: &FramingPlan,
    local_effects: EffectFlags,
    codec_opt: Option<&PhysicalCodecPlan>,
) -> (BitLengthBounds, Option<usize>) {
    if props.input_value_calc_prop.is_some() {
        return (BitLengthBounds::Exact(0), None);
    }
    let Some(codec) = codec_opt else {
        return (BitLengthBounds::Range { min: 0, max: None }, None);
    };

    let bounds = compute_wire_codec_bounds(codec, framing);

    // Only binary fixed-width scalar codecs where `valueLength == contentLength` without padding,
    // delimiters, effects, or suppressed range checks qualify for O(1) constant measurement.
    let effects_ok = !local_effects.intersects(DISALLOWED_CONST_LEN_EFFECTS)
        && framing.has_no_delimiter_or_skip_framing()
        && matches!(
            framing.content_boundary,
            ContentBoundary::FixedBits(_) | ContentBoundary::Implicit
        );

    let constant_bits = if effects_ok {
        match codec {
            PhysicalCodecPlan::BinaryStandardInt {
                signed,
                implicit_bits,
                explicit_bits,
                dynamic_length: false,
                ..
            } => {
                let n = explicit_bits.unwrap_or(*implicit_bits as usize);
                if n > 0 && n <= (*implicit_bits as usize) && !(*signed && n == 1) {
                    Some(n)
                } else {
                    None
                }
            }
            PhysicalCodecPlan::BinaryFloat {
                is_double,
                float_rep: RuntimeValue::Static(BinaryFloatRep::Ieee),
                explicit_bits,
                dynamic_length: false,
                ..
            } => {
                let natural = if *is_double { 64 } else { 32 };
                let n = explicit_bits.unwrap_or(natural);
                (n == natural).then_some(n)
            }
            PhysicalCodecPlan::BinaryBoolean {
                true_rep,
                false_rep,
                explicit_bits,
                dynamic_length: false,
                ..
            } => {
                let n = explicit_bits.unwrap_or(32);
                ((1..=32).contains(&n) && boolean_reps_valid_for_bits(*true_rep, *false_rep, n))
                    .then_some(n)
            }
            _ => None,
        }
    } else {
        None
    };

    (bounds, constant_bits)
}

/// Computes static bounds and sound `constant_content_and_value_bits` for a complex element.
#[allow(clippy::too_many_arguments)]
fn compute_complex_element_bounds(
    _terms: &[CompiledTerm],
    _props: &ResolvedProperties,
    framing: &FramingPlan,
    framings: &[Option<FramingPlan>],
    is_nillable: bool,
    child_id: NodeId,
    child: &TermAnalysis,
    local_effects: EffectFlags,
    subtree_effects: EffectFlags,
) -> (BitLengthBounds, Option<usize>) {
    if let Some(bits) = framing.explicit_bits() {
        return (BitLengthBounds::Exact(bits), None);
    }

    let bounds = if framing.has_no_delimiter_or_skip_framing()
        && framing.is_offset_invariant_aligned()
        && matches!(
            framing.content_boundary,
            ContentBoundary::Implicit | ContentBoundary::Prefixed
        ) {
        child.bit_length
    } else {
        BitLengthBounds::Range {
            min: child.bit_length.min_bits(),
            max: None,
        }
    };

    let child_offset_ok = framings
        .get(child_id.0 as usize)
        .and_then(Option::as_ref)
        .is_some_and(FramingPlan::is_offset_invariant_aligned);
    let can_const_prefix = !is_nillable
        && !child.can_suspend
        && !local_effects.intersects(DISALLOWED_CONST_LEN_EFFECTS)
        && !subtree_effects.intersects(DISALLOWED_CONST_LEN_EFFECTS)
        && framing.has_no_delimiter_or_skip_framing()
        && child_offset_ok
        && matches!(
            framing.content_boundary,
            ContentBoundary::Implicit | ContentBoundary::Prefixed
        )
        && child.presence == Presence::RequiredSingle;

    let const_bits = if can_const_prefix {
        child.constant_content_and_value_bits()
    } else {
        None
    };

    (bounds, const_bits)
}
