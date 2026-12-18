//! Resolved expression plans (`TermExprPlan`) and dependency-guided suspension metadata
//! (`SuspensionPlan`) lowered once into `SemanticSchema`.
//!
//! # Architecture Role
//!
//! During Semantic IR (SIR) lowering, this module compiles and statically analyzes every DFDL
//! expression across schema properties (`outputValueCalc`, `inputValueCalc`, `length`,
//! `occursCount`, `choiceDispatchKey`, dynamic delimiters/encodings/byte orders, escape-scheme
//! characters) and annotation statements (`setVariable`, `newVariableInstance`, `assert`,
//! `discriminator`). Each expression is assigned a dense [`ExprId`] handle in the unified
//! expression inventory (`CompiledExprEntry`), optionally paired with a zero-AST-walk
//! [`BoundExprOp`] fast path and per-term [`TermExprPlan`] / [`SuspensionPlan`] summaries
//! consumed by `ParserEngine`, `UnparserEngine`, and `dfdl-jit`.
//!
//! # Key Invariants
//!
//! - **Four-Pass Lowering Pipeline**: `lower_expr_and_suspension_plans` builds multi-context
//!   DFS intervals and bit-offset sensitivity first, then executes Pass 1 (direct `VarSlot`
//!   handles and enclosing context stacks), Pass 2 (bottom-up subtree OVC/write sets), Pass 3
//!   (unified `ExprId` inventory and local dependency extraction), and Pass 4 (bounded
//!   fixed-point suspension reachability propagation).
//! - **Conservative Three-State Lattice**: Suspension and bit-offset tracking follow the
//!   `Requirement` lattice (`NotRequired < Unknown < Required`). Unparsed expressions,
//!   path predicates, unordered sequences, context overflows, or iteration-cap exhaustion
//!   degrade conservatively to `Requirement::Unknown` rather than omitting runtime guards.
//! - **Bounded Compile-Time Complexity**: Graph traversal depth is capped at
//!   `MAX_COMPILE_GRAPH_DEPTH`, per-node context enumeration at `MAX_COMPILE_NODE_CONTEXTS`,
//!   and fixed-point convergence at `MAX_COMPILE_FIXED_POINT_ITERS`.
//! - **Zero-Cost O(1) Lookups**: Pre-resolved `VarSlot` handles and direct `ExprId` fields on
//!   `TermExprPlan` eliminate runtime QName resolution and property-store scanning on hot paths.
//!
//! # Lowering Pipeline
//!
//! ```text
//! CompiledTerm[] + VariableMap
//!   |
//!   +--> Pre-pass A: build_static_dfs_info ---------> StaticDfsInfo (multi-context stacks, DFS ticks)
//!   +--> Pre-pass B: compute_bit_offset_sensitivity -> bit_offset_reqs: Requirement[]
//!   +--> Pass 1:     direct VarSlots & contexts ----> TermExprPlan[]
//!   +--> Pass 2:     collect_subtree_ovc_and_writes -> ovc_sets, write_sets, var_writers
//!   +--> Pass 3:     analyze_expr_ast & lower_bound_expr_op -> CompiledExprEntry[] (ExprId inventory)
//!   +--> Pass 4:     fixed-point suspension join ---> SuspensionPlan[] + unparsed_start_bits_req
//! ```
//!
//! # Determinism & Edge Cases
//!
//! - **Detached Terms**: Terms unreachable from `root_element_id` (such as unit-test fragments)
//!   are traversed in a secondary DFS pass masked by `root_reachable` so detached fragments
//!   receive valid DFS intervals without polluting live root-reachable nodes.
//! - **Namespace Overrides**: Imported `dfdl:defineFormat` references can bind properties under
//!   different XML namespace prefixes than the referencing element; `CompiledExprEntry::ns_env`
//!   captures that override only when it differs from `term.properties.in_scope_namespaces`.
//!
//! # Consumer Integration
//!
//! - **`ParserEngine`**: Uses `TermExprPlan::direct_expr_id` / `direct_length_var` and
//!   `CompiledExprEntry::bound_op` for O(1) evaluation of `length`, `occursCount`,
//!   `choiceDispatchKey`, `inputValueCalc`, `assert`, `discriminator`, and `setVariable`.
//! - **`UnparserEngine`**: Consults `SuspensionPlan::can_suspend_refined` to elide suspensions
//!   for backward/constant terms, `forward_target_nodes` / `reads_vars` to schedule suspended
//!   batches, and `unparsed_start_bits_req` / `content_depends_on_bit_offset` to skip
//!   per-element bit-offset bookkeeping when no `contentLength`/`valueLength` needs it.
//! - **`dfdl-jit`**: Lowers `BoundExprOp` fast paths and `StaticExprType` annotations into
//!   specialized native evaluation paths without re-resolving XPath or variable metadata.
//!
//! # Static Ordering Semantics
//!
//! Relative order between a referencing term `S` and target `T` is proven `Backward` only when
//! `max_enter_order[T] < min_enter_order[S]` across every static reuse context, neither node
//! has `context_overflow`, `T` is not an enclosing ancestor of `S`, and no `(S, T)` pair has an
//! unordered sequence (`sequenceKind="unordered"`) as its lowest common ancestor. Any violation
//! widens conservatively to `DependencyDirection::Unknown` (or `Enclosing`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) / [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (Escape Schemes)
//! - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:assert`) and [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:discriminator`)
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (`dfdl:defineVariable`, `dfdl:newVariableInstance`, `dfdl:setVariable`)
//! - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing and Suspensions)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and Skip Properties)
//! - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (`dfdl:choiceDispatchKey`) and [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCount`)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc` and `dfdl:outputValueCalc`)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (`DFDL` Expressions, Path Resolution, Built-in Functions, and Forward References)
//! - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Implementation-Defined Limits)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) and [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)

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
///
/// Determines whether referencing a target node only inspects its logical value, queries
/// its serialized content/value region length, or tests structural multiplicity. Distinguishing
/// these roles lets suspension analysis treat `dfdl:contentLength` / `dfdl:valueLength` as
/// bit-offset-sensitive even when the target element has no `dfdl:outputValueCalc`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Content and Value Regions)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (`dfdl:contentLength`, `dfdl:valueLength`, and XPath Node Functions)
///
/// # Suspension Impact
///
/// - `ValueRead` triggers `has_forward_ovc_dep` when targeting a forward/enclosing/unknown
///   OVC-bearing subtree.
/// - `ContentLength` / `ValueLength` sets `uses_length_fn = true` and triggers
///   `has_forward_length_dep` in Pass 4 whenever the target is bit-offset-sensitive, OVC-bearing,
///   or suspending.
/// - `CountOrExists` inspects structural presence/multiplicity without forcing OVC value readiness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathDependencyKind {
    /// Direct logical or typed value read (`../a`, `../a + 1`).
    ///
    /// Depends on the target infoset element's parsed or unparsed logical value; triggers an
    /// unparse suspension when the target is downstream/enclosing and bears `dfdl:outputValueCalc`.
    ValueRead,
    /// Wire bit/byte/character length via `dfdl:contentLength(target, units)`.
    ///
    /// Measures the full content region (including representation and alignment/padding within
    /// content) and depends on target bit offset, OVC completion, or target suspension state.
    /// Second argument specifies units (`"bits"`, `"bytes"`, or `"characters"`).
    ContentLength,
    /// Value bit/byte/character length via `dfdl:valueLength(target, units)`.
    ///
    /// Measures only the value region (excluding leading/trailing skip, alignment, and
    /// padding/delimiters) and shares unparse length-suspension sensitivity with `ContentLength`.
    /// Second argument specifies units (`"bits"`, `"bytes"`, or `"characters"`).
    ValueLength,
    /// Structural presence or multiplicity query (`fn:count`, `fn:exists`, `fn:empty`).
    ///
    /// Inspects infoset tree structure rather than a scalar value or serialized bit length,
    /// so it does not trigger OVC value suspensions (`has_forward_ovc_dep`).
    CountOrExists,
}

/// Relative evaluation-order classification between a referencing term and a resolved target.
///
/// Computed statically across all recorded DFS contexts (`elem_contexts` and `term_contexts`).
/// A definite `Backward` or `SelfRef` classification requires agreement across every static
/// schema context without `context_overflow` or an unordered sequence LCA.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparse Order and Suspensions)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Forward References in Expressions)
///
/// # Context Aggregation
///
/// When a path resolves to multiple candidate `NodeId`s (for instance, matching siblings across
/// choice alternatives), `walk_expr_ast` merges their individual directions via an exact-match
/// join: identical directions preserve that direction, while any mismatch widens to `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyDirection {
    /// Expression references the current term itself (`.`).
    ///
    /// Typically occurs in `dfdl:assert` or `dfdl:discriminator` predicates validating the
    /// just-parsed value of the owning element; never induces a forward OVC suspension.
    SelfRef,
    /// Target precedes the referencing term in deterministic document unparse/parse order.
    ///
    /// Proven when the target's maximum DFS enter tick across all contexts is strictly less
    /// than the referencing term's minimum DFS enter tick and no enclosing/unordered ambiguity exists.
    /// Backward references execute inline without creating unparse suspensions.
    Backward,
    /// Target follows the referencing term in deterministic document order.
    ///
    /// Proven when the target's minimum DFS enter tick strictly exceeds the referencing term's
    /// maximum DFS enter tick; forward references during unparsing normally induce suspensions.
    /// Recorded in `SuspensionPlan::forward_target_nodes` for readiness scheduling.
    Forward,
    /// Target is an enclosing ancestor complex element (`..` / ancestor path).
    ///
    /// Because an ancestor's full content/value region and OVC evaluation may not settle until
    /// sibling or parent unparsing finishes, enclosing targets are treated as forward-like for suspensions.
    /// Typically arises in expressions like `dfdl:contentLength(..)` or `../@attr`.
    Enclosing,
    /// Relative order cannot be statically guaranteed (e.g. `sequenceKind="unordered"`, dynamic
    /// choice alternatives, predicated paths, or unresolved relative paths).
    ///
    /// Also returned when `elem_contexts` / `term_contexts` overflow `MAX_COMPILE_NODE_CONTEXTS`
    /// or DFS intervals overlap across distinct reuse sites.
    /// Forces `has_unknown_path_dep = true` and `Requirement::Unknown` suspension tracking.
    Unknown,
}

/// Static XPath / DFDL type summary inferred during Semantic IR lowering.
///
/// Provides a coarse compile-time approximation of an expression's result type so consumers
/// can select specialized evaluation/lowering paths without sacrificing soundness. Heterogeneity
/// across branches or candidate path targets widens conservatively to `StaticExprType::Unknown`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220) (Expression Type System and Conversions)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in Datatypes)
///
/// # Type Promotion & Widening
///
/// Arithmetic `+`, `-`, `*` preserve equal operand types, promote any `Double` combination to
/// `Double`, and promote `(Decimal, Integer)` pairs to `Decimal`; any incompatible operand pair
/// or heterogeneous branch widens conservatively to `StaticExprType::Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaticExprType {
    /// `xs:boolean` (`true`/`false` predicates, logical operators, comparisons).
    ///
    /// Produced by relational operators (`=`, `!=`, `<`, `<=`, `>`, `>=`), `and`/`or`,
    /// `fn:not`, `fn:exists`, `fn:empty`, `dfdl:checkConstraints`, and `dfdl:testBit`.
    Boolean,
    /// Integral numeric family (`xs:int`, `xs:long`, `xs:byte`, `xs:unsigned*`, etc.).
    ///
    /// Also inferred for `idiv`, `mod`, `fn:count`, `fn:string-length`, `dfdl:contentLength`,
    /// `dfdl:valueLength`, `dfdl:occursIndex`, and calendar component extractors.
    Integer,
    /// `xs:decimal` (also used for arbitrary-precision `xs:integer` literals/elements).
    ///
    /// Inferred for `xs:decimal` constructors, arbitrary-precision `xs:integer` schema types,
    /// and XPath `div` when neither operand is `Float` or `Double`.
    Decimal,
    /// `xs:float` (IEEE 754 single-precision floating point).
    ///
    /// Widens to `Double` when combined with a `Double` operand under `+`, `-`, `*`, or `div`.
    Float,
    /// `xs:double` (IEEE 754 double-precision floating point).
    ///
    /// Dominates `Float`, `Decimal`, and `Integer` under XPath numeric promotion rules.
    Double,
    /// `xs:string` (character strings and string-returning XPath functions).
    ///
    /// Inferred for string literals, `xs:string` elements/variables, string functions, and
    /// `dfdl:property(name)`.
    String,
    /// `xs:hexBinary` (raw binary byte strings).
    ///
    /// Inferred for `xs:hexBinary` literals, elements, variables, and `xs:hexBinary(...)` casts.
    HexBinary,
    /// `xs:date` (calendar date without time of day).
    ///
    /// Inferred for `xs:date` literals, elements, variables, and `xs:date(...)` casts.
    Date,
    /// `xs:time` (time of day without calendar date).
    ///
    /// Inferred for `xs:time` literals, elements, variables, and `xs:time(...)` casts.
    Time,
    /// `xs:dateTime` (combined calendar date and time).
    ///
    /// Inferred for `xs:dateTime` literals, elements, variables, and `xs:dateTime(...)` casts.
    DateTime,
    /// Complex element / node sequence (`CompiledType::Complex`).
    ///
    /// Inferred when a path resolves exclusively to complex elements (e.g. targets passed to
    /// `dfdl:contentLength`, `dfdl:valueLength`, `fn:count`, or `fn:exists`).
    Node,
    /// Type could not be narrowed statically (unresolved paths, mixed-type branches, or unparsed ASTs).
    ///
    /// Forces callers to retain dynamic `DfdlValue` coercion at runtime.
    Unknown,
}

impl StaticExprType {
    /// Maps a [`DfdlSimpleType`] to its coarse static expression type.
    ///
    /// # Arguments
    ///
    /// - `st`: Resolved DFDL/XSD simple type of an element or variable definition.
    ///
    /// # Returns
    ///
    /// The corresponding `StaticExprType` variant. Arbitrary-precision `DfdlSimpleType::Integer`
    /// maps to `StaticExprType::Decimal` to match `DfdlValue::Decimal` representation semantics,
    /// whereas fixed-width signed/unsigned types and `NonNegativeInteger` map to `StaticExprType::Integer`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Types)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in Datatypes)
    #[inline]
    #[must_use]
    pub const fn from_simple_type(st: DfdlSimpleType) -> Self {
        match st {
            DfdlSimpleType::String => Self::String,
            DfdlSimpleType::Boolean => Self::Boolean,
            // Arbitrary-precision `xs:integer` shares `DfdlValue::Decimal` backing with `xs:decimal`.
            DfdlSimpleType::Decimal | DfdlSimpleType::Integer => Self::Decimal,
            DfdlSimpleType::Float => Self::Float,
            DfdlSimpleType::Double => Self::Double,
            DfdlSimpleType::HexBinary => Self::HexBinary,
            DfdlSimpleType::Date => Self::Date,
            DfdlSimpleType::Time => Self::Time,
            DfdlSimpleType::DateTime => Self::DateTime,
            // Fixed-width integer primitives and `xs:nonNegativeInteger` normalize to `Integer`.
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
///
/// Captures all candidate target element `NodeId`s reachable across active schema contexts,
/// their unified static type, the role of the reference, and whether any path step carried
/// an index or filter predicate (`[i]` / `[pred]`).
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Forward References)
///
/// # Edge Cases
///
/// - Empty `target_nodes` indicates static path resolution failed (e.g., broken schema path
///   or detached fragment), which sets `has_unknown_path_dep = true` and `has_forward_path_dep = true`.
/// - Multiple `target_nodes` occur when a relative or absolute path traverses a `xs:choice`
///   containing identically named sibling elements across branches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPathRef {
    /// Matching candidate target element [`NodeId`]s (may hold multiple choice/sibling matches).
    ///
    /// Empty when static path resolution failed to match any schema node.
    pub target_nodes: Vec<NodeId>,
    /// Inferred static type across candidate target terms.
    ///
    /// Widens to `StaticExprType::Unknown` if `target_nodes` is empty or heterogeneous.
    pub target_type: StaticExprType,
    /// Whether this path reads a value, measures length, or counts nodes.
    pub kind: PathDependencyKind,
    /// Static evaluation direction relative to the owning term.
    pub direction: DependencyDirection,
    /// `true` when any path step contains an index or expression predicate.
    ///
    /// Predicated paths introduce dynamic occurrence selection and therefore force
    /// `has_unknown_path_dep` to `true` even if `target_nodes` is non-empty.
    pub has_predicate: bool,
}

/// Unique identifier for one expression entry in `SemanticSchema`'s
/// unified expression inventory.
///
/// Encodes a 0-based index into `SemanticSchema::expr_inventory` (`u32`). Stored in `TermExprPlan`
/// and `RuntimeValue::Dynamic` handles to give runtime engines O(1) access to pre-parsed ASTs,
/// `BoundExprOp` fast paths, lexical namespace overrides, and source line metadata.
///
/// # Layout & Bounds
///
/// Uses a compact 4-byte `u32` newtype so `Option<ExprId>` remains 8 bytes and fits densely
/// inside `TermExprPlan` and `RuntimeValue<T>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExprId(pub u32);

/// Compact index into `SemanticSchema`'s `TermExprPlan` pool.
///
/// Allows deduplicated or shared expression plans to be referenced by `u32` slot index (`0`-based)
/// rather than embedding full `TermExprPlan` structs inside every `SemanticTerm`.
///
/// # Indexing
///
/// Call [`TermExprPlanId::as_usize`] to index directly into `SemanticSchema::expr_plans`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TermExprPlanId(pub u32);

impl TermExprPlanId {
    /// Zero-based pool slot index.
    ///
    /// # Returns
    ///
    /// The underlying `u32` slot widened to `usize` for slice indexing into the `TermExprPlan` pool.
    #[inline]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }
}

/// Compact index into `SemanticSchema`'s deduplicated `SuspensionPlan` pool.
///
/// Enables structural deduplication of identical `SuspensionPlan` records across terms that share
/// the same dependency and bit-offset profile.
///
/// # Indexing
///
/// Call [`SuspensionPlanId::as_usize`] to index directly into `SemanticSchema::suspensions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SuspensionPlanId(pub u32);

impl SuspensionPlanId {
    /// Zero-based pool slot index.
    ///
    /// # Returns
    ///
    /// The underlying `u32` slot widened to `usize` for slice indexing into the `SuspensionPlan` pool.
    #[inline]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }
}

/// Unified SIR property value that is either a static constant lowered at schema compile time
/// or a dynamic expression bound to an [`ExprId`] handle in `SemanticSchema::expr_inventory`.
///
/// Replaces separate constant-value vs expression-string checks across `SemanticTerm` properties
/// with a single discriminated representation.
///
/// # Edge Cases
///
/// `RuntimeValue::Dynamic(None)` occurs only when a term property is lowered standalone outside a
/// full `SemanticSchema` (e.g., before inventory backpatching or in isolated unit tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuntimeValue<T> {
    /// Static constant property value resolved entirely at schema compile time.
    Static(T),
    /// Runtime-evaluated expression referencing [`ExprId`] in `SemanticSchema`
    /// (`None` only when lowered standalone outside a `SemanticSchema`).
    Dynamic(Option<ExprId>),
}

impl<T> RuntimeValue<T> {
    /// Returns `true` when this value is a static constant.
    ///
    /// # Returns
    ///
    /// `true` for `RuntimeValue::Static`, `false` for `RuntimeValue::Dynamic`.
    ///
    /// # Usage
    ///
    /// Fast-path callers check `is_static()` before invoking expression evaluation.
    #[inline]
    #[must_use]
    pub const fn is_static(&self) -> bool {
        matches!(self, Self::Static(_))
    }

    /// Returns `true` when this value must be evaluated dynamically at runtime.
    ///
    /// # Returns
    ///
    /// `true` for `RuntimeValue::Dynamic`, `false` for `RuntimeValue::Static`.
    ///
    /// # Usage
    ///
    /// Mirrors `!self.is_static()` for readability at dynamic property dispatch sites.
    #[inline]
    #[must_use]
    pub const fn is_dynamic(&self) -> bool {
        matches!(self, Self::Dynamic(_))
    }

    /// Returns a reference to the static constant value, or `None` when dynamic.
    ///
    /// # Returns
    ///
    /// `Some(&T)` when `self` is `RuntimeValue::Static`, otherwise `None`.
    ///
    /// # Edge Cases
    ///
    /// Prefer [`Self::static_copied`] when `T: Copy` (such as `usize`, `bool`, or enums) to
    /// avoid lifetime borrows across property helpers.
    #[inline]
    #[must_use]
    pub const fn static_ref(&self) -> Option<&T> {
        match self {
            Self::Static(v) => Some(v),
            Self::Dynamic(_) => None,
        }
    }

    /// Returns the bound [`ExprId`] handle when this property is dynamic and bound.
    ///
    /// # Returns
    ///
    /// `Some(ExprId)` for bound dynamic expressions; `None` for static constants or unbound
    /// standalone dynamic placeholders.
    ///
    /// # Usage
    ///
    /// Pass the returned `ExprId` into `SemanticSchema::expr_entry` to retrieve the AST,
    /// `BoundExprOp` fast path, and namespace override.
    #[inline]
    #[must_use]
    pub const fn expr_id(&self) -> Option<ExprId> {
        match *self {
            Self::Static(_) => None,
            Self::Dynamic(id) => id,
        }
    }

    /// Binds `id` when this value is [`Self::Dynamic`].
    ///
    /// No-op when `self` is `RuntimeValue::Static`, preserving compile-time constants during
    /// semantic lowering backpatching.
    ///
    /// # Arguments
    ///
    /// - `id`: Optional unified `ExprId` assigned during `SemanticSchema` expression inventory creation.
    #[inline]
    pub fn bind_expr_id(&mut self, id: Option<ExprId>) {
        if let Self::Dynamic(ref mut slot) = *self {
            *slot = id;
        }
    }
}

impl<T: Copy> RuntimeValue<T> {
    /// Returns the copied static constant value, or `None` when dynamic.
    ///
    /// # Returns
    ///
    /// `Some(T)` for `RuntimeValue::Static`, `None` for `RuntimeValue::Dynamic`.
    ///
    /// # Usage
    ///
    /// Used on `Copy` SIR properties (`alignment_bits`, `byte_order`, `occurs_count`) where
    /// static constants bypass runtime expression dispatch entirely.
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
///
/// Uniquely identifies the semantic hook on an owning `NodeId` inside `CompiledExprEntry` and
/// determines both property-binding namespace lookup (`property_key_name`) and whether the
/// expression participates in unparse suspension analysis (`affects_unparse_suspension`).
///
/// # Normative References
///
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:assert`) and [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:discriminator`)
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (`dfdl:setVariable`, `dfdl:newVariableInstance`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`, `dfdl:outputValueCalc`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExprOrigin {
    /// `dfdl:outputValueCalc` on an element (unparse-only calculated value).
    ///
    /// Participates in unparse suspension analysis; omitted during parsing per DFDL §17.
    OutputValueCalc,
    /// `dfdl:inputValueCalc` on an element (parse-only calculated value).
    ///
    /// Excluded from unparse suspensions (`affects_unparse_suspension() == false`).
    InputValueCalc,
    /// `dfdl:length` expression (`lengthKind="explicit"`).
    ///
    /// Evaluated in `lengthUnits` (bits, bytes, or characters) during both parse and unparse.
    Length,
    /// `dfdl:occursCount` expression (`occursCountKind="expression"`).
    ///
    /// Supplies the exact occurrence count during parsing and validates/drives unparsing.
    OccursCount,
    /// `dfdl:setVariable` value expression at 0-based statement index `usize`.
    ///
    /// Evaluated during both parsing and unparsing; forward/OVC dependencies can suspend unparsing.
    SetVariable(usize),
    /// `dfdl:newVariableInstance` default value expression at 0-based statement index `usize`.
    ///
    /// Initializes a lexically scoped variable frame before term content is processed.
    NewVariableInstance(usize),
    /// `dfdl:assert` test expression at 0-based statement index `usize`.
    ///
    /// Parse-only point-of-uncertainty validation (`affects_unparse_suspension() == false`).
    Assert(usize),
    /// `dfdl:assert` failure message expression at 0-based statement index `usize`.
    ///
    /// Evaluated only when the corresponding `dfdl:assert` fails during parsing.
    AssertMessage(usize),
    /// `dfdl:discriminator` test expression on the owning term.
    ///
    /// Parse-only point-of-uncertainty commitment (`affects_unparse_suspension() == false`).
    Discriminator,
    /// `dfdl:discriminator` failure message expression on the owning term.
    ///
    /// Evaluated only when the discriminator evaluates to `false` during parsing.
    DiscriminatorMessage,
    /// `dfdl:choiceDispatchKey` expression on a `dfdl:choice` group.
    ///
    /// Parse-only O(1) branch selection key (`affects_unparse_suspension() == false`).
    ChoiceDispatchKey,
    /// Dynamic formatting/delimiting property identified by DFDL property name
    /// (e.g., `"encoding"`, `"byteOrder"`, `"initiator"`, `"terminator"`, `"separator"`).
    ///
    /// Also covers `nilValue`, `outputNewLine`, `binaryFloatRep`, `textStandard*`, `textBoolean*`,
    /// and `calendar*` properties.
    DynamicProperty(&'static str),
    /// Dynamic escape-scheme property (`"escapeCharacter"` or `"escapeEscapeCharacter"`).
    ///
    /// Applies during text scanning and unparse escaping per DFDL §7.4 and §13.2.1.
    EscapeScheme(&'static str),
}

impl ExprOrigin {
    /// Returns the DFDL [`PropertyKeyName`](crate::expr::PropertyKeyName) corresponding to this
    /// expression origin when it maps directly to a property binding.
    ///
    /// Used during lowering to look up the property binding's lexical `ns_env` and XML
    /// `source_line` stored on `CompiledTerm.properties`. Statement origins (`SetVariable`,
    /// `NewVariableInstance`, `Assert`, `AssertMessage`) return `None` because their bindings live
    /// on dedicated statement lists rather than the property-binding table.
    ///
    /// # Returns
    ///
    /// `Some(PropertyKeyName)` for property-backed origins, or `None` for statement origins.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (Property Scoping)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Property Expressions)
    #[inline]
    #[must_use]
    pub fn property_key_name(self) -> Option<crate::expr::PropertyKeyName> {
        use crate::expr::{PropertyKey, PropertyKeyName};
        match self {
            // Fast-path well-known enum variants avoid string parsing.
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
            // Annotation statements store line/namespace metadata outside PropertyStore bindings.
            Self::SetVariable(_)
            | Self::NewVariableInstance(_)
            | Self::Assert(_)
            | Self::AssertMessage(_) => None,
        }
    }

    /// Returns `true` when this expression executes or constrains unparsing and can therefore
    /// induce unparse suspensions (excludes parse-only `inputValueCalc`, asserts, discriminators,
    /// and `choiceDispatchKey`).
    ///
    /// # Returns
    ///
    /// `false` for parse-only / choice-branch-selection expressions; `true` for OVC, lengths,
    /// occurs counts, variable writes, formatting delimiters, and escape schemes.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing and Suspensions)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc` vs `outputValueCalc`)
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
///
/// Recognized by `lower_bound_expr_op` during Pass 3 so hot parse/unparse expressions can
/// execute without walking a heap-allocated `ExprAst` tree or resolving variable QNames.
///
/// # Fast-Path Constraints
///
/// - `LookAheadU64` enforces `bits <= 64` and `offset + bits <= 512` (in bits) to stay within
///   a bounded bit-buffer peek and single `u64` register.
/// - `SelfEqLiteral` handles both `. = literal` and `literal = .` in equality comparisons.
#[derive(Debug, Clone, PartialEq)]
pub enum BoundExprOp {
    /// Constant literal expression yielding a cloned `DfdlValue`.
    ///
    /// Eligible when the parsed AST is a bare `ExprAst::Literal` (e.g., `{ 4 }`, `{ 'UTF-8' }`).
    Literal(DfdlValue),
    /// Direct variable reference pre-resolved to an O(1) [`VarSlot`].
    ///
    /// Eligible when `ExprAst::Variable` resolves cleanly against `VariableMap` in `ns_env`.
    VarSlotLoad(VarSlot),
    /// Bounded constant-offset/width `dfdlx:lookAhead(offset, bits)` (optionally wrapped in `xs:string(...)`/`fn:string(...)`).
    ///
    /// Enables direct bit-window peeking in `ParserEngine` for `choiceDispatchKey` and assertions.
    /// Supports both unsigned 64-bit integer output (`cast_to_string == false`) and decimal string output.
    LookAheadU64 {
        /// Bit offset ahead of the current bitstream position (0-based, in bits).
        offset: usize,
        /// Bit width to read (`<= 64`, with `offset + bits <= 512` bits lookahead window).
        bits: usize,
        /// Whether the result is formatted to `xs:string` via `xs:string(...)` or `fn:string(...)`.
        cast_to_string: bool,
    },
    /// Equality comparison `. = literal` (or `literal = .`) on the current element value.
    ///
    /// Accelerates common `dfdl:assert` / `dfdl:discriminator` value-check predicates.
    /// Requires `path.is_self_only()` so no infoset traversal or path resolution occurs at runtime.
    SelfEqLiteral(DfdlValue),
}

/// One compiled expression entry recorded in the unified [`ExprId`] inventory.
///
/// Centralizes the expression's parsed AST, optional `BoundExprOp` fast path, static dependency
/// summary, lexical namespace override, and XML source line so engines and diagnostics share
/// one canonical record per expression occurrence.
///
/// # Invariants
///
/// - `id.0 as usize` equals the entry's position inside `SemanticSchema::expr_inventory`.
/// - `parsed == false` implies `ast.is_none()`, `bound_op.is_none()`, and conservative
///   `Requirement::Unknown` suspension propagation on `owner`.
/// - `source_line` uses 1-based XML line coordinates matching schema diagnostic reporting.
///
/// # Normative References
///
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Expression Syntax)
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledExprEntry {
    /// Unique identifier within `SemanticSchema::expr_inventory` (0-based index).
    pub id: ExprId,
    /// Schema term `NodeId` declaring this expression.
    pub owner: NodeId,
    /// Property or statement origin on `owner`.
    pub origin: ExprOrigin,
    /// Pre-parsed expression AST when available (`None` for literal-only or unparsed expressions).
    ///
    /// Literal-only `setVariable` values still receive an inventory entry (`parsed == true`)
    /// with `ast == None` so statement indices stay aligned.
    pub ast: Option<ExprAst>,
    /// Pre-bound fast-path opcode for zero-AST-walk evaluation when eligible.
    ///
    /// Populated by `lower_bound_expr_op` for literals, direct `$var` loads, bounded
    /// `dfdlx:lookAhead`, and `. = literal` comparisons.
    pub bound_op: Option<BoundExprOp>,
    /// Extracted static dependency and type summary (`ExprDependencies::default()` if unparsed).
    pub deps: ExprDependencies,
    /// `false` if the raw `{ ... }` expression failed to parse into an AST (degrades analyses to `Unknown`).
    pub parsed: bool,
    /// Optional lexical namespace override when the binding's scope differs from the owner term's
    /// `in_scope_namespaces` (e.g., an imported `dfdl:defineFormat` reference with prefix collisions).
    ///
    /// `None` indicates the runtime evaluator should use `owner`'s `in_scope_namespaces`.
    pub ns_env: Option<Vec<(String, String)>>,
    /// Optional 1-based XML source line where this expression property or statement was declared.
    ///
    /// Used in runtime diagnostics (`SDE` / `PE` / `UE`) when an expression fails evaluation.
    pub source_line: Option<u32>,
}

/// Aggregated dependency and type metadata extracted from one compiled expression AST.
///
/// Summarizes every statically resolved path reference, `$var` read, length/property function
/// usage, conservative uncertainty flags, and inferred result type for a single expression.
///
/// # Invariants
///
/// - `has_forward_ovc_dep` is set only for `PathDependencyKind::ValueRead` targeting a
///   downstream, enclosing, or unknown node whose subtree contains `dfdl:outputValueCalc`.
/// - `has_forward_length_dep` starts `false` during AST walking and is populated during Pass 4
///   `deps_suspension_requirement` once bit-offset sensitivity and target suspensions are known.
/// # Suspension Lattice Mapping
///
/// - `has_forward_ovc_dep` maps directly to `Requirement::Required`.
/// - `has_unknown_path_dep`, `has_unresolved_var_read`, `has_unparsed_subexpr`, and
///   `uses_dynamic_property_fn` map to `Requirement::Unknown`.
/// - Resolved `path_refs` and `var_reads` are evaluated iteratively in Pass 4 against current
///   target/writer suspension states and `bit_offset_reqs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExprDependencies {
    /// Statically resolved path references contained in the expression (including path predicates).
    ///
    /// Preserves traversal order; each entry carries candidate `NodeId`s and combined direction.
    pub path_refs: Vec<ResolvedPathRef>,
    /// Deduplicated pre-resolved variable slots read by `$var` references.
    ///
    /// Ordered by first appearance in the AST walk.
    pub var_reads: Vec<VarSlot>,
    /// `true` when the expression invokes `dfdl:contentLength` or `dfdl:valueLength`.
    ///
    /// Also triggers `unparsed_start_bits_req` to become `Requirement::Required` during Pass 3.
    pub uses_length_fn: bool,
    /// `true` when the expression invokes `dfdl:property(...)`, introducing dynamic property indirection.
    ///
    /// Forces `has_unknown_path_dep = true` and `unparsed_start_bits_req` >= `Unknown`.
    pub uses_dynamic_property_fn: bool,
    /// `true` when any nested sub-expression (such as a path predicate) failed to parse statically.
    ///
    /// Degrades `deps_suspension_requirement` to `Requirement::Unknown`.
    pub has_unparsed_subexpr: bool,
    /// `true` when any resolved path has direction `Forward`, `Enclosing`, or `Unknown`, or failed to resolve.
    ///
    /// Also set when `resolve_static_path` fails (`!ok`) because target order cannot be bounded.
    pub has_forward_path_dep: bool,
    /// `true` when a `ValueRead` targets a downstream/enclosing/unknown OVC-bearing node.
    ///
    /// Directly induces `Requirement::Required` for unparse suspension tracking.
    pub has_forward_ovc_dep: bool,
    /// `true` when a `ContentLength`/`ValueLength` targets a potentially offset-sensitive or
    /// downstream OVC node (populated during Pass 4 suspension evaluation).
    pub has_forward_length_dep: bool,
    /// `true` when any path could not be statically resolved, carried dynamic predicates, or invoked `dfdl:property`.
    ///
    /// Degrades suspension analysis to `Requirement::Unknown`.
    pub has_unknown_path_dep: bool,
    /// `true` when any `$var` reference (excluding built-in `$dfdl:*` format variables) could not be
    /// resolved against the schema `VariableMap`.
    ///
    /// Triggers `Requirement::Unknown` in `deps_suspension_requirement`.
    pub has_unresolved_var_read: bool,
    /// Statically inferred result type of the expression (`StaticExprType::Unknown` on failure or mixed branches).
    ///
    /// Derived by `infer_ast_static_type` after AST walking completes.
    pub static_type: StaticExprType,
}

impl Default for ExprDependencies {
    /// Creates an empty `ExprDependencies` record with all dependency flags cleared and
    /// `static_type` set conservatively to `StaticExprType::Unknown`.
    fn default() -> Self {
        Self {
            // Empty path-ref and variable-read collections.
            path_refs: Vec::new(),
            var_reads: Vec::new(),
            // Clear length, dynamic-property, and unparsed-subexpression markers.
            uses_length_fn: false,
            uses_dynamic_property_fn: false,
            has_unparsed_subexpr: false,
            // Clear directional and OVC/length/var hazard flags.
            has_forward_path_dep: false,
            has_forward_ovc_dep: false,
            has_forward_length_dep: false,
            has_unknown_path_dep: false,
            has_unresolved_var_read: false,
            // Unanalyzed expressions default conservatively to `StaticExprType::Unknown`.
            static_type: StaticExprType::Unknown,
        }
    }
}

/// Precomputed expression slots and dependency summaries for a single schema term.
///
/// Materializes O(1) `VarSlot` handles, O(1) `ExprId` handles for the hottest DFDL properties
/// and statements, multi-context ancestor stacks, and dependency summaries needed by
/// `ParserEngine`, `UnparserEngine`, and `dfdl-jit`.
///
/// # Invariants
///
/// - `set_var_slots`, `set_var_deps`, and `set_var_exprs` stay aligned with
///   `CompiledTerm.properties.set_variables_compiled`.
/// - `nvi_var_slots` and `nvi_exprs` stay aligned with
///   `CompiledTerm.properties.new_variable_instances_compiled`.
/// - `assert_exprs` aligns by statement index with `CompiledTerm.properties.asserts`.
/// - `expr_ids` contains every `ExprId` owned by this term, including dynamic properties and
///   escape-scheme properties that do not have dedicated O(1) fields.
///
/// # Hot-Path Lookup Order
///
/// Consumers query `direct_expr_id(origin)` first for O(1) slot access; when it returns `None`
/// (rare `DynamicProperty` names or `EscapeScheme` properties), they scan `expr_ids` against
/// `SemanticSchema::expr_inventory`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) / [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (Asserts and Discriminators)
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TermExprPlan {
    /// Pre-resolved [`VarSlot`] when `length_prop` is a direct `{$var}` expression.
    ///
    /// Enables O(1) explicit-length evaluation (`lengthKind="explicit"`) without traversing
    /// `length_expr` or allocating an expression evaluation frame.
    pub direct_length_var: Option<VarSlot>,
    /// Pre-resolved variable slots aligned 1:1 with `set_variables_compiled`.
    ///
    /// Entry `i` is `None` when the `i`-th `dfdl:setVariable` QName failed resolution in
    /// `VariableMap`; otherwise holds its direct `VarSlot`.
    pub set_var_slots: Vec<Option<VarSlot>>,
    /// Pre-resolved variable slots aligned 1:1 with `new_variable_instances_compiled`.
    ///
    /// Entry `i` is `None` when the `i`-th `dfdl:newVariableInstance` QName failed resolution.
    pub nvi_var_slots: Vec<Option<VarSlot>>,
    /// Dependency summary for `dfdl:outputValueCalc`, when present and compiled/parsed.
    ///
    /// Remains `None` if no OVC property is declared or if OVC failed to parse (in which case
    /// `SuspensionPlan` degrades conservatively to `Requirement::Unknown`).
    pub ovc_deps: Option<ExprDependencies>,
    /// Dependency summaries aligned with `set_variables_compiled` value expressions.
    ///
    /// Used in Pass 4 to determine whether any `dfdl:setVariable` on this term induces an
    /// unparse suspension via forward OVC, length, or variable-ordering dependencies.
    pub set_var_deps: Vec<ExprDependencies>,
    /// Deduplicated variable slots read by dynamic framing/representation/check properties.
    ///
    /// Covers both parse-only and unparse-affecting dynamic properties/statements so callers
    /// can prefetch or invalidate variable dependencies uniformly.
    pub dynamic_prop_var_reads: Vec<VarSlot>,
    /// `true` when any dynamic property/statement expression calls `contentLength`/`valueLength`.
    pub dynamic_prop_has_length_fn: bool,
    /// `true` when any dynamic property/statement expression has a potential forward or unknown dep.
    ///
    /// Computed solely over expressions where `ExprOrigin::affects_unparse_suspension()` is `true`.
    pub dynamic_prop_has_forward_dep: bool,
    /// `true` when this term is reachable through multiple distinct enclosing contexts
    /// (e.g. reused `xs:group` references) or exceeded `MAX_COMPILE_NODE_CONTEXTS`.
    ///
    /// Signals that a single parent-element stack cannot uniquely identify all occurrences.
    pub is_multi_context: bool,
    /// Primary enclosing element `NodeId` stack from schema root down to this term (empty if detached).
    ///
    /// Ordered outer-to-inner (`[root, ..., parent, self_if_elem]`) from the root-reachable DFS.
    pub primary_elem_context: Vec<NodeId>,
    /// All enclosing element `NodeId` context stacks reaching this term (capped by `MAX_COMPILE_NODE_CONTEXTS`).
    ///
    /// Each inner vector is ordered root-to-leaf and never contains non-element structural terms.
    pub elem_contexts: Vec<Vec<NodeId>>,
    /// `true` when static context enumeration hit `MAX_COMPILE_NODE_CONTEXTS` for this term or an ancestor.
    pub context_overflow: bool,
    /// Direct O(1) [`ExprId`] handle for `dfdl:inputValueCalc`.
    ///
    /// Mirrors the `ExprOrigin::InputValueCalc` entry in `expr_ids`.
    pub ivc_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for `dfdl:outputValueCalc`.
    ///
    /// Mirrors the `ExprOrigin::OutputValueCalc` entry in `expr_ids`.
    pub ovc_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for `dfdl:length`.
    ///
    /// Mirrors the `ExprOrigin::Length` entry in `expr_ids`.
    pub length_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for `dfdl:occursCount`.
    ///
    /// Mirrors the `ExprOrigin::OccursCount` entry in `expr_ids` (`occursCountKind="expression"`).
    pub occurs_count_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for `dfdl:choiceDispatchKey`.
    ///
    /// Mirrors the `ExprOrigin::ChoiceDispatchKey` entry in `expr_ids` (DFDL §15.1).
    pub choice_dispatch_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for `dfdl:discriminator`.
    ///
    /// Mirrors the `ExprOrigin::Discriminator` entry in `expr_ids` (DFDL §7.6).
    pub discriminator_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for `dfdl:discriminator/@message`.
    ///
    /// Mirrors the `ExprOrigin::DiscriminatorMessage` entry in `expr_ids`.
    pub discriminator_msg_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for dynamic `dfdl:initiator`.
    ///
    /// Populated when `initiator_prop` is a runtime expression rather than a constant delimiter list.
    pub initiator_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for dynamic `dfdl:terminator`.
    ///
    /// Populated when `terminator_prop` is a runtime expression rather than a constant delimiter list.
    pub terminator_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for dynamic `dfdl:separator`.
    ///
    /// Populated when `separator_prop` on a sequence is a runtime expression.
    pub separator_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for dynamic `dfdl:encoding`.
    ///
    /// Populated when `encoding_prop` is a runtime expression (`{ ... }`, DFDL §11.1).
    pub encoding_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for dynamic `dfdl:byteOrder`.
    ///
    /// Populated when `byte_order_prop` is a runtime expression (`{ ... }`, DFDL §12.1).
    pub byte_order_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handle for dynamic `dfdl:binaryFloatRep`.
    ///
    /// Populated when `binary_float_rep_prop()` is a runtime expression (`{ ... }`).
    pub binary_float_rep_expr: Option<ExprId>,
    /// Direct O(1) [`ExprId`] handles aligned with `asserts`: `(test_expr, message_expr)`.
    ///
    /// Indexed by 0-based `dfdl:assert` order on the term; missing test or message is `None` (DFDL §7.5).
    pub assert_exprs: Vec<(Option<ExprId>, Option<ExprId>)>,
    /// Direct O(1) [`ExprId`] handles aligned with `set_variables_compiled`.
    ///
    /// Indexed by 0-based `dfdl:setVariable` order on the term (DFDL §7.7.3).
    pub set_var_exprs: Vec<Option<ExprId>>,
    /// Direct O(1) [`ExprId`] handles aligned with `new_variable_instances_compiled`.
    ///
    /// Indexed by 0-based `dfdl:newVariableInstance` order on the term (DFDL §7.7.2).
    pub nvi_exprs: Vec<Option<ExprId>>,
    /// All [`ExprId`] entries owned by this schema term in the unified expression inventory.
    ///
    /// Preserves insertion order (OVC, `setVariable`, then `collect_term_dynamic_and_statement_exprs`).
    pub expr_ids: Vec<ExprId>,
}

impl TermExprPlan {
    /// Empty expression plan shared across terms declaring no expressions or enclosing contexts.
    ///
    /// Used as a zero-allocation fallback when looking up a detached or missing `NodeId` slot.
    pub const EMPTY: Self = Self {
        // No direct `$var` length shortcut or statement `VarSlot` handles.
        direct_length_var: None,
        set_var_slots: Vec::new(),
        nvi_var_slots: Vec::new(),
        // No precomputed OVC, `setVariable`, or dynamic property dependencies.
        ovc_deps: None,
        set_var_deps: Vec::new(),
        dynamic_prop_var_reads: Vec::new(),
        dynamic_prop_has_length_fn: false,
        dynamic_prop_has_forward_dep: false,
        // Single/empty context flags and empty ancestor stacks.
        is_multi_context: false,
        primary_elem_context: Vec::new(),
        elem_contexts: Vec::new(),
        context_overflow: false,
        // No O(1) `ExprId` handles for calculated, length, choice, check, or framing slots.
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
        // Empty statement handle tables and unified term expression list.
        assert_exprs: Vec::new(),
        set_var_exprs: Vec::new(),
        nvi_exprs: Vec::new(),
        expr_ids: Vec::new(),
    };

    /// Records `id` into the direct O(1) slot matching `origin`, when applicable.
    ///
    /// Indexed statement origins (`Assert`, `AssertMessage`, `SetVariable`,
    /// `NewVariableInstance`) grow their backing vectors on demand with `None` padding so sparse
    /// or out-of-order insertion remains safe. Non-hot `DynamicProperty` names and `EscapeScheme`
    /// origins remain accessible via `Self::expr_ids`.
    ///
    /// # Arguments
    ///
    /// - `origin`: Property or statement slot that produced `id`.
    /// - `id`: Unified `ExprId` index in `SemanticSchema::expr_inventory`.
    #[inline]
    pub(crate) fn record_direct_handle(&mut self, origin: ExprOrigin, id: ExprId) {
        match origin {
            // Calculated value expressions (`dfdl:inputValueCalc`, `dfdl:outputValueCalc`).
            ExprOrigin::InputValueCalc => self.ivc_expr = Some(id),
            ExprOrigin::OutputValueCalc => self.ovc_expr = Some(id),
            // Cardinality and explicit length properties.
            ExprOrigin::Length => self.length_expr = Some(id),
            ExprOrigin::OccursCount => self.occurs_count_expr = Some(id),
            // Choice dispatch and discriminator test/message expressions.
            ExprOrigin::ChoiceDispatchKey => self.choice_dispatch_expr = Some(id),
            ExprOrigin::Discriminator => self.discriminator_expr = Some(id),
            ExprOrigin::DiscriminatorMessage => self.discriminator_msg_expr = Some(id),
            // Hot delimiter and representation framing properties.
            ExprOrigin::DynamicProperty("initiator") => self.initiator_expr = Some(id),
            ExprOrigin::DynamicProperty("terminator") => self.terminator_expr = Some(id),
            ExprOrigin::DynamicProperty("separator") => self.separator_expr = Some(id),
            ExprOrigin::DynamicProperty("encoding") => self.encoding_expr = Some(id),
            ExprOrigin::DynamicProperty("byteOrder") => self.byte_order_expr = Some(id),
            ExprOrigin::DynamicProperty("binaryFloatRep") => self.binary_float_rep_expr = Some(id),
            ExprOrigin::Assert(idx) => {
                // Grow `(test_expr, message_expr)` pairs up to `idx + 1` before writing.
                if idx >= self.assert_exprs.len() {
                    self.assert_exprs.resize(idx.saturating_add(1), (None, None));
                }
                // Bind the test expression into tuple element `.0`.
                if let Some(slot) = self.assert_exprs.get_mut(idx) {
                    slot.0 = Some(id);
                }
            }
            ExprOrigin::AssertMessage(idx) => {
                // Grow `(test_expr, message_expr)` pairs up to `idx + 1` so message may precede test.
                if idx >= self.assert_exprs.len() {
                    self.assert_exprs.resize(idx.saturating_add(1), (None, None));
                }
                // Bind the failure message expression into tuple element `.1`.
                if let Some(slot) = self.assert_exprs.get_mut(idx) {
                    slot.1 = Some(id);
                }
            }
            ExprOrigin::SetVariable(idx) => {
                // Ensure `set_var_exprs` stays indexed 1:1 with `set_variables_compiled`.
                if idx >= self.set_var_exprs.len() {
                    self.set_var_exprs.resize(idx.saturating_add(1), None);
                }
                // Store the `ExprId` at statement slot `idx`.
                if let Some(slot) = self.set_var_exprs.get_mut(idx) {
                    *slot = Some(id);
                }
            }
            ExprOrigin::NewVariableInstance(idx) => {
                // Ensure `nvi_exprs` stays indexed 1:1 with `new_variable_instances_compiled`.
                if idx >= self.nvi_exprs.len() {
                    self.nvi_exprs.resize(idx.saturating_add(1), None);
                }
                // Store the default-value `ExprId` at statement slot `idx`.
                if let Some(slot) = self.nvi_exprs.get_mut(idx) {
                    *slot = Some(id);
                }
            }
            // Remaining dynamic properties and escape schemes are queried through `expr_ids`.
            ExprOrigin::DynamicProperty(_) | ExprOrigin::EscapeScheme(_) => {}
        }
    }

    /// Returns `Some(id_opt)` for origins backed by direct O(1) handles, or `None` when
    /// `origin` requires scanning [`Self::expr_ids`].
    ///
    /// # Arguments
    ///
    /// - `origin`: Property or statement slot to look up on this term plan.
    ///
    /// # Returns
    ///
    /// - `Some(Some(ExprId))` when a direct handle slot exists and is populated.
    /// - `Some(None)` when `origin` has a direct handle slot on `TermExprPlan` that is unset.
    /// - `None` when `origin` is a non-indexed dynamic property or escape-scheme property,
    ///   signaling callers to scan `Self::expr_ids`.
    #[inline]
    #[must_use]
    pub fn direct_expr_id(&self, origin: ExprOrigin) -> Option<Option<ExprId>> {
        match origin {
            // Calculated value properties.
            ExprOrigin::InputValueCalc => Some(self.ivc_expr),
            ExprOrigin::OutputValueCalc => Some(self.ovc_expr),
            // Explicit length and occurrence count properties.
            ExprOrigin::Length => Some(self.length_expr),
            ExprOrigin::OccursCount => Some(self.occurs_count_expr),
            // Choice dispatch and discriminator expressions.
            ExprOrigin::ChoiceDispatchKey => Some(self.choice_dispatch_expr),
            ExprOrigin::Discriminator => Some(self.discriminator_expr),
            ExprOrigin::DiscriminatorMessage => Some(self.discriminator_msg_expr),
            // Hot delimiter and representation framing properties.
            ExprOrigin::DynamicProperty("initiator") => Some(self.initiator_expr),
            ExprOrigin::DynamicProperty("terminator") => Some(self.terminator_expr),
            ExprOrigin::DynamicProperty("separator") => Some(self.separator_expr),
            ExprOrigin::DynamicProperty("encoding") => Some(self.encoding_expr),
            ExprOrigin::DynamicProperty("byteOrder") => Some(self.byte_order_expr),
            ExprOrigin::DynamicProperty("binaryFloatRep") => Some(self.binary_float_rep_expr),
            // Indexed statement arrays: out-of-bounds index yields `Some(None)` cleanly.
            ExprOrigin::Assert(idx) => Some(self.assert_exprs.get(idx).and_then(|p| p.0)),
            ExprOrigin::AssertMessage(idx) => Some(self.assert_exprs.get(idx).and_then(|p| p.1)),
            ExprOrigin::SetVariable(idx) => Some(self.set_var_exprs.get(idx).copied().flatten()),
            ExprOrigin::NewVariableInstance(idx) => {
                Some(self.nvi_exprs.get(idx).copied().flatten())
            }
            // Signal caller to fall back to scanning `self.expr_ids` for rare/escape properties.
            ExprOrigin::DynamicProperty(_) | ExprOrigin::EscapeScheme(_) => None,
        }
    }
}

/// Precomputed suspension readiness, variable dataflow, and bit-offset metadata for a schema term.
///
/// Consumed by `UnparserEngine` to avoid creating unparse suspensions for proven-backward or
/// constant expressions (`can_suspend_refined == false`) and to determine whether a term's
/// serialized length depends on its start bit offset (`content_depends_on_bit_offset`).
///
/// # Invariants
///
/// - `content_depends_on_bit_offset == bit_offset_req.is_needed()`.
/// - `can_suspend_refined == suspension_req.is_needed()`.
/// - `Default::default()` and `Self::DEFAULT_CONST` default to `Requirement::Unknown` / `true`
///   so unanalyzed or detached terms behave conservatively.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing and Suspensions)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment Sensitivity)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Forward References)
///
/// # Readiness & Bit-Offset Semantics
///
/// - `forward_target_nodes` collects candidate downstream/enclosing/unknown target `NodeId`s
///   from unparse-affecting expressions and propagates upward to enclosing ancestors.
/// - `subtree_ovc_nodes` precomputes every descendant `NodeId` with `dfdl:outputValueCalc` so
///   `ValueRead` path references detect forward OVC dependencies in O(1).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SuspensionPlan {
    /// Conservative 3-state requirement for content bit-offset tracking on this term/subtree.
    ///
    /// Populated from `compute_bit_offset_sensitivity`; `Required` when a strict descendant
    /// has automatic alignment > 1 bit or text encoding width >= 8 bits.
    pub bit_offset_req: Requirement,
    /// `true` when `bit_offset_req.is_needed()` (automatic alignment > 1 bit, byte-aligned text,
    /// or analysis uncertainty).
    pub content_depends_on_bit_offset: bool,
    /// Conservative 3-state suspension requirement for this term/subtree.
    ///
    /// Computed via Pass 4 fixed-point propagation across OVC, `setVariable`, dynamic unparse
    /// properties, variable-write ordering, and child subtrees.
    pub suspension_req: Requirement,
    /// `true` when `suspension_req.is_needed()` (`Required` or `Unknown`); `false` only when
    /// statically proven `Requirement::NotRequired`.
    pub can_suspend_refined: bool,
    /// Variable slots read by any local expression on this term or nested descendants.
    ///
    /// Includes only expressions with `affects_unparse_suspension() == true` (excludes parse-only
    /// asserts/discriminators/IVC/choiceDispatchKey).
    pub reads_vars: Vec<VarSlot>,
    /// Variable slots written (`setVariable` / `newVariableInstance`) by this term or descendants.
    pub writes_vars: Vec<VarSlot>,
    /// Resolved downstream/enclosing candidate target node IDs referenced by this term or subtree.
    ///
    /// Used by `UnparserEngine` to determine suspension readiness once target elements settle.
    pub forward_target_nodes: Vec<NodeId>,
    /// Descendant node IDs (including self) that declare `dfdl:outputValueCalc`.
    pub subtree_ovc_nodes: Vec<NodeId>,
    /// `true` when this term or subtree invokes `dfdl:contentLength` or `dfdl:valueLength`.
    pub uses_length_fn: bool,
    /// `true` when this term or subtree contains unresolved dynamic paths, predicates,
    /// multi-context ambiguity, or unresolved variable reads.
    ///
    /// Also forced `true` on all terms if Pass 4 hits `MAX_COMPILE_FIXED_POINT_ITERS`.
    pub has_unknown_dep: bool,
}

impl Default for SuspensionPlan {
    /// Returns the conservative default suspension plan (`Requirement::Unknown` and `true` flags)
    /// so unlowered or missing plans never suppress runtime tracking.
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
    ///
    /// Returned by `SemanticSchema::suspension_plan` when a `NodeId` slot is out of bounds
    /// or was omitted from a minimal test schema, ensuring safe runtime behavior.
    pub const DEFAULT_CONST: Self = Self {
        // Conservatively assume content depends on bit offset when no term plan is recorded.
        bit_offset_req: Requirement::Unknown,
        content_depends_on_bit_offset: true,
        // Conservatively allow unparse suspensions when static proof is unavailable.
        suspension_req: Requirement::Unknown,
        can_suspend_refined: true,
        // Empty static dependency lists; runtime relies on `can_suspend_refined == true`.
        reads_vars: Vec::new(),
        writes_vars: Vec::new(),
        forward_target_nodes: Vec::new(),
        subtree_ovc_nodes: Vec::new(),
        // No statically known length functions or explicit unknown-dep markers on sentinel.
        uses_length_fn: false,
        has_unknown_dep: false,
    };

    /// Initializes an empty `NotRequired` accumulator slot used at the start of lowering before
    /// Pass 3/4 populate dependencies and unknown markers.
    ///
    /// Unlike `Default::default()`, lowering starts from the lattice bottom `NotRequired` and
    /// joins requirements monotonically upward as expressions, child subtrees, and hazards are discovered.
    fn empty_for_lowering() -> Self {
        Self {
            // Start at lattice bottom `NotRequired` so Pass 3/4 join only observed requirements.
            bit_offset_req: Requirement::NotRequired,
            content_depends_on_bit_offset: false,
            suspension_req: Requirement::NotRequired,
            can_suspend_refined: false,
            // Initialize empty subtree dependency and variable sets prior to bottom-up closure.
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
///
/// Indexes every `NodeId` slot (`0..slot_len`) with all distinct enclosing element/term stacks
/// observed during DFS, pre/post-order visit ticks (`0`-based), unordered sequence flags,
/// and repeating-scope flags.
///
/// # Invariants
///
/// - Every visited `slot` satisfies `min_enter_order[slot] <= max_enter_order[slot] < max_exit_order[slot]`.
/// - Unvisited `slot`s retain `min_enter_order[slot] == usize::MAX` and `max_exit_order[slot] == 0`.
/// - `context_overflow` is downward-closed across all child edges (`Element`, `Sequence`, `Choice`, `GroupRef`).
struct StaticDfsInfo {
    /// Distinct enclosing element `NodeId` stacks reaching each term (each capped at `MAX_COMPILE_NODE_CONTEXTS`).
    ///
    /// Every stack is ordered root-to-leaf and includes the term itself when it is an element.
    elem_contexts: Vec<Vec<Vec<NodeId>>>,
    /// First root-reachable enclosing element `NodeId` stack per term (empty if detached from root).
    ///
    /// Captured immediately after Pass A (`root_element_id`) before any detached-term fallback runs.
    primary_elem_contexts: Vec<Vec<NodeId>>,
    /// Distinct enclosing term `NodeId` stacks (including sequences, choices, and group refs) per term.
    ///
    /// Used in `classify_direction` to compute the lowest common ancestor (LCA) term between nodes.
    term_contexts: Vec<Vec<Vec<NodeId>>>,
    /// `true` when context enumeration hit `MAX_COMPILE_NODE_CONTEXTS` on this node or an ancestor.
    ///
    /// Closed downward by `propagate_context_overflow`.
    context_overflow: Vec<bool>,
    /// Minimum DFS pre-order enter tick across all visits (`usize::MAX` if never visited).
    ///
    /// Represents the earliest document-order entry point of the term across all reuse contexts.
    min_enter_order: Vec<usize>,
    /// Maximum DFS pre-order enter tick across all visits (`0` if never visited).
    ///
    /// Represents the latest document-order entry point of the term across all reuse contexts.
    max_enter_order: Vec<usize>,
    /// Maximum DFS post-order exit tick across all visits (`0` if never visited).
    ///
    /// Used in `var_read_suspension_req` to verify whether a variable writer exits strictly before a reader.
    max_exit_order: Vec<usize>,
    /// `true` when the node is a `Sequence` with `SequenceKind::Unordered`.
    ///
    /// Checked at the LCA term in `classify_direction` to mark unordered siblings as `Unknown`.
    is_unordered: Vec<bool>,
    /// `true` when any enclosing ancestor element has `max_occurs > 1` or `unbounded`.
    ///
    /// Indicates that a variable write inside this term can execute multiple times across array iterations.
    is_repeating: Vec<bool>,
}

/// Pushes `item` into `vec` only if not already present (preserving deterministic insertion order).
///
/// # Arguments
///
/// - `vec`: Destination deduplicated vector.
/// - `item`: Candidate element to append if absent.
///
/// # Complexity
///
/// Linear `O(n)` scan per insertion; suitable for small bounded sets (`<= MAX_COMPILE_NODE_CONTEXTS`
/// or per-term variable/target lists) without hash-table allocation overhead in `#![no_std]`.
#[inline]
fn push_unique<T: PartialEq>(vec: &mut Vec<T>, item: T) {
    if !vec.contains(&item) {
        vec.push(item);
    }
}

/// Merges unique elements from `src` into `dst` while preserving first-seen order.
///
/// # Arguments
///
/// - `dst`: Destination deduplicated vector.
/// - `src`: Source slice of `Copy + PartialEq` items to merge.
///
/// # Complexity
///
/// `O(|dst| * |src|)` preserving deterministic insertion order across repeated Pass-4 joins.
fn extend_unique<T: Copy + PartialEq>(dst: &mut Vec<T>, src: &[T]) {
    for &item in src {
        push_unique(dst, item);
    }
}

/// Unwraps transparent `dfdlx:trace(expr, ...)` wrappers around an expression AST.
///
/// Daffodil's `dfdlx:trace(value, label)` evaluates and returns its first argument unchanged,
/// so static type inference and fast-path lowering strip any outer `trace` calls while leaving
/// standard `fn:trace` calls intact.
///
/// # Arguments
///
/// - `ast`: Expression AST node to inspect.
///
/// # Returns
///
/// Reference to the innermost non-`dfdlx:trace` AST node.
///
/// # Edge Cases
///
/// A malformed 0-argument `dfdlx:trace()` terminates unwrapping and returns the `FnCall` node itself.
#[must_use]
pub(crate) fn unwrap_trace_ast(mut ast: &ExprAst) -> &ExprAst {
    while let ExprAst::FnCall { name, args } = ast {
        // Unwrap `dfdlx:trace` (or unqualified `trace`), but preserve XPath `fn:trace`.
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
///
/// Runs a primary DFS from `root_element_id` first, records `primary_elem_contexts` from that
/// root-reachable pass, then performs a fallback pass over any detached terms (such as standalone
/// unit-test fixtures) while shielding root-reachable nodes from detached context pollution, and
/// finally propagates `context_overflow` flags downward.
///
/// # Arguments
///
/// - `root_element_id`: Schema root element `NodeId`.
/// - `terms`: Compiled HIR term arena slice indexed by `NodeId.0`.
/// - `slot_len`: Number of `NodeId` slots (`max_id + 1`).
///
/// # Returns
///
/// Populated `StaticDfsInfo` across all `slot_len` slots.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if recursion depth exceeds
/// `MAX_COMPILE_GRAPH_DEPTH`.
fn build_static_dfs_info(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    slot_len: usize,
) -> DFDLResult<StaticDfsInfo> {
    // Initialize `min_enter_order` with `usize::MAX` as the unvisited sentinel.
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
    // Scratch cycle-guard bitset and ancestor stacks shared across both DFS passes.
    let mut visiting = vec![false; slot_len];
    let mut elem_stack = Vec::new();
    let mut term_stack = Vec::new();
    // Monotonic pre/post-order tick counter starting at 0.
    let mut clock = 0usize;

    // Pass A: walk the live schema graph starting at `root_element_id`.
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
            // Pick the first root-reachable context stack as the canonical primary element context.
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
            // Pass `Some(&root_reachable)` so detached roots stop before re-entering live subtrees.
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

    // Propagate overflow markers downward so truncated descendants conservatively report `Unknown`.
    propagate_context_overflow(terms, &mut info);
    Ok(info)
}

/// Propagates `context_overflow` from any overflowed ancestor term down to all reachable
/// descendants whose 17th+ parent context was truncated prior to recursion.
///
/// When `collect_dfs_recursive` encounters a `(MAX_COMPILE_NODE_CONTEXTS + 1)`-th distinct
/// stack on a reused group or element, it marks `context_overflow[slot] = true` and stops
/// recursing along that path. Propagating the flag downward ensures every descendant whose
/// relative ordering could depend on that truncated context also classifies conservatively as
/// `DependencyDirection::Unknown`.
///
/// # Arguments
///
/// - `terms`: Compiled HIR term arena.
/// - `info`: Mutable `StaticDfsInfo` whose `context_overflow` bitset is closed under child edges.
fn propagate_context_overflow(terms: &[CompiledTerm], info: &mut StaticDfsInfo) {
    // Seed worklist with all nodes directly marked overflowed during DFS.
    let mut worklist = Vec::new();
    for term in terms {
        if info.context_overflow.get(term.id.0 as usize).copied().unwrap_or(false) {
            worklist.push(term.id);
        }
    }
    // Pop elements up the overflow worklist until all reachable descendants are marked.
    while let Some(nid) = worklist.pop() {
        // Missing nodes in fragmented arenas are skipped cleanly.
        let Some(term) = find_term(terms, nid) else {
            continue;
        };
        // Enqueue each child only once upon transitioning from `false` to `true`.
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
            // Complex elements propagate overflow to their underlying complex-type group/sequence.
            TermKind::Element(el) => {
                if let CompiledType::Complex(cid) = el.type_ir {
                    enqueue_child(cid);
                }
            }
            // Sequences propagate overflow to every member term in order.
            TermKind::Sequence(seq) => {
                for &mid in &seq.members {
                    enqueue_child(mid);
                }
            }
            // Choices propagate overflow to every alternative branch.
            TermKind::Choice(ch) => {
                for &bid in &ch.branches {
                    enqueue_child(bid);
                }
            }
            // Group references forward overflow directly to the referenced group definition.
            TermKind::GroupRef(tid) => enqueue_child(*tid),
        }
    }
}

/// Recursively traverses `term_id` in document order to record ancestor stacks, DFS enter/exit
/// ticks, repeating-scope membership, and `sequenceKind="unordered"` markers.
///
/// Unlike a single-visit DFS, this traversal revisits shared nodes (`xs:group` or global types)
/// once per distinct `(elem_stack, term_stack)` context up to `MAX_COMPILE_NODE_CONTEXTS`,
/// widening `min_enter_order`, `max_enter_order`, and `max_exit_order` across all call sites.
///
/// # Arguments
///
/// - `terms`: Compiled HIR term arena.
/// - `term_id`: Current schema term `NodeId` being entered.
/// - `in_repeating_scope`: `true` if any strict ancestor element has `maxOccurs > 1` or `unbounded`.
/// - `depth`: Current recursion depth (`0`-based), checked against `MAX_COMPILE_GRAPH_DEPTH`.
/// - `elem_stack`: Active stack of enclosing `TermKind::Element` `NodeId`s (including `term_id` if element).
/// - `term_stack`: Active stack of all enclosing `NodeId`s (elements, sequences, choices, group refs).
/// - `visiting`: Active-recursion cycle guard indexed by `NodeId.0`.
/// - `skip_root_reachable`: Optional mask used in detached-fragment fallback to skip live nodes.
/// - `clock`: Monotonic DFS pre/post-order tick counter.
/// - `info`: Output `StaticDfsInfo` accumulator.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` when `depth > MAX_COMPILE_GRAPH_DEPTH`.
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
    // Guard against cyclic or pathologically deep schema graphs exceeding `MAX_COMPILE_GRAPH_DEPTH`.
    if depth > MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH during expression DFS",
        ));
    }
    let slot = term_id.0 as usize;
    // During detached-fragment traversal, do not re-enter nodes already visited from root.
    if skip_root_reachable
        .and_then(|rr| rr.get(slot).copied())
        .unwrap_or(false)
    {
        return Ok(());
    }
    // Break active cycles cleanly without infinite recursion.
    if visiting.get(slot).copied().unwrap_or(true) {
        return Ok(());
    }
    // Missing `NodeId` (detached or pruned term) is ignored cleanly.
    let Some(term) = find_term(terms, term_id) else {
        return Ok(());
    };

    // Record the term on `term_stack` unconditionally and on `elem_stack` only when it is an element,
    // because XPath `..` / `.` steps navigate across element ancestors rather than anonymous groups.
    term_stack.push(term_id);
    let is_elem = matches!(term.kind, TermKind::Element(_));
    if is_elem {
        elem_stack.push(term_id);
    }

    // `min_enter_order != usize::MAX` indicates the node has been entered at least once before.
    let already_visited = info
        .min_enter_order
        .get(slot)
        .copied()
        .unwrap_or(usize::MAX)
        != usize::MAX;
    // Check if the exact `(term_stack, elem_stack)` pair was already recorded at this term.
    let term_ctx_known = info
        .term_contexts
        .get(slot)
        .is_some_and(|ctxs| ctxs.contains(term_stack));
    let elem_ctx_known = info
        .elem_contexts
        .get(slot)
        .is_some_and(|ctxs| ctxs.contains(elem_stack));

    // Skip redundant traversal if this exact context path was already explored.
    if already_visited && term_ctx_known && elem_ctx_known {
        // Pop stacks in reverse push order before returning early.
        if is_elem {
            let _ = elem_stack.pop();
        }
        let _ = term_stack.pop();
        return Ok(());
    }

    // Record both stacks up to `MAX_COMPILE_NODE_CONTEXTS`; overflow stops recursion at this node.
    let mut overflowed = false;
    if let Some(t_ctxs) = info.term_contexts.get_mut(slot) {
        // Append unseen term ancestor stack while capacity remains under `MAX_COMPILE_NODE_CONTEXTS`.
        if !t_ctxs.contains(term_stack) {
            if t_ctxs.len() < MAX_COMPILE_NODE_CONTEXTS {
                t_ctxs.push(term_stack.clone());
            } else {
                // Exceeded max distinct term stacks; trigger conservative degradation below.
                overflowed = true;
            }
        }
    }
    if let Some(e_ctxs) = info.elem_contexts.get_mut(slot) {
        // Append unseen element ancestor stack while capacity remains under `MAX_COMPILE_NODE_CONTEXTS`.
        if !e_ctxs.contains(elem_stack) {
            if e_ctxs.len() < MAX_COMPILE_NODE_CONTEXTS {
                e_ctxs.push(elem_stack.clone());
            } else {
                // Exceeded max distinct enclosing element stacks; mark overflow.
                overflowed = true;
            }
        }
    }
    if overflowed {
        // Flag overflow on this node; `propagate_context_overflow` later closes it over descendants.
        if let Some(ov) = info.context_overflow.get_mut(slot) {
            *ov = true;
        }
        // Unwind stacks pushed on entry before aborting this branch.
        if is_elem {
            let _ = elem_stack.pop();
        }
        let _ = term_stack.pop();
        return Ok(());
    }

    // Mark active on the current DFS path so cyclic schema references terminate cleanly.
    if let Some(v) = visiting.get_mut(slot) {
        *v = true;
    }

    // Determine whether this element itself repeats (`maxOccurs > 1` or `unbounded`) so its
    // descendants are marked `in_repeating_scope`.
    let this_repeating = match &term.kind {
        // `max_occurs == None` denotes XSD `maxOccurs="unbounded"`.
        TermKind::Element(el) => el.max_occurs.is_none() || el.max_occurs.is_some_and(|m| m > 1),
        _ => false,
    };
    let next_repeating = in_repeating_scope || this_repeating;

    // Assign pre-order enter tick and update interval bounds, repeating, and unordered flags.
    let enter_tick = *clock;
    // Saturating increment prevents wraparound on pathological multi-context reuse graphs.
    *clock = clock.saturating_add(1);
    if let Some(e) = info.min_enter_order.get_mut(slot) {
        // Take minimum across all contexts so `tgt_max < src_min` checks the earliest source site.
        *e = (*e).min(enter_tick);
    }
    if let Some(e) = info.max_enter_order.get_mut(slot) {
        // Take maximum across all contexts so `tgt_min > src_max` checks the latest source site.
        *e = (*e).max(enter_tick);
    }
    if let Some(r) = info.is_repeating.get_mut(slot) {
        // Track whether a strict ancestor repeats (used to detect variable overwrite hazards).
        *r = *r || in_repeating_scope;
    }
    if let Some(u) = info.is_unordered.get_mut(slot) {
        // Record `sequenceKind="unordered"` so LCA checks degrade relative sibling order to `Unknown`.
        if matches!(term.kind, TermKind::Sequence(_))
            && term.properties.sequence_kind == SequenceKind::Unordered
        {
            *u = true;
        }
    }

    // Recurse into child terms in document order.
    // Increment depth using saturating arithmetic before descending into child terms.
    let next_depth = depth.saturating_add(1);
    match &term.kind {
        // Recurse into complex element body; simple elements are leaves in the term graph.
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
        // Visit sequence members left-to-right to preserve document evaluation order ticks.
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
        // Visit all choice branches; overlapping/non-disjoint ticks are resolved via interval bounds.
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
        // Follow group reference target in the caller's repeating/element scope.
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

    // Assign post-order exit tick and unwind active stacks/visiting state.
    let exit_tick = *clock;
    *clock = clock.saturating_add(1);
    if let Some(x) = info.max_exit_order.get_mut(slot) {
        // Track the latest exit tick across contexts to check whether a variable writer precedes a reader.
        *x = (*x).max(exit_tick);
    }
    // Pop element stack first (mirroring push order), then term stack, then clear active cycle guard.
    if is_elem {
        let _ = elem_stack.pop();
    }
    let _ = term_stack.pop();
    if let Some(v) = visiting.get_mut(slot) {
        *v = false;
    }
    Ok(())
}

/// Statically resolves `path` starting from all recorded enclosing element stacks of `source_term`,
/// applying namespace and `unqualified_path_step_policy` rules.
///
/// Walks each step of `path` across active element-context stacks: relative paths seed from
/// every `dfs.elem_contexts[source_term.id]`, whereas absolute paths seed from `[root_element_id]`
/// and verify the leading root element name step. Multi-branch choices or reused groups can fan
/// out into multiple candidate stacks, bounded by `MAX_COMPILE_NODE_CONTEXTS`.
///
/// # Arguments
///
/// - `terms`: Compiled HIR term arena.
/// - `root_element_id`: Schema root element `NodeId`.
/// - `dfs`: Precomputed multi-context DFS info.
/// - `source_term`: Schema term owning the expression containing `path`.
/// - `ns_env`: Active lexical `(prefix, uri)` namespace bindings for step QName matching.
/// - `policy`: Schema `dfdl:unqualifiedPathStepPolicy` setting.
/// - `path`: Parsed `InfosetPath` to resolve.
///
/// # Returns
///
/// A tuple `(targets, has_predicate, ok)` where:
/// - `targets`: Deduplicated matching element `NodeId`s (empty on failure).
/// - `has_predicate`: `true` if any step has an index or expression predicate.
/// - `ok`: `true` iff at least one target resolved without hitting `context_overflow` or stack cap.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions and Unqualified Path Step Policy)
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
    // Any index (`[1]`) or filter predicate (`[x = 1]`) introduces dynamic selection.
    let has_predicate = steps
        .iter()
        .any(|s| s.index_predicate.is_some() || s.predicate_expr.is_some());
    // Empty path has no target nodes and cannot be statically resolved.
    if steps.is_empty() {
        return (Vec::new(), has_predicate, false);
    }
    // Missing root element prevents absolute or fallback path navigation.
    let Some(root) = find_term(terms, root_element_id) else {
        return (Vec::new(), has_predicate, false);
    };

    // Carry forward any context overflow already recorded on the referencing term.
    let mut source_overflow = dfs
        .context_overflow
        .get(source_term.id.0 as usize)
        .copied()
        .unwrap_or(false);
    let mut active_stacks: Vec<Vec<NodeId>> = Vec::new();
    let mut idx = 0usize;

    // Seed relative paths with every non-empty enclosing element context reaching `source_term`.
    if !path.is_absolute() {
        if let Some(ctxs) = dfs.elem_contexts.get(source_term.id.0 as usize) {
            // Deduplicate identical ancestor stacks across multiple term-level visits.
            for ctx in ctxs {
                if !ctx.is_empty() && !active_stacks.contains(ctx) {
                    active_stacks.push(ctx.clone());
                }
            }
        }
    }
    // Absolute paths (or detached relative paths without enclosing element contexts) start at root.
    if active_stacks.is_empty() {
        // Initialize stack with `[root.id]` representing the document root element.
        active_stacks.push(vec![root.id]);
        if path.is_absolute() {
            if let Some(first) = steps.first() {
                // Strip any lexical prefix stored on `root.name.local_name` before matching.
                let clean_root = root
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&root.name.local_name);
                // Verify both local name and namespace/policy match the document root element.
                if first.local_name() == clean_root
                    && crate::schema::ir::path_match::step_matches_element_term(
                        first,
                        root,
                        ns_env,
                        policy,
                    )
                {
                    // Leading `/root` step matched; advance to step index 1.
                    idx = 1;
                } else if !first.is_self() && !first.is_parent() {
                    // Absolute path's leading step does not match the root element.
                    return (Vec::new(), has_predicate, false);
                }
            }
        }
    }

    // Fast exit when `/root` alone exhausted all steps.
    if idx == steps.len() {
        let mut targets = Vec::new();
        // Extract the final element `NodeId` from each surviving stack.
        for s in &active_stacks {
            if let Some(&top) = s.last() {
                push_unique(&mut targets, top);
            }
        }
        let is_empty = targets.is_empty();
        return (targets, has_predicate, !is_empty && !source_overflow);
    }

    // Advance step-by-step across all active element ancestor stacks.
    // Reused scratch buffer guarding against cyclic group-ref penetration in child lookup.
    let mut visited = Vec::new();
    while idx < steps.len() {
        let Some(step) = steps.get(idx) else {
            break;
        };
        // `.` keeps the current element stack unchanged.
        if step.is_self() {
            // Advance past `.` without modifying `active_stacks`.
            idx = idx.saturating_add(1);
            continue;
        }
        // `..` pops one element from each stack while clamping at the root element (`len == 1`).
        if step.is_parent() {
            let mut next_stacks: Vec<Vec<NodeId>> = Vec::new();
            for s in active_stacks {
                let mut popped = s;
                // Keep `[root_id]` intact if `..` is evaluated at or above the document root.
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
        // Named child step: expand direct child elements (penetrating sequences, choices, and group refs).
        let mut next_stacks: Vec<Vec<NodeId>> = Vec::new();
        let mut child_ids = Vec::new();
        for stack in &active_stacks {
            let Some(&cur_id) = stack.last() else {
                continue;
            };
            // Reuse scratch buffers per parent element when searching direct element children.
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
            // Extend every matching child onto its parent stack, preserving multi-branch ambiguity.
            for &cid in &child_ids {
                let mut next = stack.clone();
                next.push(cid);
                if !next_stacks.contains(&next) {
                    // Cap expanded stacks to prevent combinatorial explosion across choices.
                    if next_stacks.len() < MAX_COMPILE_NODE_CONTEXTS {
                        next_stacks.push(next);
                    } else {
                        source_overflow = true;
                    }
                }
            }
        }
        // Dead path step: no active context matched any child element.
        if next_stacks.is_empty() {
            return (Vec::new(), has_predicate, false);
        }
        active_stacks = next_stacks;
        idx = idx.saturating_add(1);
    }

    // Collect deduplicated leaf element NodeIds from all surviving stacks.
    let mut targets = Vec::new();
    for s in &active_stacks {
        if let Some(&top) = s.last() {
            push_unique(&mut targets, top);
        }
    }
    // Resolution succeeds only if at least one target matched without context truncation.
    if targets.is_empty() {
        (Vec::new(), has_predicate, false)
    } else {
        (targets, has_predicate, !source_overflow)
    }
}

/// Classifies relative evaluation direction from `source_id` to `target_id` across all recorded contexts.
///
/// Enforces sound multi-context ordering:
/// 1. Same `NodeId` returns `DependencyDirection::SelfRef`.
/// 2. Context overflow on either endpoint degrades to `Unknown`.
/// 3. Any pair of `(source_ctx, target_ctx)` whose lowest common ancestor (LCA) is an unordered
///    sequence (`sequenceKind="unordered"`) degrades to `Unknown`.
/// 4. Ancestor element containment across all source contexts returns `Enclosing` (partial
///    containment returns `Unknown`).
/// 5. Disjoint DFS enter-order intervals classify `Backward` (`tgt_max < src_min`) or
///    `Forward` (`tgt_min > src_max`); overlapping intervals return `Unknown`.
///
/// # Arguments
///
/// - `dfs`: Precomputed multi-context DFS info.
/// - `source_id`: Term owning the referencing expression.
/// - `target_id`: Resolved target element `NodeId`.
///
/// # Returns
///
/// Conservative `DependencyDirection` valid across every static schema context.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing and Suspensions)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Forward References)
fn classify_direction(dfs: &StaticDfsInfo, source_id: NodeId, target_id: NodeId) -> DependencyDirection {
    // Referencing the term itself (`.` / self step).
    if source_id == target_id {
        return DependencyDirection::SelfRef;
    }
    let src_slot = source_id.0 as usize;
    let tgt_slot = target_id.0 as usize;
    // Context overflow means at least one occurrence path was truncated, so ordering is unknown.
    if dfs.context_overflow.get(src_slot).copied().unwrap_or(false)
        || dfs.context_overflow.get(tgt_slot).copied().unwrap_or(false)
    {
        return DependencyDirection::Unknown;
    }

    // Check whether `target_id` appears on `source_id`'s enclosing element ancestor stacks.
    let src_elem_ctxs = dfs
        .elem_contexts
        .get(src_slot)
        .map_or(&[][..], Vec::as_slice);
    // `any_enclosing`: target wraps `source_id` in at least one context; `all_enclosing`: in all contexts.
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
                // Find length of the longest common prefix of term NodeIds (`LCA` index = `lca_len - 1`).
                let mut lca_len = 0usize;
                for (a, b) in src_terms.iter().zip(tgt_terms.iter()) {
                    if a == b {
                        lca_len = lca_len.saturating_add(1);
                    } else {
                        break;
                    }
                }
                // Any unordered sequence LCA can serialize/parse branches in arbitrary order.
                if let Some(&lca_id) = lca_len.checked_sub(1).and_then(|i| src_terms.get(i)) {
                    if dfs.is_unordered.get(lca_id.0 as usize).copied().unwrap_or(false) {
                        return DependencyDirection::Unknown;
                    }
                }
            }
        }
    }

    // Uniform enclosing ancestor across all contexts classifies as `Enclosing`; mixed is `Unknown`.
    if all_enclosing {
        return DependencyDirection::Enclosing;
    }
    if any_enclosing {
        return DependencyDirection::Unknown;
    }

    // Compare multi-context DFS enter-order intervals `[min_enter, max_enter]`.
    // Earliest and latest enter ticks for the referencing term across all contexts.
    let src_min = dfs
        .min_enter_order
        .get(src_slot)
        .copied()
        .unwrap_or(usize::MAX);
    let src_max = dfs.max_enter_order.get(src_slot).copied().unwrap_or(0);
    // Earliest and latest enter ticks for the target element across all contexts.
    let tgt_min = dfs
        .min_enter_order
        .get(tgt_slot)
        .copied()
        .unwrap_or(usize::MAX);
    let tgt_max = dfs.max_enter_order.get(tgt_slot).copied().unwrap_or(0);
    // Unvisited nodes (sentinel `usize::MAX`) cannot be ordered against reachable terms.
    if src_min == usize::MAX || tgt_min == usize::MAX {
        return DependencyDirection::Unknown;
    }
    // Strict interval separation across all contexts establishes global document order.
    if tgt_max < src_min {
        DependencyDirection::Backward
    } else if tgt_min > src_max {
        DependencyDirection::Forward
    } else {
        // Overlapping intervals from multi-site reuse cannot establish a single global order.
        DependencyDirection::Unknown
    }
}

/// Resolves a variable reference AST node into a [`VarSlot`] following DFDL §18 namespace rules.
///
/// First resolves `var_qname` against `ns_env` via `resolve_var_qname_in_scope`. If that direct
/// lookup misses and `var_qname` is unprefixed without an explicit namespace, falls back to the
/// in-scope `tns` prefix URI or the root element's target namespace so unqualified variable
/// references inside `targetNamespace` schemas resolve to their `VarSlot`.
///
/// # Arguments
///
/// - `root_element_id`: Schema root element `NodeId` for target-namespace fallback.
/// - `terms`: Compiled HIR term arena.
/// - `ns_env`: Active lexical `(prefix, uri)` namespace bindings for the expression's binding site.
/// - `vmap`: Schema `VariableMap` holding defined variables and their `VarSlot` indices.
/// - `var_qname`: Parsed variable `QName` from `ExprAst::Variable`.
///
/// # Returns
///
/// `Some(VarSlot)` if resolved in `vmap`, or `None` for undefined or built-in `$dfdl:*` variables.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) (Variables in Expressions)
fn resolve_var_expr_slot(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    ns_env: &[(String, String)],
    vmap: &VariableMap,
    var_qname: &crate::types::QName,
) -> Option<VarSlot> {
    // Resolve lexical prefix/default-namespace QName against `ns_env`.
    let Ok((resolved_qn, has_explicit)) =
        crate::expr::eval::resolve_var_qname_in_scope(var_qname, ns_env)
    else {
        return None;
    };
    if let Some(slot) = vmap.resolve_slot(&resolved_qn) {
        return Some(slot);
    }
    // Prefixed or explicitly namespaced QNames must match their exact resolved namespace.
    if has_explicit || var_qname.prefix.is_some() {
        return None;
    }
    // Unprefixed variable fallback: reverse-scan `ns_env` so inner `tns` bindings shadow outer ones,
    // then fall back to the root element's target namespace.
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
        // Re-query `VariableMap` under the inferred target namespace URI without a lexical prefix.
        let tns_qn = crate::types::QName::with_namespace(uri, var_qname.local_name.as_str(), None);
        return vmap.resolve_slot(&tns_qn);
    }
    // Variable could not be resolved in `VariableMap`.
    None
}

/// Recognizes bounded constant-argument `dfdlx:lookAhead(offset, bits)` function calls.
///
/// # Arguments
///
/// - `ast`: Expression AST node to test.
/// - `ns_env`: Active lexical namespace bindings used to confirm `FnNamespace::Dfdlx`.
///
/// # Returns
///
/// `Some((offset, bits))` (both in bits, `0`-based `offset`) when `ast` is a 2-argument call to
/// `dfdlx:lookAhead` with non-negative integer literals satisfying `bits <= 64` and
/// `offset + bits <= 512`; otherwise `None`.
fn match_const_lookahead(ast: &ExprAst, ns_env: &[(String, String)]) -> Option<(usize, usize)> {
    // Only match 2-argument calls whose local function name is `lookAhead`.
    let ExprAst::FnCall { name, args } = ast else {
        return None;
    };
    if args.len() != 2 || name.local_name != "lookAhead" {
        return None;
    }
    // Verify the prefix/namespace resolves specifically to Daffodil's `dfdlx` extension namespace.
    let (ns, _) =
        crate::expr::eval::functions::namespace::resolve_fn_target(name, ns_env, None);
    if ns != crate::expr::eval::functions::FnNamespace::Dfdlx {
        return None;
    }
    // Both arguments must be constant integer literals; dynamic expressions fall back to AST eval.
    let [ExprAst::Literal(off_val), ExprAst::Literal(bits_val)] = args.as_slice() else {
        return None;
    };
    let off_i = off_val.as_i128()?;
    let bits_i = bits_val.as_i128()?;
    // Reject negative bit offsets or bit widths.
    if off_i < 0 || bits_i < 0 {
        return None;
    }
    let offset = usize::try_from(off_i).ok()?;
    let bits = usize::try_from(bits_i).ok()?;
    // Enforce single-u64 width (`<= 64` bits) and bounded lookahead window (`<= 512` bits).
    if bits > 64 || offset.saturating_add(bits) > 512 {
        return None;
    }
    Some((offset, bits))
}

/// Attempts to lower an expression AST into a zero-AST-walk [`BoundExprOp`] fast-path opcode.
///
/// Matches four hot expression patterns:
/// 1. Constant literals (`BoundExprOp::Literal`).
/// 2. Direct `$var` references resolved to a `VarSlot` (`BoundExprOp::VarSlotLoad`).
/// 3. Bounded `dfdlx:lookAhead(offset, bits)` and `xs:string`/`fn:string(dfdlx:lookAhead(...))`
///    (`BoundExprOp::LookAheadU64`).
/// 4. Self-value literal comparisons `. = literal` or `literal = .` (`BoundExprOp::SelfEqLiteral`).
///
/// # Arguments
///
/// - `ast`: Optional parsed `ExprAst`.
/// - `root_element_id`: Schema root element `NodeId` for variable namespace fallback.
/// - `terms`: Compiled HIR term arena.
/// - `ns_env`: Active lexical namespace bindings for the expression's binding site.
/// - `variable_map`: Schema `VariableMap` for O(1) slot resolution.
///
/// # Returns
///
/// `Some(BoundExprOp)` if eligible, or `None` to evaluate via the general AST interpreter.
fn lower_bound_expr_op(
    ast: Option<&ExprAst>,
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    ns_env: &[(String, String)],
    variable_map: &VariableMap,
) -> Option<BoundExprOp> {
    let ast = ast?;
    match ast {
        // Constant literal: zero-cost clone at evaluation time.
        ExprAst::Literal(val) => Some(BoundExprOp::Literal(val.clone())),
        // Direct `$var` lookup resolved statically to its O(1) `VarSlot`.
        ExprAst::Variable(qname) => {
            resolve_var_expr_slot(root_element_id, terms, ns_env, variable_map, qname)
                .map(BoundExprOp::VarSlotLoad)
        }
        ExprAst::FnCall { name, args } => {
            // Direct `dfdlx:lookAhead(offset, bits)` without string conversion.
            if let Some((offset, bits)) = match_const_lookahead(ast, ns_env) {
                return Some(BoundExprOp::LookAheadU64 {
                    offset,
                    bits,
                    cast_to_string: false,
                });
            }
            // Common choice-dispatch idiom: `xs:string(dfdlx:lookAhead(offset, bits))` or `fn:string(...)`.
            if args.len() == 1 && name.local_name == "string" {
                // Confirm the `string(...)` wrapper resolves to `xs:` or `fn:` rather than a custom function.
                let (ns, _) =
                    crate::expr::eval::functions::namespace::resolve_fn_target(name, ns_env, None);
                if matches!(
                    ns,
                    crate::expr::eval::functions::FnNamespace::Xsd
                        | crate::expr::eval::functions::FnNamespace::Fn
                ) {
                    if let Some(inner) = args.first() {
                        // Lower inner `dfdlx:lookAhead` with `cast_to_string: true`.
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
            // Non-lookAhead function calls evaluate via general AST dispatch.
            None
        }
        ExprAst::Binary {
            op: BinaryOp::Eq,
            left,
            right,
        } => match (left.as_ref(), right.as_ref()) {
            // Commutative match for `. = literal` or `literal = .` in assert/discriminator predicates.
            (ExprAst::Path(p), ExprAst::Literal(lit))
            | (ExprAst::Literal(lit), ExprAst::Path(p))
                if p.is_self_only() =>
            {
                // Clone literal value into fast-path opcode; non-self paths fall back to AST eval.
                Some(BoundExprOp::SelfEqLiteral(lit.clone()))
            }
            _ => None,
        },
        // Any general expression falls back to standard AST interpretation.
        _ => None,
    }
}

/// Computes `StaticExprType` across candidate resolved element [`NodeId`]s.
///
/// # Arguments
///
/// - `terms`: Compiled HIR term arena.
/// - `targets`: Slice of candidate element `NodeId`s resolved for a single path reference.
///
/// # Returns
///
/// The common `StaticExprType` when `targets` is non-empty and every candidate yields the exact
/// same static type; otherwise `StaticExprType::Unknown`.
fn infer_targets_static_type(terms: &[CompiledTerm], targets: &[NodeId]) -> StaticExprType {
    let mut agg: Option<StaticExprType> = None;
    for &tid in targets {
        // Map each candidate element's IR type (`Simple` vs `Complex`); non-elements yield `Unknown`.
        let ty = match find_term(terms, tid).map(|t| &t.kind) {
            Some(TermKind::Element(el)) => match el.type_ir {
                CompiledType::Simple(st) => StaticExprType::from_simple_type(st),
                CompiledType::Complex(_) => StaticExprType::Node,
            },
            _ => StaticExprType::Unknown,
        };
        match agg {
            // First target initializes the candidate type.
            None => agg = Some(ty),
            // Homogeneous candidate types preserve the narrowed static type.
            Some(prev) if prev == ty => {}
            // Mixed candidate types (e.g. across choice branches) widen to `Unknown`.
            Some(_) => return StaticExprType::Unknown,
        }
    }
    // Empty target slice or missing terms resolve to `Unknown`.
    agg.unwrap_or(StaticExprType::Unknown)
}

/// Computes static content bit-offset dependency as a 3-state [`Requirement`], matching
/// `value_length::term_content_depends_on_bit_offset` while preserving `Unknown` on depth/cycle bounds.
///
/// A term's content bit length depends on its start bit offset (`mod 8`) whenever any strict
/// descendant (`depth > 0`) uses `AlignmentKind::Automatic` with alignment `> 1` bit, or uses
/// `Representation::Text` with character width `>= 8` bits (which may trigger implicit byte
/// alignment). Memoizes finalized results at `depth == 0`.
///
/// # Arguments
///
/// - `terms`: Compiled HIR term arena.
/// - `term_id`: Root term `NodeId` whose content bit-offset sensitivity is computed.
/// - `depth`: Current recursion depth (`0`-based); `depth > 0` checks local descendant sensitivity.
/// - `visiting`: Active-recursion cycle guard indexed by `NodeId.0`.
/// - `computed`: Memoization mask marking `depth == 0` slots already finalized in `out`.
/// - `out`: Output 3-state `Requirement` slice indexed by `NodeId.0`.
///
/// # Returns
///
/// `Requirement::Required` if a strict descendant is alignment/encoding-offset-sensitive,
/// `Requirement::Unknown` on depth limit, cycle, or missing term, or `Requirement::NotRequired`
/// when proven bit-offset-invariant.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and Implicit Alignment)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (`dfdl:contentLength` / `dfdl:valueLength`)
fn compute_bit_offset_sensitivity(
    terms: &[CompiledTerm],
    term_id: NodeId,
    depth: usize,
    visiting: &mut [bool],
    computed: &mut [bool],
    out: &mut [Requirement],
) -> Requirement {
    let slot = term_id.0 as usize;
    // Reuse memoized root-level result when already computed for `term_id`.
    if depth == 0 && computed.get(slot).copied().unwrap_or(false) {
        return out.get(slot).copied().unwrap_or(Requirement::Unknown);
    }
    // Conservative fallback on graph depth cap or cycle prevents unsound `NotRequired` claims.
    if depth >= MAX_COMPILE_GRAPH_DEPTH || visiting.get(slot).copied().unwrap_or(true) {
        return Requirement::Unknown;
    }
    let Some(term) = find_term(terms, term_id) else {
        return Requirement::Unknown;
    };
    // Only strict descendants (`depth > 0`) affect alignment inside `term_id`'s own content region;
    // the term's outer `leadingSkip`/alignment precedes its content region.
    let local_sensitive = (term.properties.alignment_kind == AlignmentKind::Automatic
        && term.properties.alignment_in_bits() > 1)
        || (term.properties.representation == Representation::Text
            && crate::encoding::encoding_char_width_bits(&term.properties.encoding) >= 8);
    if depth > 0 && local_sensitive {
        return Requirement::Required;
    }
    // Guard against cyclic group references during recursive descent.
    if let Some(v) = visiting.get_mut(slot) {
        *v = true;
    }
    let next_depth = depth.saturating_add(1);
    let child_req = match &term.kind {
        // Simple elements have no nested child terms inside their content region; complex elements delegate.
        TermKind::Element(el) => match el.type_ir {
            CompiledType::Complex(cid) => compute_bit_offset_sensitivity(
                terms, cid, next_depth, visiting, computed, out,
            ),
            CompiledType::Simple(_) => Requirement::NotRequired,
        },
        // Join bit-offset sensitivity across every sequence member.
        TermKind::Sequence(seq) => seq
            .members
            .iter()
            .fold(Requirement::NotRequired, |acc, &m| {
                acc.join(compute_bit_offset_sensitivity(
                    terms, m, next_depth, visiting, computed, out,
                ))
            }),
        // Join across every choice branch; any offset-sensitive branch makes the choice sensitive.
        TermKind::Choice(ch) => ch
            .branches
            .iter()
            .fold(Requirement::NotRequired, |acc, &b| {
                acc.join(compute_bit_offset_sensitivity(
                    terms, b, next_depth, visiting, computed, out,
                ))
            }),
        // Traverse referenced group definition at `next_depth`.
        TermKind::GroupRef(gid) => compute_bit_offset_sensitivity(
            terms, *gid, next_depth, visiting, computed, out,
        ),
    };
    // Clear active cycle guard prior to returning or caching.
    if let Some(v) = visiting.get_mut(slot) {
        *v = false;
    }
    // Only cache at `depth == 0` where `local_sensitive` on `term_id` itself was excluded.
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
///
/// Populates `ovc_sets[slot]` with all `NodeId`s in `term_id`'s subtree (including `term_id`
/// itself) that declare `dfdl:outputValueCalc`, and `write_sets[slot]` with all `VarSlot`s
/// written via `dfdl:setVariable` or `dfdl:newVariableInstance` in the subtree.
///
/// # Arguments
///
/// - `terms`: Compiled HIR term arena.
/// - `term_id`: Current term `NodeId`.
/// - `depth`: Current recursion depth (`0`-based), checked against `MAX_COMPILE_GRAPH_DEPTH`.
/// - `expr_plans`: Pass-1 `TermExprPlan` slice supplying resolved `set_var_slots`/`nvi_var_slots`.
/// - `visiting`: Active-recursion cycle guard indexed by `NodeId.0`.
/// - `computed`: Memoization mask marking finalized slots.
/// - `ovc_sets`: Output slice of OVC node lists indexed by `NodeId.0`.
/// - `write_sets`: Output slice of written `VarSlot` lists indexed by `NodeId.0`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` when `depth > MAX_COMPILE_GRAPH_DEPTH`.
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
    // Enforce schema graph depth cap to avoid stack overflow on cyclic/deep schemas.
    if depth > MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH during subtree OVC collection",
        ));
    }
    let slot = term_id.0 as usize;
    // Skip nodes already memoized or currently active on the recursion stack.
    if computed.get(slot).copied().unwrap_or(false)
        || visiting.get(slot).copied().unwrap_or(true)
    {
        return Ok(());
    }
    // Missing terms have empty OVC and write sets.
    let Some(term) = find_term(terms, term_id) else {
        return Ok(());
    };
    if let Some(v) = visiting.get_mut(slot) {
        *v = true;
    }

    // Seed local sets with this term's own OVC property and local variable writes.
    let mut local_ovc = Vec::new();
    if term.properties.output_value_calc_prop.is_some() {
        local_ovc.push(term_id);
    }
    let mut local_writes = Vec::new();
    if let Some(ep) = expr_plans.get(slot) {
        // Combine `setVariable` and `newVariableInstance` slots into the local write set.
        for s in ep.set_var_slots.iter().chain(ep.nvi_var_slots.iter()).flatten() {
            push_unique(&mut local_writes, *s);
        }
    }

    // Collect direct structural children depending on term kind.
    let children: Vec<NodeId> = match &term.kind {
        // Complex elements recurse into their complex type group; simple elements have no child terms.
        TermKind::Element(el) => match el.type_ir {
            CompiledType::Complex(cid) => alloc::vec![cid],
            CompiledType::Simple(_) => Vec::new(),
        },
        // Sequences recurse into all member terms.
        TermKind::Sequence(seq) => seq.members.clone(),
        // Choices recurse into all branch alternatives.
        TermKind::Choice(ch) => ch.branches.clone(),
        // Group references recurse into the target model group.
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
        // Merge each child's deduplicated OVC and variable-write sets into the parent.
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

    // Clear active cycle guard, mark memoized, and commit accumulated subtree sets.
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
///
/// # Arguments
///
/// - `terms`: Compiled HIR term arena.
/// - `expr_plans`: Pass-1 `TermExprPlan` slice containing `set_var_slots` and `nvi_var_slots`.
/// - `vmap`: Schema `VariableMap` defining the number of allocated variable slots.
///
/// # Returns
///
/// Vector indexed by `VarSlot.0` containing deduplicated writer `NodeId`s for each variable.
fn collect_var_writers(
    terms: &[CompiledTerm],
    expr_plans: &[TermExprPlan],
    vmap: &VariableMap,
) -> Vec<Vec<NodeId>> {
    // Allocate one writer list per defined variable slot in `VariableMap`.
    let mut writers = vec![Vec::new(); vmap.variables.len()];
    for term in terms {
        if let Some(ep) = expr_plans.get(term.id.0 as usize) {
            // Register both `dfdl:setVariable` and `dfdl:newVariableInstance` as variable writers.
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
///
/// Checks every writer term targeting that `VarSlot`:
/// - Context overflow on reader or writer degrades to `Requirement::Unknown`.
/// - If the writer itself may suspend (`suspension_reqs[w_slot].is_needed()`), the read inherits it.
/// - If the writer resides inside a repeating scope (`is_repeating[w_slot]`) or its
///   `max_exit_order >= reader_min_enter`, a later/concurrent write can occur, forcing `Required`.
/// - If `classify_direction(dfs, reader_id, writer_id)` is `Unknown`, degrades to `Unknown`.
///
/// # Arguments
///
/// - `dfs`: Precomputed multi-context DFS info.
/// - `reader_id`: Term whose expression reads the variable.
/// - `writers`: Slice of `NodeId`s that write to that `VarSlot`.
/// - `suspension_reqs`: Current Pass-4 3-state suspension requirements indexed by `NodeId.0`.
///
/// # Returns
///
/// Conservative `Requirement` for suspending on this variable read.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing and Suspensions)
fn var_read_suspension_req(
    dfs: &StaticDfsInfo,
    reader_id: NodeId,
    writers: &[NodeId],
    suspension_reqs: &[Requirement],
) -> Requirement {
    let r_slot = reader_id.0 as usize;
    // Context overflow on the reader prevents proving ordering relative to any writer.
    if dfs.context_overflow.get(r_slot).copied().unwrap_or(false) {
        return Requirement::Unknown;
    }
    // Earliest DFS entry tick of the reader across all contexts (`usize::MAX` if unvisited).
    let reader_min_enter = dfs
        .min_enter_order
        .get(r_slot)
        .copied()
        .unwrap_or(usize::MAX);
    let mut req = Requirement::NotRequired;
    for &writer_id in writers {
        let w_slot = writer_id.0 as usize;
        // Context overflow on a writer degrades conservatively to `Unknown`.
        if dfs.context_overflow.get(w_slot).copied().unwrap_or(false) {
            req = req.join(Requirement::Unknown);
            continue;
        }
        // Inherit suspension uncertainty/requirement from any writer expression itself.
        let w_susp = suspension_reqs
            .get(w_slot)
            .copied()
            .unwrap_or(Requirement::Unknown);
        if w_susp.is_needed() {
            req = req.join(w_susp);
        }
        // A writer inside an array/repeating scope may overwrite the variable across iterations.
        if dfs.is_repeating.get(w_slot).copied().unwrap_or(false) {
            req = req.join(Requirement::Required);
            continue;
        }
        // Writer completes at or after reader's earliest entry tick -> not strictly preceding.
        let w_max_exit = dfs
            .max_exit_order
            .get(w_slot)
            .copied()
            .unwrap_or(usize::MAX);
        if w_max_exit >= reader_min_enter {
            req = req.join(Requirement::Required);
            continue;
        }
        // Unordered sequence or overlapping multi-context intervals cannot prove writer precedes reader.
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
///
/// Walks the entire `ExprAst` recursively via `walk_expr_ast` (starting in `ValueRead`
/// context) and infers the overall expression's coarse [`StaticExprType`] via
/// `infer_ast_static_type`.
///
/// # Arguments
///
/// - `ast`: Parsed expression AST to analyze.
/// - `root_element_id`: Schema root element `NodeId` for absolute paths and `tns` fallback.
/// - `terms`: Compiled HIR term arena.
/// - `dfs`: Precomputed multi-context DFS info.
/// - `term`: Schema term declaring the expression.
/// - `ns_env`: Active lexical `(prefix, uri)` namespace bindings at the binding site.
/// - `vmap`: Schema `VariableMap` for `$var` slot resolution.
/// - `ovc_sets`: Precomputed per-term descendant OVC node sets (`Pass 2`).
/// - `policy`: Schema `dfdl:unqualifiedPathStepPolicy`.
///
/// # Returns
///
/// Populated [`ExprDependencies`] summary for the expression.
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
    // Root expression starts in `ValueRead` context; specialized calls override arg 0.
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
    // Compute coarse static return type independently after dependency collection.
    deps.static_type =
        infer_ast_static_type(ast, terms, root_element_id, dfs, term, ns_env, vmap, policy);
    deps
}

/// Recursively walks `ast` to populate path references, `$var` reads, function-call flags, and
/// conservative dependency markers on `deps`.
///
/// Propagates `path_kind` through transparent wrappers (`dfdlx:trace`, unary operators, and
/// `if-then-else` branches) while classifying first arguments of `dfdl:contentLength`,
/// `dfdl:valueLength`, `fn:count`, `fn:exists`, and `fn:empty` with their specialized
/// [`PathDependencyKind`].
///
/// # Arguments
///
/// - `ast`: Current sub-expression AST node.
/// - `path_kind`: Expected semantic role for any direct `ExprAst::Path` encountered here.
/// - `root_element_id`: Schema root element `NodeId`.
/// - `terms`: Compiled HIR term arena.
/// - `dfs`: Precomputed multi-context DFS info.
/// - `term`: Owning schema term.
/// - `ns_env`: Active lexical namespace bindings.
/// - `vmap`: Schema `VariableMap`.
/// - `ovc_sets`: Precomputed per-term descendant OVC node sets.
/// - `policy`: Schema `dfdl:unqualifiedPathStepPolicy`.
/// - `deps`: Mutable `ExprDependencies` accumulator.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (DFDL Functions)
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
        // Constants introduce no path, variable, or length dependencies.
        ExprAst::Literal(_) => {}
        // Variable reads resolve to O(1) `VarSlot` handles or mark `has_unresolved_var_read`.
        ExprAst::Variable(qname) => {
            if let Some(slot) = resolve_var_expr_slot(root_element_id, terms, ns_env, vmap, qname) {
                push_unique(&mut deps.var_reads, slot);
            } else if !(qname.prefix.as_deref() == Some("dfdl")
                && matches!(
                    qname.local_name.as_str(),
                    "encoding" | "byteOrder" | "binaryFloatRep" | "outputNewLine"
                ))
            {
                // Built-in `$dfdl:*` runtime format variables are valid without a `VariableMap` slot;
                // any other unresolved variable degrades suspension analysis conservatively.
                deps.has_unresolved_var_read = true;
            }
        }
        // Path expressions inspect nested predicates, resolve target nodes, and classify direction.
        ExprAst::Path(path) => {
            // Exhaustively inspect every step predicate AST (or parse fallback) so nested
            // `dfdl:contentLength`/`dfdl:valueLength` calls and `$var` reads are never missed.
            for step in path.steps() {
                if let Some(ref pred_ast) = step.predicate_ast {
                    // Predicates execute in `ValueRead` context relative to the step node.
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
                    // Lazily parse raw predicate strings when no pre-parsed AST was attached.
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
                        // Unparseable predicate string prevents complete static dependency extraction.
                        deps.has_unparsed_subexpr = true;
                        deps.has_unknown_path_dep = true;
                    }
                }
            }

            // Resolve candidate schema element `NodeId`s for the full path.
            let (target_nodes, has_predicate, ok) =
                resolve_static_path(terms, root_element_id, dfs, term, ns_env, policy, path);
            if !ok || has_predicate {
                deps.has_unknown_path_dep = true;
            }
            // Classify each candidate target and aggregate into a single path direction.
            let mut combined_dir: Option<DependencyDirection> = None;
            for &tid in &target_nodes {
                let d = classify_direction(dfs, term.id, tid);
                // Any forward, enclosing, or unknown target prevents proving backward-only execution.
                let is_fwd_or_unk = matches!(
                    d,
                    DependencyDirection::Forward
                        | DependencyDirection::Enclosing
                        | DependencyDirection::Unknown
                );
                if is_fwd_or_unk {
                    deps.has_forward_path_dep = true;
                }
                // Check Pass-2 precomputed OVC closure to see if `tid` or any descendant computes OVC.
                let tgt_has_ovc = ovc_sets
                    .get(tid.0 as usize)
                    .is_some_and(|s| !s.is_empty());
                // Reading the value of a forward/enclosing/unknown node that contains OVC requires suspension.
                if is_fwd_or_unk && tgt_has_ovc && matches!(path_kind, PathDependencyKind::ValueRead)
                {
                    deps.has_forward_ovc_dep = true;
                }
                // Collapse multiple candidate directions only when every target agrees; otherwise `Unknown`.
                combined_dir = Some(match combined_dir {
                    None => d,
                    Some(prev) if prev == d => prev,
                    Some(_) => DependencyDirection::Unknown,
                });
            }
            // Empty `target_nodes` falls back to `DependencyDirection::Unknown`.
            let direction = combined_dir.unwrap_or(DependencyDirection::Unknown);
            if !ok || matches!(direction, DependencyDirection::Unknown) {
                deps.has_unknown_path_dep = true;
            }
            if !ok {
                // Failed static resolution cannot rule out a downstream dependency.
                deps.has_forward_path_dep = true;
            }
            // Record the resolved path entry with its unified static target type.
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
            // Condition always evaluates a value; branches inherit the caller's `path_kind`.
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
            // Walk `then` branch preserving outer `path_kind`.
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
            // Walk `else` branch preserving outer `path_kind`.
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
        // Unary operators preserve the caller's `path_kind` across their inner operand.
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
        // Binary arithmetic/comparison/logical operators always read operand logical values.
        ExprAst::Binary { left, right, .. } => {
            // Walk left-hand operand in `ValueRead` context.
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
            // Walk right-hand operand in `ValueRead` context.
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
        // Function calls classify specialized DFDL/XPath first-argument path roles.
        ExprAst::FnCall { name, args } => {
            let local = name.local_name.as_str();
            // Transparent `dfdlx:trace(expr, msg)` forwards the outer `path_kind` to argument 0.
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
                // Diagnostic label/extra arguments are ordinary value reads.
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
            // `dfdl:property(name)` reads dynamic property bindings at runtime, preventing static proof.
            if local == "property" {
                deps.uses_dynamic_property_fn = true;
                deps.has_unknown_path_dep = true;
            }
            // Assign specialized dependency kinds to argument 0 of length/multiplicity functions.
            let first_kind = match local {
                // `dfdl:contentLength(node, units)` measures full content region length.
                "contentLength" => {
                    deps.uses_length_fn = true;
                    PathDependencyKind::ContentLength
                }
                // `dfdl:valueLength(node, units)` measures value region length excluding framing.
                "valueLength" => {
                    deps.uses_length_fn = true;
                    PathDependencyKind::ValueLength
                }
                // Structural presence/multiplicity functions do not trigger OVC value suspensions.
                "count" | "exists" | "empty" => PathDependencyKind::CountOrExists,
                // All other functions treat their arguments as ordinary logical value reads.
                _ => PathDependencyKind::ValueRead,
            };
            // Malformed 0-arg `contentLength()`/`valueLength()` cannot identify a target statically.
            if matches!(local, "contentLength" | "valueLength") && args.is_empty() {
                deps.has_unknown_path_dep = true;
            }
            for (idx, arg) in args.iter().enumerate() {
                // Only argument 0 carries the special length/count role; unit/extra args are value reads.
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
///
/// Unwraps transparent `dfdlx:trace` wrappers, maps literals and typed variables/paths, applies
/// XPath numeric promotion rules across binary operators (`div` promotes to `Double`/`Float`/
/// `Decimal`; `+`/`-`/`*` promote `Double` and `(Decimal, Integer)` pairs), classifies known
/// XPath/DFDL built-in function return types, and requires both `if-then-else` branches to agree.
///
/// # Arguments
///
/// - `ast`: Parsed expression AST node.
/// - `terms`: Compiled HIR term arena.
/// - `root_element_id`: Schema root element `NodeId`.
/// - `dfs`: Precomputed multi-context DFS info.
/// - `term`: Owning schema term.
/// - `ns_env`: Active lexical namespace bindings.
/// - `vmap`: Schema `VariableMap`.
/// - `policy`: Schema `dfdl:unqualifiedPathStepPolicy`.
///
/// # Returns
///
/// Statically inferred `StaticExprType`, or `StaticExprType::Unknown` when ambiguous.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220) (Expression Type System)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Operator and Function Signatures)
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
        // Direct literal values map 1:1 to their XSD / DFDL static expression type.
        ExprAst::Literal(val) => match val {
            // Scalar boolean and character string literals.
            DfdlValue::Boolean(_) => StaticExprType::Boolean,
            DfdlValue::String(_) => StaticExprType::String,
            // Arbitrary-precision decimal and IEEE-754 floating-point literals.
            DfdlValue::Decimal(_) => StaticExprType::Decimal,
            DfdlValue::Float(_) => StaticExprType::Float,
            DfdlValue::Double(_) => StaticExprType::Double,
            // Raw binary hex literal.
            DfdlValue::HexBinary(_) => StaticExprType::HexBinary,
            // Calendar literal types.
            DfdlValue::Date(_) => StaticExprType::Date,
            DfdlValue::Time(_) => StaticExprType::Time,
            DfdlValue::DateTime(_) => StaticExprType::DateTime,
            // All signed and unsigned fixed-width integral literals share `StaticExprType::Integer`.
            DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::Short(_)
            | DfdlValue::Byte(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedLong(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedByte(_) => StaticExprType::Integer,
        },
        // Variable references inherit their declared `VariableMap` simple type.
        ExprAst::Variable(qname) => {
            resolve_var_expr_slot(root_element_id, terms, ns_env, vmap, qname)
                .and_then(|s| vmap.get_var_by_slot(s))
                .map_or(StaticExprType::Unknown, |v| {
                    StaticExprType::from_simple_type(v.var_type)
                })
        }
        // Path expressions narrow only when all candidate target elements agree on one type.
        ExprAst::Path(path) => {
            let (targets, _, ok) =
                resolve_static_path(terms, root_element_id, dfs, term, ns_env, policy, path);
            if ok {
                infer_targets_static_type(terms, &targets)
            } else {
                // Unresolved or overflowed path widens conservatively to `Unknown`.
                StaticExprType::Unknown
            }
        }
        // `xs:boolean`, `fn:not`, `fn:exists`, `fn:empty`, string predicates, and DFDL checks.
        ExprAst::Unary { op, expr } => match op {
            UnaryOp::Not => StaticExprType::Boolean,
            UnaryOp::Plus | UnaryOp::Negate => {
                // Numeric unary `+`/`-` preserves the inner operand's static numeric type.
                infer_ast_static_type(expr, terms, root_element_id, dfs, term, ns_env, vmap, policy)
            }
        },
        ExprAst::Binary { op, left, right } => match op {
            // Relational and logical operators always yield `xs:boolean`.
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge
            | BinaryOp::And
            | BinaryOp::Or => StaticExprType::Boolean,
            // XPath integer division (`idiv`) and modulo (`mod`) always produce an integer.
            BinaryOp::IDiv | BinaryOp::Mod => StaticExprType::Integer,
            // Floating/decimal division (`div`).
            BinaryOp::Div => {
                // Infer both operands to check for IEEE `Double` or `Float` contagion.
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
                // XPath `div` promotes integer/decimal operands to `xs:decimal` unless float/double.
                match (lt, rt) {
                    // `xs:double` dominates `xs:float`, `xs:decimal`, and `xs:integer`.
                    (StaticExprType::Double, _) | (_, StaticExprType::Double) => {
                        StaticExprType::Double
                    }
                    // `xs:float` dominates `xs:decimal` and `xs:integer` when no `Double` is present.
                    (StaticExprType::Float, _) | (_, StaticExprType::Float) => {
                        StaticExprType::Float
                    }
                    // Exact `xs:decimal` division for decimal/integer/unknown operands.
                    _ => StaticExprType::Decimal,
                }
            }
            // Binary `+`, `-`, `*` follow XPath numeric type promotion (`Integer < Decimal`, `Double` top).
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                // Infer left and right operand static types before applying XPath numeric promotion.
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
                // Identical operand types preserve their exact numeric/duration type.
                if lt == rt {
                    lt
                // `xs:double` dominates mixed numeric pairs.
                } else if matches!(
                    (lt, rt),
                    (StaticExprType::Double, _) | (_, StaticExprType::Double)
                ) {
                    StaticExprType::Double
                // `xs:decimal` + `xs:integer` promotes to `xs:decimal`.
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
        // Built-in XPath 2.0, XSD constructor, and DFDL/DFDLX function return types.
        ExprAst::FnCall { name, args } => match name.local_name.as_str() {
            // Boolean-returning predicates, checks, and bit tests.
            "boolean" | "not" | "true" | "false" | "exists" | "empty" | "contains"
            | "starts-with" | "ends-with" | "nilled" | "checkConstraints" | "testBit" => {
                StaticExprType::Boolean
            }
            // Integral counts, lengths, positions, constructors, and date components.
            "count" | "string-length" | "contentLength" | "valueLength" | "occursIndex"
            | "int" | "integer" | "long" | "short" | "byte" | "unsignedInt"
            | "unsignedLong" | "unsignedShort" | "unsignedByte" | "nonNegativeInteger"
            | "year-from-date" | "month-from-date" | "day-from-date" => StaticExprType::Integer,
            // Exact decimal constructor (`xs:decimal(...)`).
            "decimal" => StaticExprType::Decimal,
            // Single-precision IEEE float constructor (`xs:float(...)`).
            "float" => StaticExprType::Float,
            // Double-precision IEEE float constructor (`xs:double(...)`).
            "double" => StaticExprType::Double,
            // Raw byte-sequence constructor (`xs:hexBinary(...)`).
            "hexBinary" => StaticExprType::HexBinary,
            // Calendar value constructors (`xs:date`, `xs:time`, `xs:dateTime`).
            "date" => StaticExprType::Date,
            "time" => StaticExprType::Time,
            "dateTime" => StaticExprType::DateTime,
            // String manipulation, QName inspection, and `dfdl:property`.
            "concat" | "string" | "substring" | "substring-before" | "substring-after"
            | "upper-case" | "lower-case" | "local-name" | "namespace-uri" | "property" => {
                StaticExprType::String
            }
            _ => {
                // `fn:exactly-one(arg)` preserves the static type of its singleton argument.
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
                    // User-unrecognized or polymorphic function calls widen to `Unknown`.
                    StaticExprType::Unknown
                }
            }
        },
        // Conditional expression narrows only when both branches infer identical static types.
        ExprAst::IfThenElse {
            then_expr,
            else_expr,
            ..
        } => {
            // Infer static type of the `then` branch.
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
            // Infer static type of the `else` branch.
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
            // Only narrow when both conditional branches agree on the exact same static type.
            if tt == et { tt } else { StaticExprType::Unknown }
        }
    }
}

/// Parses an OVC `DfdlProp<String>` AST cleanly without failing schema compilation.
///
/// Handles both pre-compiled `DfdlProp::Expression` nodes and raw `DfdlProp::Constant`
/// strings (either `{ expr }` syntax or bare literal fallback expressions).
///
/// # Arguments
///
/// - `prop`: `dfdl:outputValueCalc` or `dfdl:inputValueCalc` property value.
///
/// # Returns
///
/// `Some(ExprAst)` if parsed successfully, or `None` on syntax/unterminated-brace error.
///
/// # Edge Cases
///
/// Bare constants are whitespace-trimmed before calling `parse_expr` so `" 42 "` lowers cleanly.
fn parse_ovc_ast(prop: &DfdlProp<String>) -> Option<ExprAst> {
    match prop {
        // Prefer the pre-parsed expression AST attached during schema building.
        DfdlProp::Expression(expr) => Some(expr.ast.clone()),
        // Constant fallback handles uncompiled `{ expr }` strings or bare literal expressions.
        DfdlProp::Constant(raw) => match crate::expr::PropertySyntax::parse(raw) {
            crate::expr::PropertySyntax::Expression(inner) => crate::expr::parse_expr(inner).ok(),
            crate::expr::PropertySyntax::Literal(lit) => crate::expr::parse_expr(lit.trim()).ok(),
            crate::expr::PropertySyntax::UnterminatedExpression(_) => None,
        },
    }
}

/// Parses an optional raw `{ expr }` string into `(Some(ast), true)` or `(None, false)` if unparseable;
/// returns `None` when the raw string is a plain non-expression literal.
///
/// # Arguments
///
/// - `raw`: Raw XML attribute or statement expression text.
///
/// # Returns
///
/// - `None` when `raw` is a static literal (no `{ ... }` expression syntax).
/// - `Some((Some(ast), true))` when `{ expr }` parsed cleanly into `ExprAst`.
/// - `Some((None, false))` when `{ expr }` failed to parse or had an unterminated brace.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570216) (Expression Delimiters `{ ... }` and Escaping `{{`)
fn parse_optional_braced_expr(raw: &str) -> Option<(Option<ExprAst>, bool)> {
    match crate::expr::PropertySyntax::parse(raw) {
        // Braced `{ ... }` property/statement expression: report parse success or failure.
        crate::expr::PropertySyntax::Expression(body) => match crate::expr::parse_expr(body) {
            Ok(ast) => Some((Some(ast), true)),
            Err(_) => Some((None, false)),
        },
        // Unclosed `{` cannot be statically analyzed; signal parse failure (`false`).
        crate::expr::PropertySyntax::UnterminatedExpression(_) => Some((None, false)),
        // Plain constant literal (e.g. `1`, `"abc"`) requires no expression inventory entry.
        crate::expr::PropertySyntax::Literal(_) => None,
    }
}

/// Unified, complete collector for every expression-bearing property and statement on `term`
/// (excluding OVC and `setVariable` which have dedicated structured fields on [`TermExprPlan`]).
///
/// Gathers pre-compiled ASTs or parses raw `{ ... }` strings across:
/// - Framing/representation properties (`encoding`, `byteOrder`, `length`, `occursCount`,
///   `initiator`, `terminator`, `separator`, `nilValue`, `binaryFloatRep`).
/// - Dynamic text/calendar properties (`outputNewLine`, `textStandard*`, `textBoolean*`, `calendar*`).
/// - `dfdl:inputValueCalc`, `dfdl:escapeScheme` character properties, `dfdl:choiceDispatchKey`,
///   `dfdl:discriminator` (+ `@message`), `dfdl:assert` (+ `@message`), and `dfdl:newVariableInstance`.
///
/// # Arguments
///
/// - `term`: Compiled HIR term to inspect.
///
/// # Returns
///
/// Vector of `(origin, ast_opt, parsed_ok)` tuples ready for Pass-3 inventory insertion.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) / [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (Escape Schemes)
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:assert`) and [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:discriminator`)
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (`dfdl:newVariableInstance`)
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (`dfdl:choiceDispatchKey`) and [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCount`)
fn collect_term_dynamic_and_statement_exprs(
    term: &CompiledTerm,
) -> Vec<(ExprOrigin, Option<ExprAst>, bool)> {
    let props = &term.properties;
    let mut out: Vec<(ExprOrigin, Option<ExprAst>, bool)> = Vec::new();

    // Core representation, length, occurrence, delimiter, and nil properties.
    if let Some(a) = props.encoding_prop.expr_ast() {
        // Dynamic character encoding (`dfdl:encoding="{ ... }"`).
        out.push((ExprOrigin::DynamicProperty("encoding"), Some(a.clone()), true));
    }
    if let Some(a) = props.byte_order_prop.expr_ast() {
        // Dynamic endianness (`dfdl:byteOrder="{ ... }"`).
        out.push((
            ExprOrigin::DynamicProperty("byteOrder"),
            Some(a.clone()),
            true,
        ));
    }
    if let Some(a) = props.length_prop.as_ref().and_then(DfdlProp::expr_ast) {
        // Dynamic explicit length expression (`dfdl:length="{ ... }"`).
        out.push((ExprOrigin::Length, Some(a.clone()), true));
    }
    if let Some(a) = props.occurs_count_prop.as_ref().and_then(DfdlProp::expr_ast) {
        // Dynamic array occurrence count (`dfdl:occursCount="{ ... }"`).
        out.push((ExprOrigin::OccursCount, Some(a.clone()), true));
    }
    // Delimiter expressions (`initiator`, `terminator`, `separator`) and `nilValue`.
    if let Some(a) = props.initiator_prop.as_ref().and_then(DfdlProp::expr_ast) {
        // Dynamic leading markup delimiter (`dfdl:initiator`).
        out.push((
            ExprOrigin::DynamicProperty("initiator"),
            Some(a.clone()),
            true,
        ));
    }
    if let Some(a) = props.terminator_prop.as_ref().and_then(DfdlProp::expr_ast) {
        // Dynamic trailing markup delimiter (`dfdl:terminator`).
        out.push((
            ExprOrigin::DynamicProperty("terminator"),
            Some(a.clone()),
            true,
        ));
    }
    if let Some(a) = props.separator_prop.as_ref().and_then(DfdlProp::expr_ast) {
        // Dynamic sequence element separator (`dfdl:separator`).
        out.push((
            ExprOrigin::DynamicProperty("separator"),
            Some(a.clone()),
            true,
        ));
    }
    if let Some(a) = props.nil_value_prop.as_ref().and_then(DfdlProp::expr_ast) {
        // Dynamic nil representation marker (`dfdl:nilValue`).
        out.push((
            ExprOrigin::DynamicProperty("nilValue"),
            Some(a.clone()),
            true,
        ));
    }
    // Extended dynamic text-number, boolean, newline, and calendar formatting properties.
    for (prop_name, prop_opt) in [
        // Line-ending token expansion (`%NL;`) during text unparsing.
        ("outputNewLine", props.output_new_line_prop()),
        // Locale-independent text number decimal point character(s).
        (
            "textStandardDecimalSeparator",
            props.text_standard_decimal_separator_prop(),
        ),
        // Text number thousands/grouping separator character(s).
        (
            "textStandardGroupingSeparator",
            props.text_standard_grouping_separator_prop(),
        ),
        // Scientific-notation exponent indicator string (e.g. `E`).
        (
            "textStandardExponentRep",
            props.text_standard_exponent_rep_prop(),
        ),
        // Text representation tokens for boolean `true` and `false`.
        ("textBooleanTrueRep", props.text_boolean_true_rep_prop()),
        ("textBooleanFalseRep", props.text_boolean_false_rep_prop()),
        // ICU-style calendar format pattern, locale language, and time zone.
        ("calendarPattern", props.calendar_pattern_prop()),
        ("calendarLanguage", props.calendar_language_prop()),
        ("calendarTimeZone", props.calendar_time_zone_prop()),
    ] {
        if let Some(a) = prop_opt.and_then(DfdlProp::expr_ast) {
            out.push((ExprOrigin::DynamicProperty(prop_name), Some(a.clone()), true));
        }
    }
    // Dynamic floating-point representation (`ieee`, `ibm390Hex`, etc.).
    if let Some(a) = props.binary_float_rep_prop().and_then(DfdlProp::expr_ast) {
        out.push((
            ExprOrigin::DynamicProperty("binaryFloatRep"),
            Some(a.clone()),
            true,
        ));
    }
    // `dfdl:inputValueCalc` (parse-only calculated value; may be raw or pre-compiled AST).
    if let Some(ref ivc) = props.input_value_calc_prop {
        if let Some(a) = ivc.expr_ast() {
            // Pre-compiled `DfdlProp::Expression` AST.
            out.push((ExprOrigin::InputValueCalc, Some(a.clone()), true));
        } else if let Some((ast_opt, ok)) = parse_optional_braced_expr(ivc.as_str()) {
            // Uncompiled braced `{ expr }` string.
            out.push((ExprOrigin::InputValueCalc, ast_opt, ok));
        } else if let Some(ast) = parse_ovc_ast(ivc) {
            // Bare literal fallback (e.g. `dfdl:inputValueCalc="0"`).
            out.push((ExprOrigin::InputValueCalc, Some(ast), true));
        }
    }
    // Dynamic escape-scheme character expressions (`escapeCharacter` / `escapeEscapeCharacter`).
    if let Some(ref es) = props.escape_scheme {
        for (esc_name, raw_opt) in [
            ("escapeCharacter", es.escape_character.as_deref()),
            ("escapeEscapeCharacter", es.escape_escape_character.as_deref()),
        ] {
            if let Some(raw) = raw_opt {
                // Only braced `{ expr }` escape properties emit inventory entries; static chars skip.
                if let Some((ast_opt, ok)) = parse_optional_braced_expr(raw) {
                    out.push((ExprOrigin::EscapeScheme(esc_name), ast_opt, ok));
                }
            }
        }
    }
    // Choice dispatch key expression (`dfdl:choiceDispatchKey` on `xs:choice`).
    if let Some(ref cdk_ast) = props.choice_dispatch_key_ast {
        // Prefer pre-compiled dispatch-key AST when attached.
        out.push((
            ExprOrigin::ChoiceDispatchKey,
            Some((**cdk_ast).clone()),
            true,
        ));
    } else if let Some(ref raw_cdk) = props.choice_dispatch_key {
        // Fallback when only raw attribute text was retained on the HIR term.
        if let Some((ast_opt, ok)) = parse_optional_braced_expr(raw_cdk) {
            out.push((ExprOrigin::ChoiceDispatchKey, ast_opt, ok));
        }
    }
    // Discriminator test expression (`testKind="expression"`) and optional dynamic `@message`.
    if props.discriminator_test_kind == TestKind::Expression {
        if let Some(ref a) = props.discriminator_ast {
            // Pre-compiled discriminator predicate AST.
            out.push((ExprOrigin::Discriminator, Some((**a).clone()), true));
        } else if let Some(ref raw_disc) = props.discriminator {
            // Fallback parse for uncompiled braced discriminator expression.
            if let Some((ast_opt, ok)) = parse_optional_braced_expr(raw_disc) {
                out.push((ExprOrigin::Discriminator, ast_opt, ok));
            }
        }
    }
    if let Some(ref raw_msg) = props.discriminator_message {
        // Only register dynamic `{ ... }` failure messages; static diagnostic strings need no AST.
        if let Some((ast_opt, ok)) = parse_optional_braced_expr(raw_msg) {
            out.push((ExprOrigin::DiscriminatorMessage, ast_opt, ok));
        }
    }
    // Assert test expressions (`testKind="expression"`) and optional dynamic failure `@message`s.
    for (idx, assert) in props.asserts.iter().enumerate() {
        if assert.test_kind == TestKind::Expression {
            if let Some(ref a) = assert.test_ast {
                // Pre-compiled assert predicate AST at statement index `idx`.
                out.push((ExprOrigin::Assert(idx), Some(a.clone()), true));
            } else if let Some((ast_opt, ok)) = parse_optional_braced_expr(&assert.test_expr) {
                // Fallback parse for raw braced assert expression.
                out.push((ExprOrigin::Assert(idx), ast_opt, ok));
            }
        }
        if let Some(ref msg) = assert.message {
            // Only register dynamic `{ ... }` assert failure messages.
            if let Some((ast_opt, ok)) = parse_optional_braced_expr(msg) {
                out.push((ExprOrigin::AssertMessage(idx), ast_opt, ok));
            }
        }
    }
    // Scoped `dfdl:newVariableInstance/@defaultValue` expressions indexed by statement order.
    for (idx, (_, ast_opt, raw_opt)) in props.new_variable_instances_compiled.iter().enumerate() {
        if let Some(ref a) = ast_opt {
            // Pre-compiled default-value expression AST.
            out.push((
                ExprOrigin::NewVariableInstance(idx),
                Some(a.clone()),
                true,
            ));
        } else if let Some(ref raw) = raw_opt {
            // Only register braced `{ ... }` defaults; constant defaults evaluate without expressions.
            if let Some((parsed_opt, ok)) = parse_optional_braced_expr(raw) {
                out.push((ExprOrigin::NewVariableInstance(idx), parsed_opt, ok));
            }
        }
    }

    out
}

/// Evaluates the 3-state suspension [`Requirement`] induced by `deps` on `reader_id`.
///
/// Combines direct expression hazards (`has_forward_ovc_dep` -> `Required`; unresolved paths,
/// unresolved variable reads, unparsed sub-expressions, or `dfdl:property` -> `Unknown`),
/// per-target suspension inheritance, `contentLength`/`valueLength` sensitivity (marking
/// `deps.has_forward_length_dep = true` when a length target is downstream/enclosing/unknown
/// with bit-offset sensitivity, OVC descendants, or suspensions, or when a backward target itself
/// can suspend), and `$var` write-ordering hazards via `var_read_suspension_req`.
///
/// # Arguments
///
/// - `reader_id`: Term whose expression is evaluated.
/// - `deps`: Mutable `ExprDependencies` (updated with `has_forward_length_dep` when triggered).
/// - `dfs`: Precomputed multi-context DFS info.
/// - `var_writers`: Reverse map from `VarSlot.0` to writer `NodeId`s.
/// - `bit_offset_reqs`: Precomputed per-term content bit-offset sensitivity requirements.
/// - `ovc_sets`: Precomputed per-term descendant OVC node sets.
/// - `suspension_reqs`: Current Pass-4 per-term 3-state suspension requirements.
///
/// # Returns
///
/// Conservative `Requirement` for suspending on `deps` during unparsing.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing and Suspensions)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (`dfdl:contentLength` / `dfdl:valueLength`)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Forward References)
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
    // Direct value read of a forward/enclosing/unknown OVC subtree requires suspension.
    if deps.has_forward_ovc_dep {
        req = req.join(Requirement::Required);
    }
    // Any unresolved static analysis artifact forces conservative `Unknown`.
    if deps.has_unknown_path_dep
        || deps.has_unresolved_var_read
        || deps.has_unparsed_subexpr
        || deps.uses_dynamic_property_fn
    {
        req = req.join(Requirement::Unknown);
    }

    // Inspect each resolved path reference for target suspension inheritance and length sensitivity.
    for pref in &deps.path_refs {
        // Length queries inspect target serialized extent rather than logical value alone.
        let is_length_fn = matches!(
            pref.kind,
            PathDependencyKind::ContentLength | PathDependencyKind::ValueLength
        );
        // Enclosing and unknown directions are treated conservatively alongside forward targets.
        let is_fwd_like = matches!(
            pref.direction,
            DependencyDirection::Forward
                | DependencyDirection::Enclosing
                | DependencyDirection::Unknown
        );
        for &tid in &pref.target_nodes {
            // Look up the current target suspension status; missing slots default conservatively.
            let tslot = tid.0 as usize;
            let tgt_susp = suspension_reqs
                .get(tslot)
                .copied()
                .unwrap_or(Requirement::Unknown);
            // Any expression referencing a suspending or uncertain target inherits its requirement.
            if tgt_susp.is_needed() {
                req = req.join(tgt_susp);
            }
            // Length functions (`contentLength`/`valueLength`) have extra bit-offset/OVC sensitivity.
            if is_length_fn {
                // Target bit-offset sensitivity affects byte/alignment-padded content regions.
                let tgt_offset_req = bit_offset_reqs
                    .get(tslot)
                    .copied()
                    .unwrap_or(Requirement::Unknown);
                // Presence of any `outputValueCalc` inside target's subtree can alter its unparsed length.
                let tgt_has_ovc = ovc_sets.get(tslot).is_some_and(|s| !s.is_empty());
                // Forward/enclosing/unknown length targets suspend if offset-sensitive, OVC-bearing,
                // or suspending; backward length targets suspend only if the target itself suspends.
                if (is_fwd_like
                    && (tgt_offset_req.is_needed() || tgt_has_ovc || tgt_susp.is_needed()))
                    || (!is_fwd_like && tgt_susp.is_needed())
                {
                    deps.has_forward_length_dep = true;
                    // Distinguish proven `Required` triggers from pure `Unknown` uncertainty.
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
        // Unresolved target list on `contentLength`/`valueLength` cannot rule out forward length dependency.
        if is_length_fn && pref.target_nodes.is_empty() {
            deps.has_forward_length_dep = true;
            req = req.join(Requirement::Unknown);
        }
    }

        // Check every `$var` read against all writer terms in the schema.
    for &slot in &deps.var_reads {
        // Empty slice means no `setVariable`/`newVariableInstance` writes this slot (safe initial value only).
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

/// Aggregate output returned by `lower_expr_and_suspension_plans`.
///
/// Bundles per-term expression plans, per-term suspension metadata, the unified expression
/// inventory, and the schema-wide `unparsed_start_bits` tracking requirement produced during
/// Semantic IR lowering.
///
/// # Postconditions
///
/// - `expr_plans.len() == slot_len` and `suspensions.len() == slot_len`.
/// - Every `ExprId(i)` stored in `expr_plans` indexes `expr_inventory[i as usize]`.
/// - `unparsed_start_bits_req` equals `Requirement::NotRequired` only when no expression
///   invokes `contentLength`/`valueLength`, fails parsing, or uses `dfdl:property`.
pub(crate) struct LoweredExprPlans {
    /// Per-term expression plans indexed by `NodeId.0` (`0..slot_len`).
    pub(crate) expr_plans: Vec<TermExprPlan>,
    /// Per-term suspension and bit-offset plans indexed by `NodeId.0` (`0..slot_len`).
    pub(crate) suspensions: Vec<SuspensionPlan>,
    /// Dense unified inventory of every compiled expression entry indexed by `ExprId.0`.
    pub(crate) expr_inventory: Vec<CompiledExprEntry>,
    /// Schema-wide 3-state requirement for tracking element start bit offsets during unparsing
    /// (needed when any expression uses `contentLength`/`valueLength`, or `Unknown` if unparsed/dynamic).
    pub(crate) unparsed_start_bits_req: Requirement,
}

/// Lowers per-term expression plans ([`TermExprPlan`]), dependency-guided suspension metadata
/// ([`SuspensionPlan`]), the unified [`CompiledExprEntry`] inventory, and the 3-state
/// `unparsed_start_bits` [`Requirement`] once during schema compilation.
///
/// Executes the four-pass Semantic IR expression pipeline:
/// - **Pre-pass**: Computes multi-context DFS intervals (`build_static_dfs_info`) and per-term
///   bit-offset sensitivity (`compute_bit_offset_sensitivity`).
/// - **Pass 1**: Populates multi-context flags, enclosing element stacks, direct `dfdl:length`
///   variable slots, and `setVariable`/`newVariableInstance` `VarSlot` handles.
/// - **Pass 2**: Aggregates bottom-up subtree OVC node sets, variable write sets, and the
///   schema-wide `VarSlot -> writers` reverse map.
/// - **Pass 3**: Compiles OVC, `setVariable`, and all dynamic/statement expressions into
///   `expr_inventory`, lowering eligible `BoundExprOp` fast paths and wiring `ExprId` handles.
/// - **Pass 4**: Runs bounded fixed-point propagation (`MAX_COMPILE_FIXED_POINT_ITERS`) for
///   3-state suspension reachability and subtree dependency metadata, degrading conservatively to
///   `Requirement::Unknown` if the iteration cap is reached.
///
/// # Arguments
///
/// - `root_element_id`: Schema root element `NodeId`.
/// - `terms`: Compiled HIR term arena.
/// - `variable_map`: Schema `VariableMap` containing defined variable slots.
/// - `unqualified_path_step_policy`: Schema `dfdl:unqualifiedPathStepPolicy`.
/// - `slot_len`: Number of `NodeId` slots (`0` returns empty plans with `NotRequired`).
///
/// # Returns
///
/// [`LoweredExprPlans`] ready for ingestion into `SemanticSchema`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if schema graph traversal depth exceeds
/// `MAX_COMPILE_GRAPH_DEPTH`.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing and Suspensions)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Implementation-Defined Limits)
pub(crate) fn lower_expr_and_suspension_plans(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    variable_map: &VariableMap,
    unqualified_path_step_policy: UnqualifiedPathStepPolicy,
    slot_len: usize,
) -> DFDLResult<LoweredExprPlans> {
    // Degenerate empty-arena fast exit requires no DFS or start-bit tracking.
    if slot_len == 0 {
        return Ok(LoweredExprPlans {
            expr_plans: Vec::new(),
            suspensions: Vec::new(),
            expr_inventory: Vec::new(),
            // No expressions exist in an empty schema, so start-bit tracking is proven unnecessary.
            unparsed_start_bits_req: Requirement::NotRequired,
        });
    }

    // Pre-pass A: build multi-context DFS intervals, ancestor stacks, and unordered/repeating flags.
    let dfs = build_static_dfs_info(root_element_id, terms, slot_len)?;

    // Pre-pass B: compute per-term content bit-offset sensitivity for `contentLength`/`valueLength`.
    let mut bit_visiting = vec![false; slot_len];
    let mut bit_computed = vec![false; slot_len];
    let mut bit_offset_reqs = vec![Requirement::NotRequired; slot_len];
    for term in terms {
        // Top-level (`depth == 0`) calls populate `bit_offset_reqs[term.id]` directly.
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
        // Skip terms whose `NodeId` exceeds `slot_len` (defensive guard for partial arenas).
        let Some(ep) = expr_plans.get_mut(slot) else {
            continue;
        };
        // A term is multi-context if reached via >1 element stack, >1 term stack, or overflowed.
        // Multiple element ancestor stacks indicate reuse under distinct parent elements.
        let multi_elem = dfs.elem_contexts.get(slot).is_some_and(|c| c.len() > 1);
        // Multiple term stacks can occur even under one element if a group is reused inside choices/sequences.
        let multi_term = dfs.term_contexts.get(slot).is_some_and(|c| c.len() > 1);
        // Context overflow implies > `MAX_COMPILE_NODE_CONTEXTS` distinct paths reached this term.
        let overflowed = dfs.context_overflow.get(slot).copied().unwrap_or(false);
        ep.is_multi_context = multi_elem || multi_term || overflowed;
        ep.context_overflow = overflowed;
        // Copy all recorded element ancestor stacks and the primary root-reachable stack.
        ep.elem_contexts = dfs.elem_contexts.get(slot).cloned().unwrap_or_default();
        ep.primary_elem_context = dfs
            .primary_elem_contexts
            .get(slot)
            .cloned()
            .unwrap_or_default();

        // Pre-resolve direct `dfdl:length="{$var}"` into an O(1) VarSlot handle.
        // Only direct `ExprAst::Variable` expressions qualify; arithmetic falls back to `length_expr`.
        if let Some(DfdlProp::Expression(ref len_expr)) = term.properties.length_prop {
            if let ExprAst::Variable(ref qn) = len_expr.ast {
                // Use the `length` property's own lexical namespace scope (e.g. from `defineFormat`).
                let len_ns = term
                    .properties
                    .binding_namespaces(crate::expr::PropertyKey::Length);
                ep.direct_length_var =
                    resolve_var_expr_slot(root_element_id, terms, len_ns, variable_map, qn);
            }
        }
        // Pre-resolve target `VarSlot`s for `setVariable` and `newVariableInstance` statements.
        // QNames in compiled statement lists are already namespace-resolved during schema build.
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
    // Traverse every term (root-reachable or detached) so shared groups also cache subtree sets.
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
    // Build reverse index mapping each `VarSlot` to every term that mutates it.
    let var_writers = collect_var_writers(terms, &expr_plans, variable_map);

    // Pass 3: analyze OVC, setVariable, and all dynamic/statement expressions into the unified ExprId inventory.
    // Tracks whether any unparse-affecting expression on a term failed to parse into an AST.
    let mut unparsed_unparse_flags = vec![false; slot_len];
    // Schema-wide start-bit recording requirement (upgraded monotonically across every expression).
    let mut start_bits_req = Requirement::NotRequired;
    // Per-term list of unparse-affecting dynamic property / NVI dependencies evaluated in Pass 4.
    let mut dyn_unparse_deps_per_term: Vec<Vec<ExprDependencies>> = vec![Vec::new(); slot_len];
    let mut expr_inventory: Vec<CompiledExprEntry> = Vec::new();
    let mut suspensions = vec![SuspensionPlan::empty_for_lowering(); slot_len];

    // Update schema-wide `unparsed_start_bits_req` whenever an expression uses length functions or fails analysis.
    let record_start_bits = |deps: &ExprDependencies, parsed: bool, req: &mut Requirement| {
        if deps.uses_length_fn {
            // `contentLength`/`valueLength` requires recording element start bit offsets during unparsing.
            *req = req.join(Requirement::Required);
        } else if !parsed || deps.has_unparsed_subexpr || deps.uses_dynamic_property_fn {
            // Unparsed expressions or `dfdl:property` indirection might invoke length functions dynamically.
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
        // Seed each term's SuspensionPlan with precomputed bit-offset sensitivity and subtree sets.
        let bo_req = bit_offset_reqs
            .get(slot)
            .copied()
            .unwrap_or(Requirement::Unknown);
        sp.bit_offset_req = bo_req;
        sp.content_depends_on_bit_offset = bo_req.is_needed();
        // Copy Pass-2 descendant OVC nodes and subtree variable writes onto the SuspensionPlan.
        sp.subtree_ovc_nodes = ovc_sets.get(slot).cloned().unwrap_or_default();
        sp.writes_vars = write_sets.get(slot).cloned().unwrap_or_default();

        // 3a. Lower `dfdl:outputValueCalc` expression, using the property's lexical namespace scope.
        if let Some(ref ovc_prop) = term.properties.output_value_calc_prop {
            let ovc_origin = ExprOrigin::OutputValueCalc;
            // OVC may originate from a `defineFormat` with different XML prefix bindings than `term`.
            let ovc_ns = term
                .properties
                .binding_namespaces(crate::expr::PropertyKey::OutputValueCalc);
            let ast_opt = parse_ovc_ast(ovc_prop);
            let (deps, parsed) = if let Some(ref ast) = ast_opt {
                // Analyze OVC AST against `ovc_ns`, DFS order, and Pass-2 OVC subtree sets.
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
                // Unparseable OVC expression forces conservative `Unknown` suspension tracking.
                if let Some(u) = unparsed_unparse_flags.get_mut(slot) {
                    *u = true;
                }
                sp.has_unknown_dep = true;
                (ExprDependencies::default(), false)
            };
            // Propagate start-bit requirements, variable reads, length usage, and forward targets.
            record_start_bits(&deps, parsed, &mut start_bits_req);
            extend_unique(&mut sp.reads_vars, &deps.var_reads);
            sp.uses_length_fn |= deps.uses_length_fn;
            sp.has_unknown_dep |= deps.has_unknown_path_dep
                || deps.has_unresolved_var_read
                || deps.has_unparsed_subexpr
                || deps.uses_dynamic_property_fn;
            // Collect non-backward path targets so `UnparserEngine` can track suspension readiness.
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
            // Allocate `ExprId`, extract optional namespace override, XML source line, and fast path.
            let eid = ExprId(expr_inventory.len() as u32);
            // Store `ns_env` only when the OVC binding's namespace scope diverges from `term`.
            let ns_override = (!ovc_ns.is_empty()
                && ovc_ns != term.properties.in_scope_namespaces.as_slice())
            .then(|| ovc_ns.to_vec());
            let source_line = term
                .properties
                .binding_source_line(crate::expr::PropertyKey::OutputValueCalc);
            // Pre-bind fast-path opcode when OVC is a literal, `$var`, `lookAhead`, or `. = lit`.
            let bound_op = lower_bound_expr_op(
                ast_opt.as_ref(),
                root_element_id,
                terms,
                ovc_ns,
                variable_map,
            );
            // Record entry in unified inventory and wire O(1) handles onto `TermExprPlan`.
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
            // Register `eid` in the term's complete expression list and O(1) `ovc_expr` slot.
            ep.expr_ids.push(eid);
            ep.record_direct_handle(ovc_origin, eid);
            // Retain OVC dependency summary on `TermExprPlan` only when AST analysis succeeded.
            if parsed {
                ep.ovc_deps = Some(deps);
            }
        }

        // 3b. Lower `dfdl:setVariable` value expressions (pre-compiled AST, braced `{ expr }`, or static literal).
        for (sv_idx, (_, ast_opt, raw)) in term.properties.set_variables_compiled.iter().enumerate()
        {
            let sv_origin = ExprOrigin::SetVariable(sv_idx);
            // Analyze pre-compiled AST first, then braced `{ expr }` fallback, else treat as static literal.
            let (deps, parsed, entry_ast) = if let Some(ast) = ast_opt {
                // Pre-compiled `setVariable` expression AST.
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
                    // Raw `{ expr }` parsed cleanly during Semantic IR lowering.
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
                    // Unparseable `setVariable` expression marks this term for conservative `Unknown`.
                    if let Some(u) = unparsed_unparse_flags.get_mut(slot) {
                        *u = true;
                    }
                    sp.has_unknown_dep = true;
                    (ExprDependencies::default(), false, None)
                }
            } else {
                // Static string/numeric literal requires no expression AST or dynamic dependencies.
                (ExprDependencies::default(), true, None)
            };
    // Merge `setVariable` expression dependencies into the term's `SuspensionPlan`.
            // Upgrade schema-wide start-bit requirement if `setVariable` uses length fns or fails parse.
            record_start_bits(&deps, parsed, &mut start_bits_req);
            extend_unique(&mut sp.reads_vars, &deps.var_reads);
            sp.uses_length_fn |= deps.uses_length_fn;
            sp.has_unknown_dep |= deps.has_unknown_path_dep
                || deps.has_unresolved_var_read
                || deps.has_unparsed_subexpr
                || deps.uses_dynamic_property_fn;
            // Collect non-backward path targets referenced by this `setVariable` expression.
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
            // Extract optional 1-based XML source line from `CompiledTerm.properties.ext`.
            let eid = ExprId(expr_inventory.len() as u32);
            let source_line = term
                .properties
                .ext
                .as_deref()
                .and_then(|e| e.set_variable_lines.get(sv_idx).copied().flatten())
                .and_then(|l| u32::try_from(l).ok());
            // Lower eligible fast-path opcode against the term's in-scope namespaces.
            let bound_op = lower_bound_expr_op(
                entry_ast.as_ref(),
                root_element_id,
                terms,
                &term.properties.in_scope_namespaces,
                variable_map,
            );
            // Append `setVariable` entry and preserve 1:1 index alignment in `ep.set_var_deps`.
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
            // Bind O(1) `SetVariable(sv_idx)` handle and record dependencies for Pass 4.
            ep.expr_ids.push(eid);
            ep.record_direct_handle(sv_origin, eid);
            ep.set_var_deps.push(deps);
        }

        // 3c. Lower all remaining dynamic properties, escape-scheme properties, and annotation statements.
        let collected = collect_term_dynamic_and_statement_exprs(term);
        for (origin, ast_opt, parsed) in collected {
            // Determine whether this origin executes during unparsing and resolve its lexical scope.
            let affects_unparse = origin.affects_unparse_suspension();
            let prop_key = origin.property_key_name();
            // Property-backed expressions use their binding's lexical namespaces; statements use term scope.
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
                // Unparsed expression retains empty dependencies while `parsed == false` flags `Unknown`.
                ExprDependencies::default()
            };
            record_start_bits(&deps, parsed, &mut start_bits_req);
            // Unparse-affecting parse failures must degrade suspension analysis for `term`.
            if !parsed && affects_unparse {
                if let Some(u) = unparsed_unparse_flags.get_mut(slot) {
                    *u = true;
                }
                sp.has_unknown_dep = true;
            }
            // Record `BoundExprOp` fast path and push inventory entry; `uses_length_fn` applies
            // across all origins while `reads_vars`/`forward_target_nodes` only track unparse ones.
            extend_unique(&mut ep.dynamic_prop_var_reads, &deps.var_reads);
            ep.dynamic_prop_has_length_fn |= deps.uses_length_fn;
            sp.uses_length_fn |= deps.uses_length_fn;

            // Only unparse-participating expressions feed into `SuspensionPlan` forward/unknown sets.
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
                // Record candidate downstream/enclosing targets for suspension readiness checks.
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
                // Retain full `ExprDependencies` for Pass 4 `deps_suspension_requirement` evaluation.
                if let Some(dyn_list) = dyn_unparse_deps_per_term.get_mut(slot) {
                    dyn_list.push(deps.clone());
                }
            }

    // Pass 3c: lower remaining dynamic properties and annotation statements.
            // Record `ns_override` and XML `source_line` (via PropertyStore or NVI statement table).
            let eid = ExprId(expr_inventory.len() as u32);
            // Omit `ns_env` override when the origin uses the owner's own lexical namespace scope.
            let ns_override = (!origin_ns.is_empty()
                && origin_ns != term.properties.in_scope_namespaces.as_slice())
            .then(|| origin_ns.to_vec());
            // Prefer property-store source line; fall back to `NewVariableInstance` statement lines.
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
            // Lower eligible hot-path opcode (`Literal`, `VarSlotLoad`, `LookAheadU64`, `SelfEqLiteral`).
            let bound_op = lower_bound_expr_op(
                ast_opt.as_ref(),
                root_element_id,
                terms,
                origin_ns,
                variable_map,
            );
            // Register expression entry and bind both `expr_ids` and any O(1) handle on `TermExprPlan`.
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
            // Append to term inventory list and wire direct O(1) slot if applicable.
            ep.expr_ids.push(eid);
            ep.record_direct_handle(origin, eid);
        }
    }

    // Pass 4: bounded fixed-point propagation for 3-state suspension reachability & subtree metadata.
    // Start every term at `NotRequired` and join dependencies upward monotonically.
    let mut suspension_reqs = vec![Requirement::NotRequired; slot_len];
    let mut changed = true;
    let mut iterations = 0usize;
    // Iterate until no term's requirement or subtree dependency summary grows, capped at `MAX_COMPILE_FIXED_POINT_ITERS`.
    while changed && iterations < MAX_COMPILE_FIXED_POINT_ITERS {
        changed = false;
        iterations = iterations.saturating_add(1);
        for term in terms {
            let slot = term.id.0 as usize;
            // Seed with `Unknown` if any unparse-affecting expression on this term failed to parse.
            let mut term_req = if unparsed_unparse_flags.get(slot).copied().unwrap_or(false) {
                Requirement::Unknown
            } else {
                Requirement::NotRequired
            };
            // Join suspension requirements from OVC, `setVariable`, and dynamic unparse properties.
            if let Some(ep) = expr_plans.get_mut(slot) {
                // OVC expression suspension requirement (also back-populates `has_forward_length_dep`).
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
                // `dfdl:setVariable` expression suspension requirements.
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
                // Any dynamic framing/representation property with forward/unknown deps suspends the term.
                if ep.dynamic_prop_has_forward_dep {
                    term_req = term_req.join(Requirement::Required);
                }
            }
            // Individual unparse-affecting dynamic properties and `newVariableInstance` defaults.
            if let Some(dyn_deps) = dyn_unparse_deps_per_term.get_mut(slot) {
                // Re-evaluate each unparse-affecting dynamic dependency against updated `suspension_reqs`.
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

            // Propagate child suspension requirements and subtree dependency sets upward to parent.
            let children: Vec<NodeId> = match &term.kind {
                // Complex elements inherit from their complex-type group; simple elements are leaves.
                TermKind::Element(el) => match el.type_ir {
                    CompiledType::Complex(cid) => alloc::vec![cid],
                    CompiledType::Simple(_) => Vec::new(),
                },
                // Sequences aggregate across all member terms.
                TermKind::Sequence(seq) => seq.members.clone(),
                // Choices aggregate across all alternative branches.
                TermKind::Choice(ch) => ch.branches.clone(),
                // Group references inherit directly from the referenced model group.
                TermKind::GroupRef(gid) => alloc::vec![*gid],
            };
            // Merge child suspension status and subtree dependency closures into parent's `SuspensionPlan`.
            for child_id in children {
                let cslot = child_id.0 as usize;
                // Join child's current suspension requirement into `term_req`.
                let child_req = suspension_reqs
                    .get(cslot)
                    .copied()
                    .unwrap_or(Requirement::Unknown);
                term_req = term_req.join(child_req);
                // Snapshot child subtree sets before borrowing `suspensions[slot]` mutably.
                // Child variable reads that can suspend the parent subtree.
                let child_reads = suspensions
                    .get(cslot)
                    .map(|cs| cs.reads_vars.clone())
                    .unwrap_or_default();
                // Child downstream/enclosing targets awaited by the parent subtree.
                let child_targets = suspensions
                    .get(cslot)
                    .map(|cs| cs.forward_target_nodes.clone())
                    .unwrap_or_default();
                // Propagate length-function usage and unknown-dependency markers upward.
                let child_uses_len = suspensions.get(cslot).is_some_and(|cs| cs.uses_length_fn);
                let child_unk = suspensions.get(cslot).is_some_and(|cs| cs.has_unknown_dep);
                if let Some(sp) = suspensions.get_mut(slot) {
                    let prev_r = sp.reads_vars.len();
                    let prev_t = sp.forward_target_nodes.len();
                    let prev_u = sp.uses_length_fn;
                    let prev_k = sp.has_unknown_dep;
                    // Merge child's variable reads, forward targets, length flag, and unknown flag.
                    extend_unique(&mut sp.reads_vars, &child_reads);
                    extend_unique(&mut sp.forward_target_nodes, &child_targets);
                    sp.uses_length_fn |= child_uses_len;
                    sp.has_unknown_dep |= child_unk;
                    // Mark fixed-point dirty if any subtree summary grew or flipped to `true`.
                    if sp.reads_vars.len() != prev_r
                        || sp.forward_target_nodes.len() != prev_t
                        || sp.uses_length_fn != prev_u
                        || sp.has_unknown_dep != prev_k
                    {
                        changed = true;
                    }
                }
            }

        // Update monotonic 3-state suspension lattice for `term` and sync boolean shortcut.
            if let Some(cur) = suspension_reqs.get_mut(slot) {
                // Monotonic join ensures requirements never regress across fixed-point iterations.
                let next = cur.join(term_req);
                if next != *cur {
                    *cur = next;
                    changed = true;
                }
            }
            // Mirror finalized lattice state onto the term's `SuspensionPlan` record.
            if let Some(sp) = suspensions.get_mut(slot) {
                let req = suspension_reqs
                    .get(slot)
                    .copied()
                    .unwrap_or(Requirement::Unknown);
                // Keep `can_suspend_refined` strictly synchronized with `suspension_req.is_needed()`.
                sp.suspension_req = req;
                sp.can_suspend_refined = req.is_needed();
            }
        }
    }

    // If the fixed-point iteration cap was reached without converging, degrade all unproven terms
    // conservatively to `Requirement::Unknown` rather than leaving stale `NotRequired` flags.
    if changed {
        // Unconverged suspension analysis also prevents proving `unparsed_start_bits_req` unnecessary.
        start_bits_req = start_bits_req.join(Requirement::Unknown);
        for (slot, sp) in suspensions.iter_mut().enumerate() {
            let cur = suspension_reqs
                .get(slot)
                .copied()
                .unwrap_or(Requirement::Unknown);
            // Preserve `Required` where already proven; upgrade `NotRequired` to `Unknown`.
            let degraded = cur.join(Requirement::Unknown);
            // Sync `suspension_req`, boolean shortcut, and unknown-dependency flag together.
            sp.suspension_req = degraded;
            sp.can_suspend_refined = degraded.is_needed();
            sp.has_unknown_dep = true;
        }
    }

    // Assemble finalized expression plans, suspension plans, inventory, and start-bit requirement.
    // Every returned vector aligns 1:1 with `0..slot_len`, except `expr_inventory` (`0..N`).
    Ok(LoweredExprPlans {
        expr_plans,
        suspensions,
        expr_inventory,
        unparsed_start_bits_req: start_bits_req,
    })
}
