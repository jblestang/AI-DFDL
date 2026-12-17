//! Resolved expression plans (`TermExprPlan`) and dependency-guided suspension metadata
//! (`SuspensionPlan`) lowered once into [`SemanticSchema`](super::lowering::SemanticSchema).
//!
//! Captures pre-resolved [`VarSlot`] variable handles, statically resolved path targets and
//! types, forward vs. backward dependency classification using DFS pre/post-order intervals,
//! static bit-offset sensitivity for `dfdl:contentLength`/`dfdl:valueLength`, and refined
//! suspension reachability so backward/constant OVC expressions execute without suspension
//! overhead and forward suspension batches can be ordered by readiness.

extern crate alloc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::ast::{BinaryOp, ExprAst, UnaryOp};
use crate::expr::variables::VariableMap;
pub use crate::expr::variables::VarSlot;
use crate::infoset::value::{DfdlSimpleType, DfdlValue};
use crate::limits::{
    MAX_COMPILE_FIXED_POINT_ITERS, MAX_COMPILE_GRAPH_DEPTH, MAX_COMPILE_NODE_CONTEXTS,
};
use crate::schema::ir::path_match::{collect_direct_child_element_ids, find_term};
use crate::schema::ir::{
    AlignmentKind, CompiledTerm, CompiledType, DfdlProp, NodeId, Representation, SequenceKind,
    TermKind, TestKind,
};
use crate::types::{InfosetPath, UnqualifiedPathStepPolicy};

use super::analysis::Requirement;

/// Semantic role of a resolved XPath target within a DFDL expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathDependencyKind {
    /// Direct logical or typed value read (`../a`, `../a + 1`).
    ValueRead,
    /// Wire bit/byte/character length via `dfdl:contentLength(target, units)`.
    ContentLength,
    /// Value bit/byte/character length via `dfdl:valueLength(target, units)`.
    ValueLength,
    /// Structural presence or multiplicity query (`fn:count`, `fn:exists`, `fn:empty`).
    CountOrExists,
}

/// Relative evaluation-order classification between a referencing term and a resolved target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyDirection {
    /// Expression references the current term itself (`.`).
    SelfRef,
    /// Target precedes the referencing term in deterministic document unparse/parse order.
    Backward,
    /// Target follows the referencing term in deterministic document order.
    Forward,
    /// Target is an enclosing ancestor complex element (`..` / ancestor path).
    Enclosing,
    /// Relative order cannot be statically guaranteed (e.g. `sequenceKind="unordered"`, dynamic
    /// choice alternatives, predicated paths, or unresolved relative paths).
    Unknown,
}

/// Static XPath / DFDL type summary inferred during Semantic IR lowering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaticExprType {
    /// `xs:boolean`
    Boolean,
    /// Integral numeric family (`xs:int`, `xs:long`, `xs:byte`, `xs:unsigned*`, etc.).
    Integer,
    /// `xs:decimal`
    Decimal,
    /// `xs:float`
    Float,
    /// `xs:double`
    Double,
    /// `xs:string`
    String,
    /// `xs:hexBinary`
    HexBinary,
    /// `xs:date`
    Date,
    /// `xs:time`
    Time,
    /// `xs:dateTime`
    DateTime,
    /// Complex element / node sequence.
    Node,
    /// Type could not be narrowed statically.
    Unknown,
}

impl StaticExprType {
    /// Maps a [`DfdlSimpleType`] to its coarse static expression type.
    #[inline]
    #[must_use]
    pub const fn from_simple_type(st: DfdlSimpleType) -> Self {
        match st {
            DfdlSimpleType::String => Self::String,
            DfdlSimpleType::Boolean => Self::Boolean,
            DfdlSimpleType::Decimal | DfdlSimpleType::Integer => Self::Decimal,
            DfdlSimpleType::Float => Self::Float,
            DfdlSimpleType::Double => Self::Double,
            DfdlSimpleType::HexBinary => Self::HexBinary,
            DfdlSimpleType::Date => Self::Date,
            DfdlSimpleType::Time => Self::Time,
            DfdlSimpleType::DateTime => Self::DateTime,
            DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::Short
            | DfdlSimpleType::Byte
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedByte
            | DfdlSimpleType::NonNegativeInteger => Self::Integer,
        }
    }
}

/// One statically resolved infoset path reference inside an expression AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPathRef {
    /// Matching candidate target element [`NodeId`]s (may hold multiple choice/sibling matches).
    pub target_nodes: Vec<NodeId>,
    /// Inferred static type across candidate target terms.
    pub target_type: StaticExprType,
    /// Whether this path reads a value, measures length, or counts nodes.
    pub kind: PathDependencyKind,
    /// Static evaluation direction relative to the owning term.
    pub direction: DependencyDirection,
    /// `true` when any path step contains an index or expression predicate.
    pub has_predicate: bool,
}

/// Unique identifier for one expression entry in [`SemanticSchema`](super::lowering::SemanticSchema)'s
/// unified expression inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExprId(pub u32);

/// Compact index into [`SemanticSchema`](super::lowering::SemanticSchema)'s [`TermExprPlan`] pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TermExprPlanId(pub u32);

impl TermExprPlanId {
    /// Zero-based pool slot index.
    #[inline]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }
}

/// Compact index into [`SemanticSchema`](super::lowering::SemanticSchema)'s deduplicated [`SuspensionPlan`] pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SuspensionPlanId(pub u32);

impl SuspensionPlanId {
    /// Zero-based pool slot index.
    #[inline]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }
}

/// Unified SIR property value that is either a static constant lowered at schema compile time
/// or a dynamic expression bound to an [`ExprId`] handle in [`SemanticSchema::expr_inventory`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuntimeValue<T> {
    /// Static constant property value.
    Static(T),
    /// Runtime-evaluated expression referencing [`ExprId`] in [`SemanticSchema`](super::lowering::SemanticSchema)
    /// (`None` only when lowered standalone outside a [`SemanticSchema`]).
    Dynamic(Option<ExprId>),
}

impl<T> RuntimeValue<T> {
    /// Returns `true` when this value is a static constant.
    #[inline]
    #[must_use]
    pub const fn is_static(&self) -> bool {
        matches!(self, Self::Static(_))
    }

    /// Returns `true` when this value must be evaluated dynamically at runtime.
    #[inline]
    #[must_use]
    pub const fn is_dynamic(&self) -> bool {
        matches!(self, Self::Dynamic(_))
    }

    /// Returns a reference to the static constant value, or `None` when dynamic.
    #[inline]
    #[must_use]
    pub const fn static_ref(&self) -> Option<&T> {
        match self {
            Self::Static(v) => Some(v),
            Self::Dynamic(_) => None,
        }
    }

    /// Returns the bound [`ExprId`] handle when this property is dynamic and bound.
    #[inline]
    #[must_use]
    pub const fn expr_id(&self) -> Option<ExprId> {
        match *self {
            Self::Static(_) => None,
            Self::Dynamic(id) => id,
        }
    }

    /// Binds `id` when this value is [`Self::Dynamic`].
    #[inline]
    pub fn bind_expr_id(&mut self, id: Option<ExprId>) {
        if let Self::Dynamic(ref mut slot) = *self {
            *slot = id;
        }
    }
}

impl<T: Copy> RuntimeValue<T> {
    /// Returns the copied static constant value, or `None` when dynamic.
    #[inline]
    #[must_use]
    pub const fn static_copied(&self) -> Option<T> {
        match *self {
            Self::Static(v) => Some(v),
            Self::Dynamic(_) => None,
        }
    }
}

/// Schema property or statement slot from which a compiled expression originates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExprOrigin {
    /// `dfdl:outputValueCalc` on an element.
    OutputValueCalc,
    /// `dfdl:inputValueCalc` on an element.
    InputValueCalc,
    /// `dfdl:length` expression.
    Length,
    /// `dfdl:occursCount` expression.
    OccursCount,
    /// `dfdl:setVariable` value expression at index `usize`.
    SetVariable(usize),
    /// `dfdl:newVariableInstance` default value expression at index `usize`.
    NewVariableInstance(usize),
    /// `dfdl:assert` test expression at index `usize`.
    Assert(usize),
    /// `dfdl:assert` failure message expression at index `usize`.
    AssertMessage(usize),
    /// `dfdl:discriminator` test expression.
    Discriminator,
    /// `dfdl:discriminator` failure message expression.
    DiscriminatorMessage,
    /// `dfdl:choiceDispatchKey` expression.
    ChoiceDispatchKey,
    /// Dynamic formatting/delimiting property identified by DFDL property name.
    DynamicProperty(&'static str),
    /// Dynamic escape-scheme property (`escapeCharacter` / `escapeEscapeCharacter`).
    EscapeScheme(&'static str),
}

impl ExprOrigin {
    /// Returns the DFDL [`PropertyKeyName`](crate::expr::PropertyKeyName) corresponding to this
    /// expression origin when it maps directly to a property binding.
    #[inline]
    #[must_use]
    pub fn property_key_name(self) -> Option<crate::expr::PropertyKeyName> {
        use crate::expr::{PropertyKey, PropertyKeyName};
        match self {
            Self::OutputValueCalc => Some(PropertyKeyName::Known(PropertyKey::OutputValueCalc)),
            Self::InputValueCalc => Some(PropertyKeyName::Known(PropertyKey::InputValueCalc)),
            Self::Length => Some(PropertyKeyName::Known(PropertyKey::Length)),
            Self::OccursCount => Some(PropertyKeyName::Known(PropertyKey::OccursCount)),
            Self::ChoiceDispatchKey => Some(PropertyKeyName::Known(PropertyKey::ChoiceDispatchKey)),
            Self::Discriminator => Some(PropertyKeyName::parse("discriminator")),
            Self::DiscriminatorMessage => Some(PropertyKeyName::parse("discriminatorMessage")),
            Self::DynamicProperty(name) | Self::EscapeScheme(name) => {
                Some(PropertyKeyName::parse(name))
            }
            Self::SetVariable(_)
            | Self::NewVariableInstance(_)
            | Self::Assert(_)
            | Self::AssertMessage(_) => None,
        }
    }

    /// Returns `true` when this expression executes or constrains unparsing and can therefore
    /// induce unparse suspensions (excludes parse-only `inputValueCalc`, asserts, discriminators,
    /// and `choiceDispatchKey`).
    #[inline]
    #[must_use]
    pub const fn affects_unparse_suspension(self) -> bool {
        !matches!(
            self,
            Self::InputValueCalc
                | Self::Assert(_)
                | Self::AssertMessage(_)
                | Self::Discriminator
                | Self::DiscriminatorMessage
                | Self::ChoiceDispatchKey
        )
    }
}

/// Pre-bound fast-path opcode for common DFDL expression forms (`Literal`, direct
/// variable load, bounded `dfdlx:lookAhead`, or `. = literal`).
#[derive(Debug, Clone, PartialEq)]
pub enum BoundExprOp {
    /// Constant literal expression.
    Literal(DfdlValue),
    /// Direct variable reference pre-resolved to an O(1) [`VarSlot`].
    VarSlotLoad(VarSlot),
    /// Bounded constant-offset/width `dfdlx:lookAhead(offset, bits)` (optionally wrapped in `xs:string(...)`/`fn:string(...)`).
    LookAheadU64 {
        /// Bit offset ahead of the current bitstream position.
        offset: usize,
        /// Bit width (`<= 64`, `offset + bits <= 512`).
        bits: usize,
        /// Whether the result is formatted to `xs:string` via `string(...)`.
        cast_to_string: bool,
    },
    /// Equality comparison `. = literal` (or `literal = .`) on the current element value.
    SelfEqLiteral(DfdlValue),
}

/// One compiled expression entry recorded in the unified [`ExprId`] inventory.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledExprEntry {
    /// Unique identifier within `SemanticSchema::expr_inventory`.
    pub id: ExprId,
    /// Schema term declaring this expression.
    pub owner: NodeId,
    /// Property or statement origin on `owner`.
    pub origin: ExprOrigin,
    /// Pre-parsed expression AST when available.
    pub ast: Option<ExprAst>,
    /// Pre-bound fast-path opcode for zero-AST-walk evaluation when eligible.
    pub bound_op: Option<BoundExprOp>,
    /// Extracted static dependency and type summary.
    pub deps: ExprDependencies,
    /// `false` if the raw `{ ... }` expression failed to parse into an AST (degrades analyses to `Unknown`).
    pub parsed: bool,
    /// Optional lexical namespace override when the binding's scope differs from the owner term's
    /// `in_scope_namespaces` (e.g., an imported `dfdl:defineFormat` reference with prefix collisions).
    pub ns_env: Option<Vec<(String, String)>>,
    /// Optional 1-based XML source line where this expression property or statement was declared.
    pub source_line: Option<u32>,
}

/// Aggregated dependency and type metadata extracted from one compiled expression AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExprDependencies {
    /// Statically resolved path references contained in the expression.
    pub path_refs: Vec<ResolvedPathRef>,
    /// Deduplicated pre-resolved variable slots read by `$var` references.
    pub var_reads: Vec<VarSlot>,
    /// `true` when the expression invokes `dfdl:contentLength` or `dfdl:valueLength`.
    pub uses_length_fn: bool,
    /// `true` when the expression invokes `dfdl:property(...)`, introducing dynamic property indirection.
    pub uses_dynamic_property_fn: bool,
    /// `true` when any nested sub-expression (such as a path predicate) failed to parse statically.
    pub has_unparsed_subexpr: bool,
    /// `true` when any resolved path has direction `Forward`, `Enclosing`, or `Unknown`.
    pub has_forward_path_dep: bool,
    /// `true` when a `ValueRead` targets a downstream/enclosing/unknown OVC-bearing node.
    pub has_forward_ovc_dep: bool,
    /// `true` when a `ContentLength`/`ValueLength` targets a potentially offset-sensitive or
    /// downstream OVC node.
    pub has_forward_length_dep: bool,
    /// `true` when any path could not be statically resolved or carried dynamic predicates.
    pub has_unknown_path_dep: bool,
    /// `true` when any `$var` reference could not be resolved against the schema `VariableMap`.
    pub has_unresolved_var_read: bool,
    /// Statically inferred result type of the expression.
    pub static_type: StaticExprType,
}

impl Default for ExprDependencies {
    fn default() -> Self {
        Self {
            path_refs: Vec::new(),
            var_reads: Vec::new(),
            uses_length_fn: false,
            uses_dynamic_property_fn: false,
            has_unparsed_subexpr: false,
            has_forward_path_dep: false,
            has_forward_ovc_dep: false,
            has_forward_length_dep: false,
            has_unknown_path_dep: false,
            has_unresolved_var_read: false,
            static_type: StaticExprType::Unknown,
        }
    }
}

/// Precomputed expression slots and dependency summaries for a single schema term.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TermExprPlan {
    /// Pre-resolved [`VarSlot`] when `length_prop` is a direct `{$var}` expression.
    pub direct_length_var: Option<VarSlot>,
    /// Pre-resolved variable slots aligned 1:1 with `set_variables_compiled`.
    pub set_var_slots: Vec<Option<VarSlot>>,
    /// Pre-resolved variable slots aligned 1:1 with `new_variable_instances_compiled`.
    pub nvi_var_slots: Vec<Option<VarSlot>>,
    /// Dependency summary for `dfdl:outputValueCalc`, when present and compiled/parsed.
    pub ovc_deps: Option<ExprDependencies>,
    /// Dependency summaries aligned with `set_variables_compiled` value expressions.
    pub set_var_deps: Vec<ExprDependencies>,
    /// Deduplicated variable slots read by dynamic framing/representation/check properties.
    pub dynamic_prop_var_reads: Vec<VarSlot>,
    /// `true` when any dynamic property/statement expression calls `contentLength`/`valueLength`.
    pub dynamic_prop_has_length_fn: bool,
    /// `true` when any dynamic property/statement expression has a potential forward or unknown dep.
    pub dynamic_prop_has_forward_dep: bool,
    /// `true` when this term is reachable through multiple distinct enclosing contexts
    /// (e.g. reused `xs:group` references) or exceeded `MAX_COMPILE_NODE_CONTEXTS`.
    pub is_multi_context: bool,
    /// Primary enclosing element `NodeId` stack from schema root down to this term (empty if detached).
    pub primary_elem_context: Vec<NodeId>,
    /// All enclosing element `NodeId` context stacks reaching this term (capped by `MAX_COMPILE_NODE_CONTEXTS`).
    pub elem_contexts: Vec<Vec<NodeId>>,
    /// `true` when static context enumeration hit `MAX_COMPILE_NODE_CONTEXTS` for this term or an ancestor.
    pub context_overflow: bool,
    /// Direct O(1) [`ExprId`] handle for `dfdl:inputValueCalc`.
    pub ivc_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for `dfdl:outputValueCalc`.
    pub ovc_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for `dfdl:length`.
    pub length_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for `dfdl:occursCount`.
    pub occurs_count_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for `dfdl:choiceDispatchKey`.
    pub choice_dispatch_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for `dfdl:discriminator`.
    pub discriminator_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for `dfdl:discriminator/@message`.
    pub discriminator_msg_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for dynamic `dfdl:initiator`.
    pub initiator_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for dynamic `dfdl:terminator`.
    pub terminator_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for dynamic `dfdl:separator`.
    pub separator_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for dynamic `dfdl:encoding`.
    pub encoding_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for dynamic `dfdl:byteOrder`.
    pub byte_order_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for dynamic `dfdl:binaryFloatRep`.
    pub binary_float_rep_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handles aligned with `asserts`: `(test_expr, message_expr)`.
    pub assert_exprs: Vec<(Option<ExprId>, Option<ExprId>)>,
    /// Direct O(1) [`ExprId`] handles aligned with `set_variables_compiled`.
    pub set_var_exprs: Vec<Option<ExprId>>,
    /// Direct O(1) [`ExprId`] handles aligned with `new_variable_instances_compiled`.
    pub nvi_exprs: Vec<Option<ExprId>>,
    /// All [`ExprId`] entries owned by this schema term in the unified expression inventory.
    pub expr_ids: Vec<ExprId>,
}

impl TermExprPlan {
    /// Empty expression plan shared across terms declaring no expressions or enclosing contexts.
    pub const EMPTY: Self = Self {
        direct_length_var: None,
        set_var_slots: Vec::new(),
        nvi_var_slots: Vec::new(),
        ovc_deps: None,
        set_var_deps: Vec::new(),
        dynamic_prop_var_reads: Vec::new(),
        dynamic_prop_has_length_fn: false,
        dynamic_prop_has_forward_dep: false,
        is_multi_context: false,
        primary_elem_context: Vec::new(),
        elem_contexts: Vec::new(),
        context_overflow: false,
        ivc_expr: None,
        ovc_expr: None,
        length_expr: None,
        occurs_count_expr: None,
        choice_dispatch_expr: None,
        discriminator_expr: None,
        discriminator_msg_expr: None,
        initiator_expr: None,
        terminator_expr: None,
        separator_expr: None,
        encoding_expr: None,
        byte_order_expr: None,
        binary_float_rep_expr: None,
        assert_exprs: Vec::new(),
        set_var_exprs: Vec::new(),
        nvi_exprs: Vec::new(),
        expr_ids: Vec::new(),
    };

    /// Records `id` into the direct O(1) slot matching `origin`, when applicable.
    #[inline]
    pub(crate) fn record_direct_handle(&mut self, origin: ExprOrigin, id: ExprId) {
        match origin {
            ExprOrigin::InputValueCalc => self.ivc_expr = Some(id),
            ExprOrigin::OutputValueCalc => self.ovc_expr = Some(id),
            ExprOrigin::Length => self.length_expr = Some(id),
            ExprOrigin::OccursCount => self.occurs_count_expr = Some(id),
            ExprOrigin::ChoiceDispatchKey => self.choice_dispatch_expr = Some(id),
            ExprOrigin::Discriminator => self.discriminator_expr = Some(id),
            ExprOrigin::DiscriminatorMessage => self.discriminator_msg_expr = Some(id),
            ExprOrigin::DynamicProperty("initiator") => self.initiator_expr = Some(id),
            ExprOrigin::DynamicProperty("terminator") => self.terminator_expr = Some(id),
            ExprOrigin::DynamicProperty("separator") => self.separator_expr = Some(id),
            ExprOrigin::DynamicProperty("encoding") => self.encoding_expr = Some(id),
            ExprOrigin::DynamicProperty("byteOrder") => self.byte_order_expr = Some(id),
            ExprOrigin::DynamicProperty("binaryFloatRep") => self.binary_float_rep_expr = Some(id),
            ExprOrigin::Assert(idx) => {
                if idx >= self.assert_exprs.len() {
                    self.assert_exprs.resize(idx.saturating_add(1), (None, None));
                }
                if let Some(slot) = self.assert_exprs.get_mut(idx) {
                    slot.0 = Some(id);
                }
            }
            ExprOrigin::AssertMessage(idx) => {
                if idx >= self.assert_exprs.len() {
                    self.assert_exprs.resize(idx.saturating_add(1), (None, None));
                }
                if let Some(slot) = self.assert_exprs.get_mut(idx) {
                    slot.1 = Some(id);
                }
            }
            ExprOrigin::SetVariable(idx) => {
                if idx >= self.set_var_exprs.len() {
                    self.set_var_exprs.resize(idx.saturating_add(1), None);
                }
                if let Some(slot) = self.set_var_exprs.get_mut(idx) {
                    *slot = Some(id);
                }
            }
            ExprOrigin::NewVariableInstance(idx) => {
                if idx >= self.nvi_exprs.len() {
                    self.nvi_exprs.resize(idx.saturating_add(1), None);
                }
                if let Some(slot) = self.nvi_exprs.get_mut(idx) {
                    *slot = Some(id);
                }
            }
            ExprOrigin::DynamicProperty(_) | ExprOrigin::EscapeScheme(_) => {}
        }
    }

    /// Returns `Some(id_opt)` for origins backed by direct O(1) handles, or `None` when
    /// `origin` requires scanning [`Self::expr_ids`].
    #[inline]
    #[must_use]
    pub fn direct_expr_id(&self, origin: ExprOrigin) -> Option<Option<ExprId>> {
        match origin {
            ExprOrigin::InputValueCalc => Some(self.ivc_expr),
            ExprOrigin::OutputValueCalc => Some(self.ovc_expr),
            ExprOrigin::Length => Some(self.length_expr),
            ExprOrigin::OccursCount => Some(self.occurs_count_expr),
            ExprOrigin::ChoiceDispatchKey => Some(self.choice_dispatch_expr),
            ExprOrigin::Discriminator => Some(self.discriminator_expr),
            ExprOrigin::DiscriminatorMessage => Some(self.discriminator_msg_expr),
            ExprOrigin::DynamicProperty("initiator") => Some(self.initiator_expr),
            ExprOrigin::DynamicProperty("terminator") => Some(self.terminator_expr),
            ExprOrigin::DynamicProperty("separator") => Some(self.separator_expr),
            ExprOrigin::DynamicProperty("encoding") => Some(self.encoding_expr),
            ExprOrigin::DynamicProperty("byteOrder") => Some(self.byte_order_expr),
            ExprOrigin::DynamicProperty("binaryFloatRep") => Some(self.binary_float_rep_expr),
            ExprOrigin::Assert(idx) => Some(self.assert_exprs.get(idx).and_then(|p| p.0)),
            ExprOrigin::AssertMessage(idx) => Some(self.assert_exprs.get(idx).and_then(|p| p.1)),
            ExprOrigin::SetVariable(idx) => Some(self.set_var_exprs.get(idx).copied().flatten()),
            ExprOrigin::NewVariableInstance(idx) => {
                Some(self.nvi_exprs.get(idx).copied().flatten())
            }
            ExprOrigin::DynamicProperty(_) | ExprOrigin::EscapeScheme(_) => None,
        }
    }
}

/// Precomputed suspension readiness, variable dataflow, and bit-offset metadata for a schema term.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SuspensionPlan {
    /// Conservative 3-state requirement for content bit-offset tracking on this term/subtree.
    pub bit_offset_req: Requirement,
    /// `true` when `bit_offset_req.is_needed()` (automatic alignment > 1 bit, byte-aligned text,
    /// or analysis uncertainty).
    pub content_depends_on_bit_offset: bool,
    /// Conservative 3-state suspension requirement for this term/subtree.
    pub suspension_req: Requirement,
    /// `true` when `suspension_req.is_needed()` (`Required` or `Unknown`); `false` only when
    /// statically proven `Requirement::NotRequired`.
    pub can_suspend_refined: bool,
    /// Variable slots read by any local expression on this term or nested descendants.
    pub reads_vars: Vec<VarSlot>,
    /// Variable slots written (`setVariable` / `newVariableInstance`) by this term or descendants.
    pub writes_vars: Vec<VarSlot>,
    /// Resolved downstream/enclosing candidate target node IDs referenced by this term or subtree.
    pub forward_target_nodes: Vec<NodeId>,
    /// Descendant node IDs (including self) that declare `dfdl:outputValueCalc`.
    pub subtree_ovc_nodes: Vec<NodeId>,
    /// `true` when this term or subtree invokes `dfdl:contentLength` or `dfdl:valueLength`.
    pub uses_length_fn: bool,
    /// `true` when this term or subtree contains unresolved dynamic paths, predicates,
    /// multi-context ambiguity, or unresolved variable reads.
    pub has_unknown_dep: bool,
}

impl Default for SuspensionPlan {
    fn default() -> Self {
        Self {
            bit_offset_req: Requirement::Unknown,
            content_depends_on_bit_offset: true,
            suspension_req: Requirement::Unknown,
            can_suspend_refined: true,
            reads_vars: Vec::new(),
            writes_vars: Vec::new(),
            forward_target_nodes: Vec::new(),
            subtree_ovc_nodes: Vec::new(),
            uses_length_fn: false,
            has_unknown_dep: false,
        }
    }
}

impl SuspensionPlan {
    /// Default conservative suspension plan shared when no term-specific entry is stored.
    pub const DEFAULT_CONST: Self = Self {
        bit_offset_req: Requirement::Unknown,
        content_depends_on_bit_offset: true,
        suspension_req: Requirement::Unknown,
        can_suspend_refined: true,
        reads_vars: Vec::new(),
        writes_vars: Vec::new(),
        forward_target_nodes: Vec::new(),
        subtree_ovc_nodes: Vec::new(),
        uses_length_fn: false,
        has_unknown_dep: false,
    };

    /// Initializes an empty `NotRequired` accumulator slot used at the start of lowering before
    /// Pass 3/4 populate dependencies and unknown markers.
    fn empty_for_lowering() -> Self {
        Self {
            bit_offset_req: Requirement::NotRequired,
            content_depends_on_bit_offset: false,
            suspension_req: Requirement::NotRequired,
            can_suspend_refined: false,
            reads_vars: Vec::new(),
            writes_vars: Vec::new(),
            forward_target_nodes: Vec::new(),
            subtree_ovc_nodes: Vec::new(),
            uses_length_fn: false,
            has_unknown_dep: false,
        }
    }
}

/// Compact multi-context static structural index built once during Semantic IR lowering.
struct StaticDfsInfo {
    elem_contexts: Vec<Vec<Vec<NodeId>>>,
    primary_elem_contexts: Vec<Vec<NodeId>>,
    term_contexts: Vec<Vec<Vec<NodeId>>>,
    context_overflow: Vec<bool>,
    min_enter_order: Vec<usize>,
    max_enter_order: Vec<usize>,
    max_exit_order: Vec<usize>,
    is_unordered: Vec<bool>,
    is_repeating: Vec<bool>,
}

/// Pushes `item` into `vec` only if not already present (preserving deterministic insertion order).
#[inline]
fn push_unique<T: PartialEq>(vec: &mut Vec<T>, item: T) {
    if !vec.contains(&item) {
        vec.push(item);
    }
}

/// Merges unique elements from `src` into `dst`.
fn extend_unique<T: Copy + PartialEq>(dst: &mut Vec<T>, src: &[T]) {
    for &item in src {
        push_unique(dst, item);
    }
}

/// Unwraps transparent `dfdlx:trace(expr, ...)` wrappers around an expression AST.
#[must_use]
pub(crate) fn unwrap_trace_ast(mut ast: &ExprAst) -> &ExprAst {
    while let ExprAst::FnCall { name, args } = ast {
        if name.local_name == "trace" && name.prefix.as_deref() != Some("fn") {
            if let Some(first) = args.first() {
                ast = first;
                continue;
            }
        }
        break;
    }
    ast
}

/// Builds per-node multi-context ancestor stacks, DFS pre/post-order intervals, unordered flags,
/// and repeating flags, bounded by [`MAX_COMPILE_GRAPH_DEPTH`] and [`MAX_COMPILE_NODE_CONTEXTS`].
fn build_static_dfs_info(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    slot_len: usize,
) -> DFDLResult<StaticDfsInfo> {
    let mut info = StaticDfsInfo {
        elem_contexts: vec![Vec::new(); slot_len],
        primary_elem_contexts: vec![Vec::new(); slot_len],
        term_contexts: vec![Vec::new(); slot_len],
        context_overflow: vec![false; slot_len],
        min_enter_order: vec![usize::MAX; slot_len],
        max_enter_order: vec![0; slot_len],
        max_exit_order: vec![0; slot_len],
        is_unordered: vec![false; slot_len],
        is_repeating: vec![false; slot_len],
    };
    let mut visiting = vec![false; slot_len];
    let mut elem_stack = Vec::new();
    let mut term_stack = Vec::new();
    let mut clock = 0usize;

    collect_dfs_recursive(
        terms,
        root_element_id,
        false,
        0,
        &mut elem_stack,
        &mut term_stack,
        &mut visiting,
        None,
        &mut clock,
        &mut info,
    )?;

    // Snapshot nodes reachable from root so detached schema fragments cannot
    // pollute live nodes with spurious multi-context intervals, and capture
    // primary element ancestor stacks from the root-reachable pass.
    let root_reachable: Vec<bool> = info
        .min_enter_order
        .iter()
        .map(|&ord| ord != usize::MAX)
        .collect();
    for (slot, reachable) in root_reachable.iter().copied().enumerate() {
        if reachable {
            if let (Some(dst), Some(first_ctx)) = (
                info.primary_elem_contexts.get_mut(slot),
                info.elem_contexts.get(slot).and_then(|v| v.first()),
            ) {
                *dst = first_ctx.clone();
            }
        }
    }

    // Also cover detached terms added directly in unit tests that are not reachable from root.
    for term in terms {
        let slot = term.id.0 as usize;
        if info.min_enter_order.get(slot).copied().unwrap_or(usize::MAX) == usize::MAX {
            collect_dfs_recursive(
                terms,
                term.id,
                false,
                0,
                &mut elem_stack,
                &mut term_stack,
                &mut visiting,
                Some(&root_reachable),
                &mut clock,
                &mut info,
            )?;
        }
    }

    propagate_context_overflow(terms, &mut info);
    Ok(info)
}

/// Propagates `context_overflow` from any overflowed ancestor term down to all reachable
/// descendants whose 17th+ parent context was truncated prior to recursion.
fn propagate_context_overflow(terms: &[CompiledTerm], info: &mut StaticDfsInfo) {
    let mut worklist = Vec::new();
    for term in terms {
        if info.context_overflow.get(term.id.0 as usize).copied().unwrap_or(false) {
            worklist.push(term.id);
        }
    }
    while let Some(nid) = worklist.pop() {
        let Some(term) = find_term(terms, nid) else {
            continue;
        };
        let mut enqueue_child = |cid: NodeId| {
            let cslot = cid.0 as usize;
            if let Some(ov) = info.context_overflow.get_mut(cslot) {
                if !*ov {
                    *ov = true;
                    worklist.push(cid);
                }
            }
        };
        match &term.kind {
            TermKind::Element(el) => {
                if let CompiledType::Complex(cid) = el.type_ir {
                    enqueue_child(cid);
                }
            }
            TermKind::Sequence(seq) => {
                for &mid in &seq.members {
                    enqueue_child(mid);
                }
            }
            TermKind::Choice(ch) => {
                for &bid in &ch.branches {
                    enqueue_child(bid);
                }
            }
            TermKind::GroupRef(tid) => enqueue_child(*tid),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_dfs_recursive(
    terms: &[CompiledTerm],
    term_id: NodeId,
    in_repeating_scope: bool,
    depth: usize,
    elem_stack: &mut Vec<NodeId>,
    term_stack: &mut Vec<NodeId>,
    visiting: &mut [bool],
    skip_root_reachable: Option<&[bool]>,
    clock: &mut usize,
    info: &mut StaticDfsInfo,
) -> DFDLResult<()> {
    if depth > MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH during expression DFS",
        ));
    }
    let slot = term_id.0 as usize;
    if skip_root_reachable
        .and_then(|rr| rr.get(slot).copied())
        .unwrap_or(false)
    {
        return Ok(());
    }
    if visiting.get(slot).copied().unwrap_or(true) {
        return Ok(());
    }
    let Some(term) = find_term(terms, term_id) else {
        return Ok(());
    };

    // Check whether this exact (elem_stack, term_stack) context is already recorded or overflows.
    term_stack.push(term_id);
    let is_elem = matches!(term.kind, TermKind::Element(_));
    if is_elem {
        elem_stack.push(term_id);
    }

    let already_visited = info
        .min_enter_order
        .get(slot)
        .copied()
        .unwrap_or(usize::MAX)
        != usize::MAX;
    let term_ctx_known = info
        .term_contexts
        .get(slot)
        .is_some_and(|ctxs| ctxs.contains(term_stack));
    let elem_ctx_known = info
        .elem_contexts
        .get(slot)
        .is_some_and(|ctxs| ctxs.contains(elem_stack));

    if already_visited && term_ctx_known && elem_ctx_known {
        if is_elem {
            let _ = elem_stack.pop();
        }
        let _ = term_stack.pop();
        return Ok(());
    }

    let mut overflowed = false;
    if let Some(t_ctxs) = info.term_contexts.get_mut(slot) {
        if !t_ctxs.contains(term_stack) {
            if t_ctxs.len() < MAX_COMPILE_NODE_CONTEXTS {
                t_ctxs.push(term_stack.clone());
            } else {
                overflowed = true;
            }
        }
    }
    if let Some(e_ctxs) = info.elem_contexts.get_mut(slot) {
        if !e_ctxs.contains(elem_stack) {
            if e_ctxs.len() < MAX_COMPILE_NODE_CONTEXTS {
                e_ctxs.push(elem_stack.clone());
            } else {
                overflowed = true;
            }
        }
    }
    if overflowed {
        if let Some(ov) = info.context_overflow.get_mut(slot) {
            *ov = true;
        }
        if is_elem {
            let _ = elem_stack.pop();
        }
        let _ = term_stack.pop();
        return Ok(());
    }

    if let Some(v) = visiting.get_mut(slot) {
        *v = true;
    }

    let this_repeating = match &term.kind {
        TermKind::Element(el) => el.max_occurs.is_none() || el.max_occurs.is_some_and(|m| m > 1),
        _ => false,
    };
    let next_repeating = in_repeating_scope || this_repeating;

    let enter_tick = *clock;
    *clock = clock.saturating_add(1);
    if let Some(e) = info.min_enter_order.get_mut(slot) {
        *e = (*e).min(enter_tick);
    }
    if let Some(e) = info.max_enter_order.get_mut(slot) {
        *e = (*e).max(enter_tick);
    }
    if let Some(r) = info.is_repeating.get_mut(slot) {
        *r = *r || in_repeating_scope;
    }
    if let Some(u) = info.is_unordered.get_mut(slot) {
        if matches!(term.kind, TermKind::Sequence(_))
            && term.properties.sequence_kind == SequenceKind::Unordered
        {
            *u = true;
        }
    }

    let next_depth = depth.saturating_add(1);
    match &term.kind {
        TermKind::Element(el) => {
            if let CompiledType::Complex(cid) = el.type_ir {
                collect_dfs_recursive(
                    terms,
                    cid,
                    next_repeating,
                    next_depth,
                    elem_stack,
                    term_stack,
                    visiting,
                    skip_root_reachable,
                    clock,
                    info,
                )?;
            }
        }
        TermKind::Sequence(seq) => {
            for &member_id in &seq.members {
                collect_dfs_recursive(
                    terms,
                    member_id,
                    next_repeating,
                    next_depth,
                    elem_stack,
                    term_stack,
                    visiting,
                    skip_root_reachable,
                    clock,
                    info,
                )?;
            }
        }
        TermKind::Choice(ch) => {
            for &branch_id in &ch.branches {
                collect_dfs_recursive(
                    terms,
                    branch_id,
                    next_repeating,
                    next_depth,
                    elem_stack,
                    term_stack,
                    visiting,
                    skip_root_reachable,
                    clock,
                    info,
                )?;
            }
        }
        TermKind::GroupRef(target_id) => {
            collect_dfs_recursive(
                terms,
                *target_id,
                next_repeating,
                next_depth,
                elem_stack,
                term_stack,
                visiting,
                skip_root_reachable,
                clock,
                info,
            )?;
        }
    }

    let exit_tick = *clock;
    *clock = clock.saturating_add(1);
    if let Some(x) = info.max_exit_order.get_mut(slot) {
        *x = (*x).max(exit_tick);
    }
    if is_elem {
        let _ = elem_stack.pop();
    }
    let _ = term_stack.pop();
    if let Some(v) = visiting.get_mut(slot) {
        *v = false;
    }
    Ok(())
}

/// Statically resolves `path` starting from all recorded enclosing element stacks of `source_id`,
/// applying namespace and `unqualified_path_step_policy` rules.
fn resolve_static_path(
    terms: &[CompiledTerm],
    root_element_id: NodeId,
    dfs: &StaticDfsInfo,
    source_term: &CompiledTerm,
    ns_env: &[(String, String)],
    policy: UnqualifiedPathStepPolicy,
    path: &InfosetPath,
) -> (Vec<NodeId>, bool, bool) {
    let steps = path.steps();
    let has_predicate = steps
        .iter()
        .any(|s| s.index_predicate.is_some() || s.predicate_expr.is_some());
    if steps.is_empty() {
        return (Vec::new(), has_predicate, false);
    }
    let Some(root) = find_term(terms, root_element_id) else {
        return (Vec::new(), has_predicate, false);
    };

    let mut source_overflow = dfs
        .context_overflow
        .get(source_term.id.0 as usize)
        .copied()
        .unwrap_or(false);
    let mut active_stacks: Vec<Vec<NodeId>> = Vec::new();
    let mut idx = 0usize;

    if !path.is_absolute() {
        if let Some(ctxs) = dfs.elem_contexts.get(source_term.id.0 as usize) {
            for ctx in ctxs {
                if !ctx.is_empty() && !active_stacks.contains(ctx) {
                    active_stacks.push(ctx.clone());
                }
            }
        }
    }
    if active_stacks.is_empty() {
        active_stacks.push(vec![root.id]);
        if path.is_absolute() {
            if let Some(first) = steps.first() {
                let clean_root = root
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&root.name.local_name);
                if first.local_name() == clean_root
                    && crate::schema::ir::path_match::step_matches_element_term(
                        first,
                        root,
                        ns_env,
                        policy,
                    )
                {
                    idx = 1;
                } else if !first.is_self() && !first.is_parent() {
                    return (Vec::new(), has_predicate, false);
                }
            }
        }
    }

    if idx == steps.len() {
        let mut targets = Vec::new();
        for s in &active_stacks {
            if let Some(&top) = s.last() {
                push_unique(&mut targets, top);
            }
        }
        let is_empty = targets.is_empty();
        return (targets, has_predicate, !is_empty && !source_overflow);
    }

    let mut visited = Vec::new();
    while idx < steps.len() {
        let Some(step) = steps.get(idx) else {
            break;
        };
        if step.is_self() {
            idx = idx.saturating_add(1);
            continue;
        }
        if step.is_parent() {
            let mut next_stacks: Vec<Vec<NodeId>> = Vec::new();
            for s in active_stacks {
                let mut popped = s;
                if popped.len() > 1 {
                    let _ = popped.pop();
                }
                if !next_stacks.contains(&popped) {
                    next_stacks.push(popped);
                }
            }
            active_stacks = next_stacks;
            idx = idx.saturating_add(1);
            continue;
        }
        let mut next_stacks: Vec<Vec<NodeId>> = Vec::new();
        let mut child_ids = Vec::new();
        for stack in &active_stacks {
            let Some(&cur_id) = stack.last() else {
                continue;
            };
            visited.clear();
            child_ids.clear();
            collect_direct_child_element_ids(
                terms,
                cur_id,
                step,
                ns_env,
                policy,
                true,
                &mut visited,
                &mut child_ids,
            );
            for &cid in &child_ids {
                let mut next = stack.clone();
                next.push(cid);
                if !next_stacks.contains(&next) {
                    if next_stacks.len() < MAX_COMPILE_NODE_CONTEXTS {
                        next_stacks.push(next);
                    } else {
                        source_overflow = true;
                    }
                }
            }
        }
        if next_stacks.is_empty() {
            return (Vec::new(), has_predicate, false);
        }
        active_stacks = next_stacks;
        idx = idx.saturating_add(1);
    }

    let mut targets = Vec::new();
    for s in &active_stacks {
        if let Some(&top) = s.last() {
            push_unique(&mut targets, top);
        }
    }
    if targets.is_empty() {
        (Vec::new(), has_predicate, false)
    } else {
        (targets, has_predicate, !source_overflow)
    }
}

/// Classifies relative evaluation direction from `source_id` to `target_id` across all recorded contexts.
fn classify_direction(dfs: &StaticDfsInfo, source_id: NodeId, target_id: NodeId) -> DependencyDirection {
    if source_id == target_id {
        return DependencyDirection::SelfRef;
    }
    let src_slot = source_id.0 as usize;
    let tgt_slot = target_id.0 as usize;
    if dfs.context_overflow.get(src_slot).copied().unwrap_or(false)
        || dfs.context_overflow.get(tgt_slot).copied().unwrap_or(false)
    {
        return DependencyDirection::Unknown;
    }

    let src_elem_ctxs = dfs
        .elem_contexts
        .get(src_slot)
        .map_or(&[][..], Vec::as_slice);
    let any_enclosing = src_elem_ctxs.iter().any(|anc| anc.contains(&target_id));
    let all_enclosing =
        !src_elem_ctxs.is_empty() && src_elem_ctxs.iter().all(|anc| anc.contains(&target_id));

    // Check if any (source_ctx, target_ctx) LCA passes through an unordered sequence.
    if let (Some(src_ctxs), Some(tgt_ctxs)) = (
        dfs.term_contexts.get(src_slot),
        dfs.term_contexts.get(tgt_slot),
    ) {
        for src_terms in src_ctxs {
            for tgt_terms in tgt_ctxs {
                let mut lca_len = 0usize;
                for (a, b) in src_terms.iter().zip(tgt_terms.iter()) {
                    if a == b {
                        lca_len = lca_len.saturating_add(1);
                    } else {
                        break;
                    }
                }
                if let Some(&lca_id) = lca_len.checked_sub(1).and_then(|i| src_terms.get(i)) {
                    if dfs.is_unordered.get(lca_id.0 as usize).copied().unwrap_or(false) {
                        return DependencyDirection::Unknown;
                    }
                }
            }
        }
    }

    if all_enclosing {
        return DependencyDirection::Enclosing;
    }
    if any_enclosing {
        return DependencyDirection::Unknown;
    }

    let src_min = dfs
        .min_enter_order
        .get(src_slot)
        .copied()
        .unwrap_or(usize::MAX);
    let src_max = dfs.max_enter_order.get(src_slot).copied().unwrap_or(0);
    let tgt_min = dfs
        .min_enter_order
        .get(tgt_slot)
        .copied()
        .unwrap_or(usize::MAX);
    let tgt_max = dfs.max_enter_order.get(tgt_slot).copied().unwrap_or(0);
    if src_min == usize::MAX || tgt_min == usize::MAX {
        return DependencyDirection::Unknown;
    }
    if tgt_max < src_min {
        DependencyDirection::Backward
    } else if tgt_min > src_max {
        DependencyDirection::Forward
    } else {
        DependencyDirection::Unknown
    }
}

/// Resolves a variable reference AST node into a [`VarSlot`] following DFDL §18 namespace rules.
fn resolve_var_expr_slot(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    ns_env: &[(String, String)],
    vmap: &VariableMap,
    var_qname: &crate::types::QName,
) -> Option<VarSlot> {
    let Ok((resolved_qn, has_explicit)) =
        crate::expr::eval::resolve_var_qname_in_scope(var_qname, ns_env)
    else {
        return None;
    };
    if let Some(slot) = vmap.resolve_slot(&resolved_qn) {
        return Some(slot);
    }
    if has_explicit || var_qname.prefix.is_some() {
        return None;
    }
    let tns = ns_env
        .iter()
        .rev()
        .find(|(p, _)| p == "tns")
        .map(|(_, uri)| uri.as_str())
        .filter(|uri| !uri.is_empty())
        .or_else(|| {
            find_term(terms, root_element_id)
                .and_then(|r| r.name.namespace.as_deref())
                .filter(|uri| !uri.is_empty())
        });
    if let Some(uri) = tns {
        let tns_qn = crate::types::QName::with_namespace(uri, var_qname.local_name.as_str(), None);
        return vmap.resolve_slot(&tns_qn);
    }
    None
}

fn match_const_lookahead(ast: &ExprAst, ns_env: &[(String, String)]) -> Option<(usize, usize)> {
    let ExprAst::FnCall { name, args } = ast else {
        return None;
    };
    if args.len() != 2 || name.local_name != "lookAhead" {
        return None;
    }
    let (ns, _) =
        crate::expr::eval::functions::namespace::resolve_fn_target(name, ns_env, None);
    if ns != crate::expr::eval::functions::FnNamespace::Dfdlx {
        return None;
    }
    let [ExprAst::Literal(off_val), ExprAst::Literal(bits_val)] = args.as_slice() else {
        return None;
    };
    let off_i = off_val.as_i128()?;
    let bits_i = bits_val.as_i128()?;
    if off_i < 0 || bits_i < 0 {
        return None;
    }
    let offset = usize::try_from(off_i).ok()?;
    let bits = usize::try_from(bits_i).ok()?;
    if bits > 64 || offset.saturating_add(bits) > 512 {
        return None;
    }
    Some((offset, bits))
}

fn lower_bound_expr_op(
    ast: Option<&ExprAst>,
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    ns_env: &[(String, String)],
    variable_map: &VariableMap,
) -> Option<BoundExprOp> {
    let ast = ast?;
    match ast {
        ExprAst::Literal(val) => Some(BoundExprOp::Literal(val.clone())),
        ExprAst::Variable(qname) => {
            resolve_var_expr_slot(root_element_id, terms, ns_env, variable_map, qname)
                .map(BoundExprOp::VarSlotLoad)
        }
        ExprAst::FnCall { name, args } => {
            if let Some((offset, bits)) = match_const_lookahead(ast, ns_env) {
                return Some(BoundExprOp::LookAheadU64 {
                    offset,
                    bits,
                    cast_to_string: false,
                });
            }
            if args.len() == 1 && name.local_name == "string" {
                let (ns, _) =
                    crate::expr::eval::functions::namespace::resolve_fn_target(name, ns_env, None);
                if matches!(
                    ns,
                    crate::expr::eval::functions::FnNamespace::Xsd
                        | crate::expr::eval::functions::FnNamespace::Fn
                ) {
                    if let Some(inner) = args.first() {
                        if let Some((offset, bits)) = match_const_lookahead(inner, ns_env) {
                            return Some(BoundExprOp::LookAheadU64 {
                                offset,
                                bits,
                                cast_to_string: true,
                            });
                        }
                    }
                }
            }
            None
        }
        ExprAst::Binary {
            op: BinaryOp::Eq,
            left,
            right,
        } => match (left.as_ref(), right.as_ref()) {
            (ExprAst::Path(p), ExprAst::Literal(lit))
            | (ExprAst::Literal(lit), ExprAst::Path(p))
                if p.is_self_only() =>
            {
                Some(BoundExprOp::SelfEqLiteral(lit.clone()))
            }
            _ => None,
        },
        _ => None,
    }
}

/// Computes `StaticExprType` across candidate resolved element [`NodeId`]s.
fn infer_targets_static_type(terms: &[CompiledTerm], targets: &[NodeId]) -> StaticExprType {
    let mut agg: Option<StaticExprType> = None;
    for &tid in targets {
        let ty = match find_term(terms, tid).map(|t| &t.kind) {
            Some(TermKind::Element(el)) => match el.type_ir {
                CompiledType::Simple(st) => StaticExprType::from_simple_type(st),
                CompiledType::Complex(_) => StaticExprType::Node,
            },
            _ => StaticExprType::Unknown,
        };
        match agg {
            None => agg = Some(ty),
            Some(prev) if prev == ty => {}
            Some(_) => return StaticExprType::Unknown,
        }
    }
    agg.unwrap_or(StaticExprType::Unknown)
}

/// Computes static content bit-offset dependency as a 3-state [`Requirement`], matching
/// `value_length::term_content_depends_on_bit_offset` while preserving `Unknown` on depth/cycle bounds.
fn compute_bit_offset_sensitivity(
    terms: &[CompiledTerm],
    term_id: NodeId,
    depth: usize,
    visiting: &mut [bool],
    computed: &mut [bool],
    out: &mut [Requirement],
) -> Requirement {
    let slot = term_id.0 as usize;
    if depth == 0 && computed.get(slot).copied().unwrap_or(false) {
        return out.get(slot).copied().unwrap_or(Requirement::Unknown);
    }
    if depth >= MAX_COMPILE_GRAPH_DEPTH || visiting.get(slot).copied().unwrap_or(true) {
        return Requirement::Unknown;
    }
    let Some(term) = find_term(terms, term_id) else {
        return Requirement::Unknown;
    };
    let local_sensitive = (term.properties.alignment_kind == AlignmentKind::Automatic
        && term.properties.alignment_in_bits() > 1)
        || (term.properties.representation == Representation::Text
            && crate::encoding::encoding_char_width_bits(&term.properties.encoding) >= 8);
    if depth > 0 && local_sensitive {
        return Requirement::Required;
    }
    if let Some(v) = visiting.get_mut(slot) {
        *v = true;
    }
    let next_depth = depth.saturating_add(1);
    let child_req = match &term.kind {
        TermKind::Element(el) => match el.type_ir {
            CompiledType::Complex(cid) => compute_bit_offset_sensitivity(
                terms, cid, next_depth, visiting, computed, out,
            ),
            CompiledType::Simple(_) => Requirement::NotRequired,
        },
        TermKind::Sequence(seq) => seq
            .members
            .iter()
            .fold(Requirement::NotRequired, |acc, &m| {
                acc.join(compute_bit_offset_sensitivity(
                    terms, m, next_depth, visiting, computed, out,
                ))
            }),
        TermKind::Choice(ch) => ch
            .branches
            .iter()
            .fold(Requirement::NotRequired, |acc, &b| {
                acc.join(compute_bit_offset_sensitivity(
                    terms, b, next_depth, visiting, computed, out,
                ))
            }),
        TermKind::GroupRef(gid) => compute_bit_offset_sensitivity(
            terms, *gid, next_depth, visiting, computed, out,
        ),
    };
    if let Some(v) = visiting.get_mut(slot) {
        *v = false;
    }
    if depth == 0 {
        if let Some(c) = computed.get_mut(slot) {
            *c = true;
        }
        if let Some(o) = out.get_mut(slot) {
            *o = child_req;
        }
    }
    child_req
}

/// Computes bottom-up sets of descendant OVC nodes and written [`VarSlot`]s for every term.
#[allow(clippy::too_many_arguments)]
fn collect_subtree_ovc_and_writes(
    terms: &[CompiledTerm],
    term_id: NodeId,
    depth: usize,
    expr_plans: &[TermExprPlan],
    visiting: &mut [bool],
    computed: &mut [bool],
    ovc_sets: &mut [Vec<NodeId>],
    write_sets: &mut [Vec<VarSlot>],
) -> DFDLResult<()> {
    if depth > MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH during subtree OVC collection",
        ));
    }
    let slot = term_id.0 as usize;
    if computed.get(slot).copied().unwrap_or(false)
        || visiting.get(slot).copied().unwrap_or(true)
    {
        return Ok(());
    }
    let Some(term) = find_term(terms, term_id) else {
        return Ok(());
    };
    if let Some(v) = visiting.get_mut(slot) {
        *v = true;
    }

    let mut local_ovc = Vec::new();
    if term.properties.output_value_calc_prop.is_some() {
        local_ovc.push(term_id);
    }
    let mut local_writes = Vec::new();
    if let Some(ep) = expr_plans.get(slot) {
        for s in ep.set_var_slots.iter().chain(ep.nvi_var_slots.iter()).flatten() {
            push_unique(&mut local_writes, *s);
        }
    }

    let children: Vec<NodeId> = match &term.kind {
        TermKind::Element(el) => match el.type_ir {
            CompiledType::Complex(cid) => alloc::vec![cid],
            CompiledType::Simple(_) => Vec::new(),
        },
        TermKind::Sequence(seq) => seq.members.clone(),
        TermKind::Choice(ch) => ch.branches.clone(),
        TermKind::GroupRef(gid) => alloc::vec![*gid],
    };
    let next_depth = depth.saturating_add(1);
    for child_id in children {
        collect_subtree_ovc_and_writes(
            terms,
            child_id,
            next_depth,
            expr_plans,
            visiting,
            computed,
            ovc_sets,
            write_sets,
        )?;
        let cslot = child_id.0 as usize;
        if let Some(c_ovc) = ovc_sets.get(cslot) {
            for &id in c_ovc {
                push_unique(&mut local_ovc, id);
            }
        }
        if let Some(c_writes) = write_sets.get(cslot) {
            for &s in c_writes {
                push_unique(&mut local_writes, s);
            }
        }
    }

    if let Some(v) = visiting.get_mut(slot) {
        *v = false;
    }
    if let Some(c) = computed.get_mut(slot) {
        *c = true;
    }
    if let Some(dst) = ovc_sets.get_mut(slot) {
        *dst = local_ovc;
    }
    if let Some(dst) = write_sets.get_mut(slot) {
        *dst = local_writes;
    }
    Ok(())
}

/// Builds a map from each [`VarSlot`] to the terms declaring `setVariable`/`newVariableInstance` on it.
fn collect_var_writers(
    terms: &[CompiledTerm],
    expr_plans: &[TermExprPlan],
    vmap: &VariableMap,
) -> Vec<Vec<NodeId>> {
    let mut writers = vec![Vec::new(); vmap.variables.len()];
    for term in terms {
        if let Some(ep) = expr_plans.get(term.id.0 as usize) {
            for s in ep.set_var_slots.iter().chain(ep.nvi_var_slots.iter()).flatten() {
                if let Some(dst) = writers.get_mut(s.0 as usize) {
                    push_unique(dst, term.id);
                }
            }
        }
    }
    writers
}

/// Evaluates whether reading `slot` from `reader_id` may observe an uninitialized/downstream write,
/// a suspending writer, or multi-context ordering ambiguity.
fn var_read_suspension_req(
    dfs: &StaticDfsInfo,
    reader_id: NodeId,
    writers: &[NodeId],
    suspension_reqs: &[Requirement],
) -> Requirement {
    let r_slot = reader_id.0 as usize;
    if dfs.context_overflow.get(r_slot).copied().unwrap_or(false) {
        return Requirement::Unknown;
    }
    let reader_min_enter = dfs
        .min_enter_order
        .get(r_slot)
        .copied()
        .unwrap_or(usize::MAX);
    let mut req = Requirement::NotRequired;
    for &writer_id in writers {
        let w_slot = writer_id.0 as usize;
        if dfs.context_overflow.get(w_slot).copied().unwrap_or(false) {
            req = req.join(Requirement::Unknown);
            continue;
        }
        let w_susp = suspension_reqs
            .get(w_slot)
            .copied()
            .unwrap_or(Requirement::Unknown);
        if w_susp.is_needed() {
            req = req.join(w_susp);
        }
        if dfs.is_repeating.get(w_slot).copied().unwrap_or(false) {
            req = req.join(Requirement::Required);
            continue;
        }
        let w_max_exit = dfs
            .max_exit_order
            .get(w_slot)
            .copied()
            .unwrap_or(usize::MAX);
        if w_max_exit >= reader_min_enter {
            req = req.join(Requirement::Required);
            continue;
        }
        if matches!(
            classify_direction(dfs, reader_id, writer_id),
            DependencyDirection::Unknown
        ) {
            req = req.join(Requirement::Unknown);
        }
    }
    req
}

/// Inspects an AST, resolving path references, variable slots, predicates, and static types.
#[allow(clippy::too_many_arguments)]
fn analyze_expr_ast(
    ast: &ExprAst,
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    dfs: &StaticDfsInfo,
    term: &CompiledTerm,
    ns_env: &[(String, String)],
    vmap: &VariableMap,
    ovc_sets: &[Vec<NodeId>],
    policy: UnqualifiedPathStepPolicy,
) -> ExprDependencies {
    let mut deps = ExprDependencies::default();
    walk_expr_ast(
        ast,
        PathDependencyKind::ValueRead,
        root_element_id,
        terms,
        dfs,
        term,
        ns_env,
        vmap,
        ovc_sets,
        policy,
        &mut deps,
    );
    deps.static_type =
        infer_ast_static_type(ast, terms, root_element_id, dfs, term, ns_env, vmap, policy);
    deps
}

#[allow(clippy::too_many_arguments)]
fn walk_expr_ast(
    ast: &ExprAst,
    path_kind: PathDependencyKind,
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    dfs: &StaticDfsInfo,
    term: &CompiledTerm,
    ns_env: &[(String, String)],
    vmap: &VariableMap,
    ovc_sets: &[Vec<NodeId>],
    policy: UnqualifiedPathStepPolicy,
    deps: &mut ExprDependencies,
) {
    match ast {
        ExprAst::Literal(_) => {}
        ExprAst::Variable(qname) => {
            if let Some(slot) = resolve_var_expr_slot(root_element_id, terms, ns_env, vmap, qname) {
                push_unique(&mut deps.var_reads, slot);
            } else if !(qname.prefix.as_deref() == Some("dfdl")
                && matches!(
                    qname.local_name.as_str(),
                    "encoding" | "byteOrder" | "binaryFloatRep" | "outputNewLine"
                ))
            {
                deps.has_unresolved_var_read = true;
            }
        }
        ExprAst::Path(path) => {
            // Exhaustively inspect every step predicate AST (or parse fallback) so nested
            // `dfdl:contentLength`/`dfdl:valueLength` calls and `$var` reads are never missed.
            for step in path.steps() {
                if let Some(ref pred_ast) = step.predicate_ast {
                    walk_expr_ast(
                        pred_ast,
                        PathDependencyKind::ValueRead,
                        root_element_id,
                        terms,
                        dfs,
                        term,
                        ns_env,
                        vmap,
                        ovc_sets,
                        policy,
                        deps,
                    );
                } else if let Some(ref pred_str) = step.predicate_expr {
                    if let Ok(parsed) = crate::expr::parse_expr(pred_str) {
                        walk_expr_ast(
                            &parsed,
                            PathDependencyKind::ValueRead,
                            root_element_id,
                            terms,
                            dfs,
                            term,
                            ns_env,
                            vmap,
                            ovc_sets,
                            policy,
                            deps,
                        );
                    } else {
                        deps.has_unparsed_subexpr = true;
                        deps.has_unknown_path_dep = true;
                    }
                }
            }

            let (target_nodes, has_predicate, ok) =
                resolve_static_path(terms, root_element_id, dfs, term, ns_env, policy, path);
            if !ok || has_predicate {
                deps.has_unknown_path_dep = true;
            }
            let mut combined_dir: Option<DependencyDirection> = None;
            for &tid in &target_nodes {
                let d = classify_direction(dfs, term.id, tid);
                let is_fwd_or_unk = matches!(
                    d,
                    DependencyDirection::Forward
                        | DependencyDirection::Enclosing
                        | DependencyDirection::Unknown
                );
                if is_fwd_or_unk {
                    deps.has_forward_path_dep = true;
                }
                let tgt_has_ovc = ovc_sets
                    .get(tid.0 as usize)
                    .is_some_and(|s| !s.is_empty());
                if is_fwd_or_unk && tgt_has_ovc && matches!(path_kind, PathDependencyKind::ValueRead)
                {
                    deps.has_forward_ovc_dep = true;
                }
                combined_dir = Some(match combined_dir {
                    None => d,
                    Some(prev) if prev == d => prev,
                    Some(_) => DependencyDirection::Unknown,
                });
            }
            let direction = combined_dir.unwrap_or(DependencyDirection::Unknown);
            if !ok || matches!(direction, DependencyDirection::Unknown) {
                deps.has_unknown_path_dep = true;
            }
            if !ok {
                deps.has_forward_path_dep = true;
            }
            let target_type = infer_targets_static_type(terms, &target_nodes);
            deps.path_refs.push(ResolvedPathRef {
                target_nodes,
                target_type,
                kind: path_kind,
                direction,
                has_predicate,
            });
        }
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            walk_expr_ast(
                cond,
                PathDependencyKind::ValueRead,
                root_element_id,
                terms,
                dfs,
                term,
                ns_env,
                vmap,
                ovc_sets,
                policy,
                deps,
            );
            walk_expr_ast(
                then_expr,
                path_kind,
                root_element_id,
                terms,
                dfs,
                term,
                ns_env,
                vmap,
                ovc_sets,
                policy,
                deps,
            );
            walk_expr_ast(
                else_expr,
                path_kind,
                root_element_id,
                terms,
                dfs,
                term,
                ns_env,
                vmap,
                ovc_sets,
                policy,
                deps,
            );
        }
        ExprAst::Unary { expr, .. } => {
            walk_expr_ast(
                expr,
                path_kind,
                root_element_id,
                terms,
                dfs,
                term,
                ns_env,
                vmap,
                ovc_sets,
                policy,
                deps,
            );
        }
        ExprAst::Binary { left, right, .. } => {
            walk_expr_ast(
                left,
                PathDependencyKind::ValueRead,
                root_element_id,
                terms,
                dfs,
                term,
                ns_env,
                vmap,
                ovc_sets,
                policy,
                deps,
            );
            walk_expr_ast(
                right,
                PathDependencyKind::ValueRead,
                root_element_id,
                terms,
                dfs,
                term,
                ns_env,
                vmap,
                ovc_sets,
                policy,
                deps,
            );
        }
        ExprAst::FnCall { name, args } => {
            let local = name.local_name.as_str();
            if local == "trace" && name.prefix.as_deref() != Some("fn") {
                if let Some(first) = args.first() {
                    walk_expr_ast(
                        first,
                        path_kind,
                        root_element_id,
                        terms,
                        dfs,
                        term,
                        ns_env,
                        vmap,
                        ovc_sets,
                        policy,
                        deps,
                    );
                }
                for rest in args.iter().skip(1) {
                    walk_expr_ast(
                        rest,
                        PathDependencyKind::ValueRead,
                        root_element_id,
                        terms,
                        dfs,
                        term,
                        ns_env,
                        vmap,
                        ovc_sets,
                        policy,
                        deps,
                    );
                }
                return;
            }
            if local == "property" {
                deps.uses_dynamic_property_fn = true;
                deps.has_unknown_path_dep = true;
            }
            let first_kind = match local {
                "contentLength" => {
                    deps.uses_length_fn = true;
                    PathDependencyKind::ContentLength
                }
                "valueLength" => {
                    deps.uses_length_fn = true;
                    PathDependencyKind::ValueLength
                }
                "count" | "exists" | "empty" => PathDependencyKind::CountOrExists,
                _ => PathDependencyKind::ValueRead,
            };
            if matches!(local, "contentLength" | "valueLength") && args.is_empty() {
                deps.has_unknown_path_dep = true;
            }
            for (idx, arg) in args.iter().enumerate() {
                let k = if idx == 0 {
                    first_kind
                } else {
                    PathDependencyKind::ValueRead
                };
                walk_expr_ast(
                    arg,
                    k,
                    root_element_id,
                    terms,
                    dfs,
                    term,
                    ns_env,
                    vmap,
                    ovc_sets,
                    policy,
                    deps,
                );
            }
        }
    }
}

/// Infers a coarse [`StaticExprType`] for `ast`.
#[allow(clippy::too_many_arguments)]
fn infer_ast_static_type(
    ast: &ExprAst,
    terms: &[CompiledTerm],
    root_element_id: NodeId,
    dfs: &StaticDfsInfo,
    term: &CompiledTerm,
    ns_env: &[(String, String)],
    vmap: &VariableMap,
    policy: UnqualifiedPathStepPolicy,
) -> StaticExprType {
    match unwrap_trace_ast(ast) {
        ExprAst::Literal(val) => match val {
            DfdlValue::Boolean(_) => StaticExprType::Boolean,
            DfdlValue::String(_) => StaticExprType::String,
            DfdlValue::Decimal(_) => StaticExprType::Decimal,
            DfdlValue::Float(_) => StaticExprType::Float,
            DfdlValue::Double(_) => StaticExprType::Double,
            DfdlValue::HexBinary(_) => StaticExprType::HexBinary,
            DfdlValue::Date(_) => StaticExprType::Date,
            DfdlValue::Time(_) => StaticExprType::Time,
            DfdlValue::DateTime(_) => StaticExprType::DateTime,
            DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::Short(_)
            | DfdlValue::Byte(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedLong(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedByte(_) => StaticExprType::Integer,
        },
        ExprAst::Variable(qname) => {
            resolve_var_expr_slot(root_element_id, terms, ns_env, vmap, qname)
                .and_then(|s| vmap.get_var_by_slot(s))
                .map_or(StaticExprType::Unknown, |v| {
                    StaticExprType::from_simple_type(v.var_type)
                })
        }
        ExprAst::Path(path) => {
            let (targets, _, ok) =
                resolve_static_path(terms, root_element_id, dfs, term, ns_env, policy, path);
            if ok {
                infer_targets_static_type(terms, &targets)
            } else {
                StaticExprType::Unknown
            }
        }
        ExprAst::Unary { op, expr } => match op {
            UnaryOp::Not => StaticExprType::Boolean,
            UnaryOp::Plus | UnaryOp::Negate => {
                infer_ast_static_type(expr, terms, root_element_id, dfs, term, ns_env, vmap, policy)
            }
        },
        ExprAst::Binary { op, left, right } => match op {
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge
            | BinaryOp::And
            | BinaryOp::Or => StaticExprType::Boolean,
            BinaryOp::IDiv | BinaryOp::Mod => StaticExprType::Integer,
            BinaryOp::Div => {
                let lt = infer_ast_static_type(
                    left,
                    terms,
                    root_element_id,
                    dfs,
                    term,
                    ns_env,
                    vmap,
                    policy,
                );
                let rt = infer_ast_static_type(
                    right,
                    terms,
                    root_element_id,
                    dfs,
                    term,
                    ns_env,
                    vmap,
                    policy,
                );
                match (lt, rt) {
                    (StaticExprType::Double, _) | (_, StaticExprType::Double) => {
                        StaticExprType::Double
                    }
                    (StaticExprType::Float, _) | (_, StaticExprType::Float) => {
                        StaticExprType::Float
                    }
                    _ => StaticExprType::Decimal,
                }
            }
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                let lt = infer_ast_static_type(
                    left,
                    terms,
                    root_element_id,
                    dfs,
                    term,
                    ns_env,
                    vmap,
                    policy,
                );
                let rt = infer_ast_static_type(
                    right,
                    terms,
                    root_element_id,
                    dfs,
                    term,
                    ns_env,
                    vmap,
                    policy,
                );
                if lt == rt {
                    lt
                } else if matches!(
                    (lt, rt),
                    (StaticExprType::Double, _) | (_, StaticExprType::Double)
                ) {
                    StaticExprType::Double
                } else if matches!(
                    (lt, rt),
                    (StaticExprType::Decimal, StaticExprType::Integer)
                        | (StaticExprType::Integer, StaticExprType::Decimal)
                ) {
                    StaticExprType::Decimal
                } else {
                    StaticExprType::Unknown
                }
            }
        },
        ExprAst::FnCall { name, args } => match name.local_name.as_str() {
            "boolean" | "not" | "true" | "false" | "exists" | "empty" | "contains"
            | "starts-with" | "ends-with" | "nilled" | "checkConstraints" | "testBit" => {
                StaticExprType::Boolean
            }
            "count" | "string-length" | "contentLength" | "valueLength" | "occursIndex"
            | "int" | "integer" | "long" | "short" | "byte" | "unsignedInt"
            | "unsignedLong" | "unsignedShort" | "unsignedByte" | "nonNegativeInteger"
            | "year-from-date" | "month-from-date" | "day-from-date" => StaticExprType::Integer,
            "decimal" => StaticExprType::Decimal,
            "float" => StaticExprType::Float,
            "double" => StaticExprType::Double,
            "hexBinary" => StaticExprType::HexBinary,
            "date" => StaticExprType::Date,
            "time" => StaticExprType::Time,
            "dateTime" => StaticExprType::DateTime,
            "concat" | "string" | "substring" | "substring-before" | "substring-after"
            | "upper-case" | "lower-case" | "local-name" | "namespace-uri" | "property" => {
                StaticExprType::String
            }
            _ => {
                if name.local_name == "exactly-one" {
                    args.first().map_or(StaticExprType::Unknown, |a| {
                        infer_ast_static_type(
                            a,
                            terms,
                            root_element_id,
                            dfs,
                            term,
                            ns_env,
                            vmap,
                            policy,
                        )
                    })
                } else {
                    StaticExprType::Unknown
                }
            }
        },
        ExprAst::IfThenElse {
            then_expr,
            else_expr,
            ..
        } => {
            let tt = infer_ast_static_type(
                then_expr,
                terms,
                root_element_id,
                dfs,
                term,
                ns_env,
                vmap,
                policy,
            );
            let et = infer_ast_static_type(
                else_expr,
                terms,
                root_element_id,
                dfs,
                term,
                ns_env,
                vmap,
                policy,
            );
            if tt == et { tt } else { StaticExprType::Unknown }
        }
    }
}

/// Parses an OVC `DfdlProp<String>` AST cleanly without failing schema compilation.
fn parse_ovc_ast(prop: &DfdlProp<String>) -> Option<ExprAst> {
    match prop {
        DfdlProp::Expression(expr) => Some(expr.ast.clone()),
        DfdlProp::Constant(raw) => match crate::expr::PropertySyntax::parse(raw) {
            crate::expr::PropertySyntax::Expression(inner) => crate::expr::parse_expr(inner).ok(),
            crate::expr::PropertySyntax::Literal(lit) => crate::expr::parse_expr(lit.trim()).ok(),
            crate::expr::PropertySyntax::UnterminatedExpression(_) => None,
        },
    }
}

/// Parses an optional raw `{ expr }` string into `(Some(ast), true)` or `(None, false)` if unparseable;
/// returns `None` when the raw string is a plain non-expression literal.
fn parse_optional_braced_expr(raw: &str) -> Option<(Option<ExprAst>, bool)> {
    match crate::expr::PropertySyntax::parse(raw) {
        crate::expr::PropertySyntax::Expression(body) => match crate::expr::parse_expr(body) {
            Ok(ast) => Some((Some(ast), true)),
            Err(_) => Some((None, false)),
        },
        crate::expr::PropertySyntax::UnterminatedExpression(_) => Some((None, false)),
        crate::expr::PropertySyntax::Literal(_) => None,
    }
}

/// Unified, complete collector for every expression-bearing property and statement on `term`
/// (excluding OVC and `setVariable` which have dedicated structured fields on [`TermExprPlan`]).
fn collect_term_dynamic_and_statement_exprs(
    term: &CompiledTerm,
) -> Vec<(ExprOrigin, Option<ExprAst>, bool)> {
    let props = &term.properties;
    let mut out: Vec<(ExprOrigin, Option<ExprAst>, bool)> = Vec::new();

    if let Some(a) = props.encoding_prop.expr_ast() {
        out.push((ExprOrigin::DynamicProperty("encoding"), Some(a.clone()), true));
    }
    if let Some(a) = props.byte_order_prop.expr_ast() {
        out.push((
            ExprOrigin::DynamicProperty("byteOrder"),
            Some(a.clone()),
            true,
        ));
    }
    if let Some(a) = props.length_prop.as_ref().and_then(DfdlProp::expr_ast) {
        out.push((ExprOrigin::Length, Some(a.clone()), true));
    }
    if let Some(a) = props.occurs_count_prop.as_ref().and_then(DfdlProp::expr_ast) {
        out.push((ExprOrigin::OccursCount, Some(a.clone()), true));
    }
    if let Some(a) = props.initiator_prop.as_ref().and_then(DfdlProp::expr_ast) {
        out.push((
            ExprOrigin::DynamicProperty("initiator"),
            Some(a.clone()),
            true,
        ));
    }
    if let Some(a) = props.terminator_prop.as_ref().and_then(DfdlProp::expr_ast) {
        out.push((
            ExprOrigin::DynamicProperty("terminator"),
            Some(a.clone()),
            true,
        ));
    }
    if let Some(a) = props.separator_prop.as_ref().and_then(DfdlProp::expr_ast) {
        out.push((
            ExprOrigin::DynamicProperty("separator"),
            Some(a.clone()),
            true,
        ));
    }
    if let Some(a) = props.nil_value_prop.as_ref().and_then(DfdlProp::expr_ast) {
        out.push((
            ExprOrigin::DynamicProperty("nilValue"),
            Some(a.clone()),
            true,
        ));
    }
    for (prop_name, prop_opt) in [
        ("outputNewLine", props.output_new_line_prop()),
        (
            "textStandardDecimalSeparator",
            props.text_standard_decimal_separator_prop(),
        ),
        (
            "textStandardGroupingSeparator",
            props.text_standard_grouping_separator_prop(),
        ),
        (
            "textStandardExponentRep",
            props.text_standard_exponent_rep_prop(),
        ),
        ("textBooleanTrueRep", props.text_boolean_true_rep_prop()),
        ("textBooleanFalseRep", props.text_boolean_false_rep_prop()),
        ("calendarPattern", props.calendar_pattern_prop()),
        ("calendarLanguage", props.calendar_language_prop()),
        ("calendarTimeZone", props.calendar_time_zone_prop()),
    ] {
        if let Some(a) = prop_opt.and_then(DfdlProp::expr_ast) {
            out.push((ExprOrigin::DynamicProperty(prop_name), Some(a.clone()), true));
        }
    }
    if let Some(a) = props.binary_float_rep_prop().and_then(DfdlProp::expr_ast) {
        out.push((
            ExprOrigin::DynamicProperty("binaryFloatRep"),
            Some(a.clone()),
            true,
        ));
    }
    if let Some(ref ivc) = props.input_value_calc_prop {
        if let Some(a) = ivc.expr_ast() {
            out.push((ExprOrigin::InputValueCalc, Some(a.clone()), true));
        } else if let Some((ast_opt, ok)) = parse_optional_braced_expr(ivc.as_str()) {
            out.push((ExprOrigin::InputValueCalc, ast_opt, ok));
        } else if let Some(ast) = parse_ovc_ast(ivc) {
            out.push((ExprOrigin::InputValueCalc, Some(ast), true));
        }
    }
    if let Some(ref es) = props.escape_scheme {
        for (esc_name, raw_opt) in [
            ("escapeCharacter", es.escape_character.as_deref()),
            ("escapeEscapeCharacter", es.escape_escape_character.as_deref()),
        ] {
            if let Some(raw) = raw_opt {
                if let Some((ast_opt, ok)) = parse_optional_braced_expr(raw) {
                    out.push((ExprOrigin::EscapeScheme(esc_name), ast_opt, ok));
                }
            }
        }
    }
    if let Some(ref cdk_ast) = props.choice_dispatch_key_ast {
        out.push((
            ExprOrigin::ChoiceDispatchKey,
            Some((**cdk_ast).clone()),
            true,
        ));
    } else if let Some(ref raw_cdk) = props.choice_dispatch_key {
        if let Some((ast_opt, ok)) = parse_optional_braced_expr(raw_cdk) {
            out.push((ExprOrigin::ChoiceDispatchKey, ast_opt, ok));
        }
    }
    if props.discriminator_test_kind == TestKind::Expression {
        if let Some(ref a) = props.discriminator_ast {
            out.push((ExprOrigin::Discriminator, Some((**a).clone()), true));
        } else if let Some(ref raw_disc) = props.discriminator {
            if let Some((ast_opt, ok)) = parse_optional_braced_expr(raw_disc) {
                out.push((ExprOrigin::Discriminator, ast_opt, ok));
            }
        }
    }
    if let Some(ref raw_msg) = props.discriminator_message {
        if let Some((ast_opt, ok)) = parse_optional_braced_expr(raw_msg) {
            out.push((ExprOrigin::DiscriminatorMessage, ast_opt, ok));
        }
    }
    for (idx, assert) in props.asserts.iter().enumerate() {
        if assert.test_kind == TestKind::Expression {
            if let Some(ref a) = assert.test_ast {
                out.push((ExprOrigin::Assert(idx), Some(a.clone()), true));
            } else if let Some((ast_opt, ok)) = parse_optional_braced_expr(&assert.test_expr) {
                out.push((ExprOrigin::Assert(idx), ast_opt, ok));
            }
        }
        if let Some(ref msg) = assert.message {
            if let Some((ast_opt, ok)) = parse_optional_braced_expr(msg) {
                out.push((ExprOrigin::AssertMessage(idx), ast_opt, ok));
            }
        }
    }
    for (idx, (_, ast_opt, raw_opt)) in props.new_variable_instances_compiled.iter().enumerate() {
        if let Some(ref a) = ast_opt {
            out.push((
                ExprOrigin::NewVariableInstance(idx),
                Some(a.clone()),
                true,
            ));
        } else if let Some(ref raw) = raw_opt {
            if let Some((parsed_opt, ok)) = parse_optional_braced_expr(raw) {
                out.push((ExprOrigin::NewVariableInstance(idx), parsed_opt, ok));
            }
        }
    }

    out
}

/// Evaluates the 3-state suspension [`Requirement`] induced by `deps` on `reader_id`.
fn deps_suspension_requirement(
    reader_id: NodeId,
    deps: &mut ExprDependencies,
    dfs: &StaticDfsInfo,
    var_writers: &[Vec<NodeId>],
    bit_offset_reqs: &[Requirement],
    ovc_sets: &[Vec<NodeId>],
    suspension_reqs: &[Requirement],
) -> Requirement {
    let mut req = Requirement::NotRequired;
    if deps.has_forward_ovc_dep {
        req = req.join(Requirement::Required);
    }
    if deps.has_unknown_path_dep
        || deps.has_unresolved_var_read
        || deps.has_unparsed_subexpr
        || deps.uses_dynamic_property_fn
    {
        req = req.join(Requirement::Unknown);
    }

    for pref in &deps.path_refs {
        let is_length_fn = matches!(
            pref.kind,
            PathDependencyKind::ContentLength | PathDependencyKind::ValueLength
        );
        let is_fwd_like = matches!(
            pref.direction,
            DependencyDirection::Forward
                | DependencyDirection::Enclosing
                | DependencyDirection::Unknown
        );
        for &tid in &pref.target_nodes {
            let tslot = tid.0 as usize;
            let tgt_susp = suspension_reqs
                .get(tslot)
                .copied()
                .unwrap_or(Requirement::Unknown);
            if tgt_susp.is_needed() {
                req = req.join(tgt_susp);
            }
            if is_length_fn {
                let tgt_offset_req = bit_offset_reqs
                    .get(tslot)
                    .copied()
                    .unwrap_or(Requirement::Unknown);
                let tgt_has_ovc = ovc_sets.get(tslot).is_some_and(|s| !s.is_empty());
                if (is_fwd_like
                    && (tgt_offset_req.is_needed() || tgt_has_ovc || tgt_susp.is_needed()))
                    || (!is_fwd_like && tgt_susp.is_needed())
                {
                    deps.has_forward_length_dep = true;
                    let len_req = if tgt_has_ovc
                        || tgt_offset_req == Requirement::Required
                        || tgt_susp == Requirement::Required
                    {
                        Requirement::Required
                    } else {
                        Requirement::Unknown
                    };
                    req = req.join(len_req);
                }
            }
        }
        if is_length_fn && pref.target_nodes.is_empty() {
            deps.has_forward_length_dep = true;
            req = req.join(Requirement::Unknown);
        }
    }

    for &slot in &deps.var_reads {
        let writers = var_writers
            .get(slot.0 as usize)
            .map_or(&[][..], Vec::as_slice);
        req = req.join(var_read_suspension_req(
            dfs,
            reader_id,
            writers,
            suspension_reqs,
        ));
    }

    req
}

/// Aggregate output returned by [`lower_expr_and_suspension_plans`].
pub(crate) struct LoweredExprPlans {
    pub(crate) expr_plans: Vec<TermExprPlan>,
    pub(crate) suspensions: Vec<SuspensionPlan>,
    pub(crate) expr_inventory: Vec<CompiledExprEntry>,
    pub(crate) unparsed_start_bits_req: Requirement,
}

/// Lowers per-term expression plans ([`TermExprPlan`]), dependency-guided suspension metadata
/// ([`SuspensionPlan`]), the unified [`CompiledExprEntry`] inventory, and the 3-state
/// `unparsed_start_bits` [`Requirement`] once during schema compilation.
pub(crate) fn lower_expr_and_suspension_plans(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    variable_map: &VariableMap,
    unqualified_path_step_policy: UnqualifiedPathStepPolicy,
    slot_len: usize,
) -> DFDLResult<LoweredExprPlans> {
    if slot_len == 0 {
        return Ok(LoweredExprPlans {
            expr_plans: Vec::new(),
            suspensions: Vec::new(),
            expr_inventory: Vec::new(),
            unparsed_start_bits_req: Requirement::NotRequired,
        });
    }

    let dfs = build_static_dfs_info(root_element_id, terms, slot_len)?;

    let mut bit_visiting = vec![false; slot_len];
    let mut bit_computed = vec![false; slot_len];
    let mut bit_offset_reqs = vec![Requirement::NotRequired; slot_len];
    for term in terms {
        let _ = compute_bit_offset_sensitivity(
            terms,
            term.id,
            0,
            &mut bit_visiting,
            &mut bit_computed,
            &mut bit_offset_reqs,
        );
    }

    // Pass 1: resolve direct VarSlots and multi-context markers on every term.
    let mut expr_plans = vec![TermExprPlan::default(); slot_len];
    for term in terms {
        let slot = term.id.0 as usize;
        let Some(ep) = expr_plans.get_mut(slot) else {
            continue;
        };
        let multi_elem = dfs.elem_contexts.get(slot).is_some_and(|c| c.len() > 1);
        let multi_term = dfs.term_contexts.get(slot).is_some_and(|c| c.len() > 1);
        let overflowed = dfs.context_overflow.get(slot).copied().unwrap_or(false);
        ep.is_multi_context = multi_elem || multi_term || overflowed;
        ep.context_overflow = overflowed;
        ep.elem_contexts = dfs.elem_contexts.get(slot).cloned().unwrap_or_default();
        ep.primary_elem_context = dfs
            .primary_elem_contexts
            .get(slot)
            .cloned()
            .unwrap_or_default();

        if let Some(DfdlProp::Expression(ref len_expr)) = term.properties.length_prop {
            if let ExprAst::Variable(ref qn) = len_expr.ast {
                let len_ns = term
                    .properties
                    .binding_namespaces(crate::expr::PropertyKey::Length);
                ep.direct_length_var =
                    resolve_var_expr_slot(root_element_id, terms, len_ns, variable_map, qn);
            }
        }
        ep.set_var_slots = term
            .properties
            .set_variables_compiled
            .iter()
            .map(|(qn, _, _)| variable_map.resolve_slot(qn))
            .collect();
        ep.nvi_var_slots = term
            .properties
            .new_variable_instances_compiled
            .iter()
            .map(|(qn, _, _)| variable_map.resolve_slot(qn))
            .collect();
    }

    // Pass 2: subtree OVC nodes & variable write sets.
    let mut st_visiting = vec![false; slot_len];
    let mut st_computed = vec![false; slot_len];
    let mut ovc_sets = vec![Vec::new(); slot_len];
    let mut write_sets = vec![Vec::new(); slot_len];
    for term in terms {
        collect_subtree_ovc_and_writes(
            terms,
            term.id,
            0,
            &expr_plans,
            &mut st_visiting,
            &mut st_computed,
            &mut ovc_sets,
            &mut write_sets,
        )?;
    }
    let var_writers = collect_var_writers(terms, &expr_plans, variable_map);

    // Pass 3: analyze OVC, setVariable, and all dynamic/statement expressions into the unified ExprId inventory.
    let mut unparsed_unparse_flags = vec![false; slot_len];
    let mut start_bits_req = Requirement::NotRequired;
    let mut dyn_unparse_deps_per_term: Vec<Vec<ExprDependencies>> = vec![Vec::new(); slot_len];
    let mut expr_inventory: Vec<CompiledExprEntry> = Vec::new();
    let mut suspensions = vec![SuspensionPlan::empty_for_lowering(); slot_len];

    let record_start_bits = |deps: &ExprDependencies, parsed: bool, req: &mut Requirement| {
        if deps.uses_length_fn {
            *req = req.join(Requirement::Required);
        } else if !parsed || deps.has_unparsed_subexpr || deps.uses_dynamic_property_fn {
            *req = req.join(Requirement::Unknown);
        }
    };

    for term in terms {
        let slot = term.id.0 as usize;
        let Some(ep) = expr_plans.get_mut(slot) else {
            continue;
        };
        let Some(sp) = suspensions.get_mut(slot) else {
            continue;
        };
        let bo_req = bit_offset_reqs
            .get(slot)
            .copied()
            .unwrap_or(Requirement::Unknown);
        sp.bit_offset_req = bo_req;
        sp.content_depends_on_bit_offset = bo_req.is_needed();
        sp.subtree_ovc_nodes = ovc_sets.get(slot).cloned().unwrap_or_default();
        sp.writes_vars = write_sets.get(slot).cloned().unwrap_or_default();

        if let Some(ref ovc_prop) = term.properties.output_value_calc_prop {
            let ovc_origin = ExprOrigin::OutputValueCalc;
            let ovc_ns = term
                .properties
                .binding_namespaces(crate::expr::PropertyKey::OutputValueCalc);
            let ast_opt = parse_ovc_ast(ovc_prop);
            let (deps, parsed) = if let Some(ref ast) = ast_opt {
                (
                    analyze_expr_ast(
                        ast,
                        root_element_id,
                        terms,
                        &dfs,
                        term,
                        ovc_ns,
                        variable_map,
                        &ovc_sets,
                        unqualified_path_step_policy,
                    ),
                    true,
                )
            } else {
                if let Some(u) = unparsed_unparse_flags.get_mut(slot) {
                    *u = true;
                }
                sp.has_unknown_dep = true;
                (ExprDependencies::default(), false)
            };
            record_start_bits(&deps, parsed, &mut start_bits_req);
            extend_unique(&mut sp.reads_vars, &deps.var_reads);
            sp.uses_length_fn |= deps.uses_length_fn;
            sp.has_unknown_dep |= deps.has_unknown_path_dep
                || deps.has_unresolved_var_read
                || deps.has_unparsed_subexpr
                || deps.uses_dynamic_property_fn;
            for pref in &deps.path_refs {
                if matches!(
                    pref.direction,
                    DependencyDirection::Forward
                        | DependencyDirection::Enclosing
                        | DependencyDirection::Unknown
                ) {
                    extend_unique(&mut sp.forward_target_nodes, &pref.target_nodes);
                }
            }
            let eid = ExprId(expr_inventory.len() as u32);
            let ns_override = (!ovc_ns.is_empty()
                && ovc_ns != term.properties.in_scope_namespaces.as_slice())
            .then(|| ovc_ns.to_vec());
            let source_line = term
                .properties
                .binding_source_line(crate::expr::PropertyKey::OutputValueCalc);
            let bound_op = lower_bound_expr_op(
                ast_opt.as_ref(),
                root_element_id,
                terms,
                ovc_ns,
                variable_map,
            );
            expr_inventory.push(CompiledExprEntry {
                id: eid,
                owner: term.id,
                origin: ovc_origin,
                ast: ast_opt,
                bound_op,
                deps: deps.clone(),
                parsed,
                ns_env: ns_override,
                source_line,
            });
            ep.expr_ids.push(eid);
            ep.record_direct_handle(ovc_origin, eid);
            if parsed {
                ep.ovc_deps = Some(deps);
            }
        }

        for (sv_idx, (_, ast_opt, raw)) in term.properties.set_variables_compiled.iter().enumerate()
        {
            let sv_origin = ExprOrigin::SetVariable(sv_idx);
            let (deps, parsed, entry_ast) = if let Some(ast) = ast_opt {
                (
                    analyze_expr_ast(
                        ast,
                        root_element_id,
                        terms,
                        &dfs,
                        term,
                        &term.properties.in_scope_namespaces,
                        variable_map,
                        &ovc_sets,
                        unqualified_path_step_policy,
                    ),
                    true,
                    Some(ast.clone()),
                )
            } else if let Some((parsed_opt, ok)) = parse_optional_braced_expr(raw) {
                if let Some(ast) = parsed_opt {
                    (
                        analyze_expr_ast(
                            &ast,
                            root_element_id,
                            terms,
                            &dfs,
                            term,
                            &term.properties.in_scope_namespaces,
                            variable_map,
                            &ovc_sets,
                            unqualified_path_step_policy,
                        ),
                        ok,
                        Some(ast),
                    )
                } else {
                    if let Some(u) = unparsed_unparse_flags.get_mut(slot) {
                        *u = true;
                    }
                    sp.has_unknown_dep = true;
                    (ExprDependencies::default(), false, None)
                }
            } else {
                (ExprDependencies::default(), true, None)
            };
            record_start_bits(&deps, parsed, &mut start_bits_req);
            extend_unique(&mut sp.reads_vars, &deps.var_reads);
            sp.uses_length_fn |= deps.uses_length_fn;
            sp.has_unknown_dep |= deps.has_unknown_path_dep
                || deps.has_unresolved_var_read
                || deps.has_unparsed_subexpr
                || deps.uses_dynamic_property_fn;
            for pref in &deps.path_refs {
                if matches!(
                    pref.direction,
                    DependencyDirection::Forward
                        | DependencyDirection::Enclosing
                        | DependencyDirection::Unknown
                ) {
                    extend_unique(&mut sp.forward_target_nodes, &pref.target_nodes);
                }
            }
            let eid = ExprId(expr_inventory.len() as u32);
            let source_line = term
                .properties
                .ext
                .as_deref()
                .and_then(|e| e.set_variable_lines.get(sv_idx).copied().flatten())
                .and_then(|l| u32::try_from(l).ok());
            let bound_op = lower_bound_expr_op(
                entry_ast.as_ref(),
                root_element_id,
                terms,
                &term.properties.in_scope_namespaces,
                variable_map,
            );
            expr_inventory.push(CompiledExprEntry {
                id: eid,
                owner: term.id,
                origin: sv_origin,
                ast: entry_ast,
                bound_op,
                deps: deps.clone(),
                parsed,
                ns_env: None,
                source_line,
            });
            ep.expr_ids.push(eid);
            ep.record_direct_handle(sv_origin, eid);
            ep.set_var_deps.push(deps);
        }

        let collected = collect_term_dynamic_and_statement_exprs(term);
        for (origin, ast_opt, parsed) in collected {
            let affects_unparse = origin.affects_unparse_suspension();
            let prop_key = origin.property_key_name();
            let origin_ns = prop_key
                .as_ref()
                .map_or(term.properties.in_scope_namespaces.as_slice(), |pk| {
                    term.properties.binding_namespaces(pk.clone())
                });
            let deps = if let Some(ref ast) = ast_opt {
                analyze_expr_ast(
                    ast,
                    root_element_id,
                    terms,
                    &dfs,
                    term,
                    origin_ns,
                    variable_map,
                    &ovc_sets,
                    unqualified_path_step_policy,
                )
            } else {
                ExprDependencies::default()
            };
            record_start_bits(&deps, parsed, &mut start_bits_req);
            if !parsed && affects_unparse {
                if let Some(u) = unparsed_unparse_flags.get_mut(slot) {
                    *u = true;
                }
                sp.has_unknown_dep = true;
            }
            extend_unique(&mut ep.dynamic_prop_var_reads, &deps.var_reads);
            ep.dynamic_prop_has_length_fn |= deps.uses_length_fn;
            sp.uses_length_fn |= deps.uses_length_fn;

            if affects_unparse {
                extend_unique(&mut sp.reads_vars, &deps.var_reads);
                ep.dynamic_prop_has_forward_dep |= deps.has_forward_path_dep
                    || deps.has_unknown_path_dep
                    || deps.has_unresolved_var_read
                    || deps.has_unparsed_subexpr
                    || deps.uses_dynamic_property_fn;
                sp.has_unknown_dep |= deps.has_unknown_path_dep
                    || deps.has_unresolved_var_read
                    || deps.has_unparsed_subexpr
                    || deps.uses_dynamic_property_fn;
                for pref in &deps.path_refs {
                    if matches!(
                        pref.direction,
                        DependencyDirection::Forward
                            | DependencyDirection::Enclosing
                            | DependencyDirection::Unknown
                    ) {
                        extend_unique(&mut sp.forward_target_nodes, &pref.target_nodes);
                    }
                }
                if let Some(dyn_list) = dyn_unparse_deps_per_term.get_mut(slot) {
                    dyn_list.push(deps.clone());
                }
            }

            let eid = ExprId(expr_inventory.len() as u32);
            let ns_override = (!origin_ns.is_empty()
                && origin_ns != term.properties.in_scope_namespaces.as_slice())
            .then(|| origin_ns.to_vec());
            let source_line = prop_key
                .and_then(|pk| term.properties.binding_source_line(pk))
                .or_else(|| match origin {
                    ExprOrigin::NewVariableInstance(idx) => term
                        .properties
                        .ext
                        .as_deref()
                        .and_then(|e| e.new_variable_instance_lines.get(idx).copied().flatten())
                        .and_then(|l| u32::try_from(l).ok()),
                    _ => None,
                });
            let bound_op = lower_bound_expr_op(
                ast_opt.as_ref(),
                root_element_id,
                terms,
                origin_ns,
                variable_map,
            );
            expr_inventory.push(CompiledExprEntry {
                id: eid,
                owner: term.id,
                origin,
                ast: ast_opt,
                bound_op,
                deps,
                parsed,
                ns_env: ns_override,
                source_line,
            });
            ep.expr_ids.push(eid);
            ep.record_direct_handle(origin, eid);
        }
    }

    // Pass 4: bounded fixed-point propagation for 3-state suspension reachability & subtree metadata.
    let mut suspension_reqs = vec![Requirement::NotRequired; slot_len];
    let mut changed = true;
    let mut iterations = 0usize;
    while changed && iterations < MAX_COMPILE_FIXED_POINT_ITERS {
        changed = false;
        iterations = iterations.saturating_add(1);
        for term in terms {
            let slot = term.id.0 as usize;
            let mut term_req = if unparsed_unparse_flags.get(slot).copied().unwrap_or(false) {
                Requirement::Unknown
            } else {
                Requirement::NotRequired
            };
            if let Some(ep) = expr_plans.get_mut(slot) {
                if let Some(ref mut ovc) = ep.ovc_deps {
                    term_req = term_req.join(deps_suspension_requirement(
                        term.id,
                        ovc,
                        &dfs,
                        &var_writers,
                        &bit_offset_reqs,
                        &ovc_sets,
                        &suspension_reqs,
                    ));
                }
                for sv_dep in &mut ep.set_var_deps {
                    term_req = term_req.join(deps_suspension_requirement(
                        term.id,
                        sv_dep,
                        &dfs,
                        &var_writers,
                        &bit_offset_reqs,
                        &ovc_sets,
                        &suspension_reqs,
                    ));
                }
                if ep.dynamic_prop_has_forward_dep {
                    term_req = term_req.join(Requirement::Required);
                }
            }
            if let Some(dyn_deps) = dyn_unparse_deps_per_term.get_mut(slot) {
                for dyn_dep in dyn_deps {
                    term_req = term_req.join(deps_suspension_requirement(
                        term.id,
                        dyn_dep,
                        &dfs,
                        &var_writers,
                        &bit_offset_reqs,
                        &ovc_sets,
                        &suspension_reqs,
                    ));
                }
            }

            let children: Vec<NodeId> = match &term.kind {
                TermKind::Element(el) => match el.type_ir {
                    CompiledType::Complex(cid) => alloc::vec![cid],
                    CompiledType::Simple(_) => Vec::new(),
                },
                TermKind::Sequence(seq) => seq.members.clone(),
                TermKind::Choice(ch) => ch.branches.clone(),
                TermKind::GroupRef(gid) => alloc::vec![*gid],
            };
            for child_id in children {
                let cslot = child_id.0 as usize;
                let child_req = suspension_reqs
                    .get(cslot)
                    .copied()
                    .unwrap_or(Requirement::Unknown);
                term_req = term_req.join(child_req);
                let child_reads = suspensions
                    .get(cslot)
                    .map(|cs| cs.reads_vars.clone())
                    .unwrap_or_default();
                let child_targets = suspensions
                    .get(cslot)
                    .map(|cs| cs.forward_target_nodes.clone())
                    .unwrap_or_default();
                let child_uses_len = suspensions.get(cslot).is_some_and(|cs| cs.uses_length_fn);
                let child_unk = suspensions.get(cslot).is_some_and(|cs| cs.has_unknown_dep);
                if let Some(sp) = suspensions.get_mut(slot) {
                    let prev_r = sp.reads_vars.len();
                    let prev_t = sp.forward_target_nodes.len();
                    let prev_u = sp.uses_length_fn;
                    let prev_k = sp.has_unknown_dep;
                    extend_unique(&mut sp.reads_vars, &child_reads);
                    extend_unique(&mut sp.forward_target_nodes, &child_targets);
                    sp.uses_length_fn |= child_uses_len;
                    sp.has_unknown_dep |= child_unk;
                    if sp.reads_vars.len() != prev_r
                        || sp.forward_target_nodes.len() != prev_t
                        || sp.uses_length_fn != prev_u
                        || sp.has_unknown_dep != prev_k
                    {
                        changed = true;
                    }
                }
            }

            if let Some(cur) = suspension_reqs.get_mut(slot) {
                let next = cur.join(term_req);
                if next != *cur {
                    *cur = next;
                    changed = true;
                }
            }
            if let Some(sp) = suspensions.get_mut(slot) {
                let req = suspension_reqs
                    .get(slot)
                    .copied()
                    .unwrap_or(Requirement::Unknown);
                sp.suspension_req = req;
                sp.can_suspend_refined = req.is_needed();
            }
        }
    }

    // If the fixed-point iteration cap was reached without converging, degrade all unproven terms
    // conservatively to `Requirement::Unknown` rather than leaving stale `NotRequired` flags.
    if changed {
        start_bits_req = start_bits_req.join(Requirement::Unknown);
        for (slot, sp) in suspensions.iter_mut().enumerate() {
            let cur = suspension_reqs
                .get(slot)
                .copied()
                .unwrap_or(Requirement::Unknown);
            let degraded = cur.join(Requirement::Unknown);
            sp.suspension_req = degraded;
            sp.can_suspend_refined = degraded.is_needed();
            sp.has_unknown_dep = true;
        }
    }

    Ok(LoweredExprPlans {
        expr_plans,
        suspensions,
        expr_inventory,
        unparsed_start_bits_req: start_bits_req,
    })
}
