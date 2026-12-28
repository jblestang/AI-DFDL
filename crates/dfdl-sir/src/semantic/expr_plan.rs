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
use alloc::vec::Vec;

use crate::types::NodeId;
use dfdl_core::expr::ast::ExprAst;
pub use dfdl_core::expr::variables::VarSlot;
use dfdl_infoset::value::{DfdlSimpleType, DfdlValue};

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
/// with a single discriminated representation whose dynamic variant always carries a bound
/// [`ExprId`] by construction (`AUD-21`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuntimeValue<T> {
    /// Static constant property value resolved entirely at schema compile time.
    Static(T),
    /// Runtime-evaluated expression referencing a concrete [`ExprId`] in `SemanticSchema`.
    Dynamic(ExprId),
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

    /// Returns the bound [`ExprId`] handle when this property is dynamic.
    ///
    /// # Returns
    ///
    /// `Some(ExprId)` for dynamic expressions; `None` for static constants.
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
            Self::Dynamic(id) => Some(id),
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

/// Closed set of DFDL properties that may carry runtime `{ expr }` expressions in SIR.
///
/// Replaces stringly-typed `ExprOrigin::DynamicProperty(&'static str)` and
/// `ExprOrigin::EscapeScheme(&'static str)` keys with a single `Copy` enum fitting inside a
/// 16-bit [`DynamicPropMask`] bitfield on `FramingPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DynamicPropertyKey {
    /// `dfdl:encoding`
    Encoding,
    /// `dfdl:byteOrder`
    ByteOrder,
    /// `dfdl:binaryFloatRep`
    BinaryFloatRep,
    /// `dfdl:initiator`
    Initiator,
    /// `dfdl:terminator`
    Terminator,
    /// `dfdl:separator`
    Separator,
    /// `dfdl:outputNewLine`
    OutputNewLine,
    /// `dfdl:textBooleanTrueRep`
    TextBooleanTrueRep,
    /// `dfdl:textBooleanFalseRep`
    TextBooleanFalseRep,
    /// `dfdl:textStandardDecimalSeparator`
    TextStandardDecimalSeparator,
    /// `dfdl:textStandardGroupingSeparator`
    TextStandardGroupingSeparator,
    /// `dfdl:textStandardExponentRep`
    TextStandardExponentRep,
    /// `dfdl:calendarLanguage`
    CalendarLanguage,
    /// `dfdl:calendarTimeZone`
    CalendarTimeZone,
    /// `dfdl:escapeCharacter`
    EscapeCharacter,
    /// `dfdl:escapeEscapeCharacter`
    EscapeEscapeCharacter,
}

impl DynamicPropertyKey {
    /// Returns the canonical DFDL property name string.
    #[inline]
    #[must_use]
    pub const fn as_dfdl_name(self) -> &'static str {
        match self {
            Self::Encoding => "encoding",
            Self::ByteOrder => "byteOrder",
            Self::BinaryFloatRep => "binaryFloatRep",
            Self::Initiator => "initiator",
            Self::Terminator => "terminator",
            Self::Separator => "separator",
            Self::OutputNewLine => "outputNewLine",
            Self::TextBooleanTrueRep => "textBooleanTrueRep",
            Self::TextBooleanFalseRep => "textBooleanFalseRep",
            Self::TextStandardDecimalSeparator => "textStandardDecimalSeparator",
            Self::TextStandardGroupingSeparator => "textStandardGroupingSeparator",
            Self::TextStandardExponentRep => "textStandardExponentRep",
            Self::CalendarLanguage => "calendarLanguage",
            Self::CalendarTimeZone => "calendarTimeZone",
            Self::EscapeCharacter => "escapeCharacter",
            Self::EscapeEscapeCharacter => "escapeEscapeCharacter",
        }
    }

    /// Parses a canonical DFDL property name into its [`DynamicPropertyKey`].
    #[inline]
    #[must_use]
    pub fn from_dfdl_name(name: &str) -> Option<Self> {
        match name {
            "encoding" => Some(Self::Encoding),
            "byteOrder" => Some(Self::ByteOrder),
            "binaryFloatRep" => Some(Self::BinaryFloatRep),
            "initiator" => Some(Self::Initiator),
            "terminator" => Some(Self::Terminator),
            "separator" => Some(Self::Separator),
            "outputNewLine" => Some(Self::OutputNewLine),
            "textBooleanTrueRep" => Some(Self::TextBooleanTrueRep),
            "textBooleanFalseRep" => Some(Self::TextBooleanFalseRep),
            "textStandardDecimalSeparator" => Some(Self::TextStandardDecimalSeparator),
            "textStandardGroupingSeparator" => Some(Self::TextStandardGroupingSeparator),
            "textStandardExponentRep" => Some(Self::TextStandardExponentRep),
            "calendarLanguage" => Some(Self::CalendarLanguage),
            "calendarTimeZone" => Some(Self::CalendarTimeZone),
            "escapeCharacter" => Some(Self::EscapeCharacter),
            "escapeEscapeCharacter" => Some(Self::EscapeEscapeCharacter),
            _ => None,
        }
    }

    /// Returns the single-bit mask corresponding to this property in [`DynamicPropMask`].
    #[inline]
    #[must_use]
    pub const fn bit(self) -> u16 {
        match self {
            Self::Encoding => 1 << 0,
            Self::ByteOrder => 1 << 1,
            Self::BinaryFloatRep => 1 << 2,
            Self::Initiator => 1 << 3,
            Self::Terminator => 1 << 4,
            Self::Separator => 1 << 5,
            Self::OutputNewLine => 1 << 6,
            Self::TextBooleanTrueRep => 1 << 7,
            Self::TextBooleanFalseRep => 1 << 8,
            Self::TextStandardDecimalSeparator => 1 << 9,
            Self::TextStandardGroupingSeparator => 1 << 10,
            Self::TextStandardExponentRep => 1 << 11,
            Self::CalendarLanguage => 1 << 12,
            Self::CalendarTimeZone => 1 << 13,
            Self::EscapeCharacter => 1 << 14,
            Self::EscapeEscapeCharacter => 1 << 15,
        }
    }
}

/// Compact 16-bit presence mask for remaining non-folded [`DynamicPropertyKey`] expressions on a term.
///
/// Enables O(1) short-circuit checks (`!term.framing.dynamic_props.contains(key)`) before
/// inspecting `TermExprPlan` or `expr_inventory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct DynamicPropMask(u16);

impl DynamicPropMask {
    /// Empty mask indicating no dynamic properties remain on the term.
    pub const EMPTY: Self = Self(0);

    /// Returns `true` when no dynamic property expression bit is set.
    #[inline]
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` when `key` has a live dynamic expression on this term.
    #[inline]
    #[must_use]
    pub const fn contains(self, key: DynamicPropertyKey) -> bool {
        (self.0 & key.bit()) != 0
    }

    /// Sets the bit for `key`.
    #[inline]
    pub const fn insert(&mut self, key: DynamicPropertyKey) {
        self.0 |= key.bit();
    }

    /// Clears the bit for `key`.
    #[inline]
    pub const fn remove(&mut self, key: DynamicPropertyKey) {
        self.0 &= !key.bit();
    }

    /// Returns `true` when any bit is set in both masks.
    #[inline]
    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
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
    /// Dynamic formatting, delimiting, or escape-scheme property identified by [`DynamicPropertyKey`].
    DynamicProperty(DynamicPropertyKey),
}

impl ExprOrigin {
    /// Returns the DFDL [`PropertyKeyName`](dfdl_core::expr::PropertyKeyName) corresponding to this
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
    pub fn property_key_name(self) -> Option<dfdl_core::expr::PropertyKeyName> {
        use dfdl_core::expr::{PropertyKey, PropertyKeyName};
        match self {
            // Fast-path well-known enum variants avoid string parsing.
            Self::OutputValueCalc => Some(PropertyKeyName::Known(PropertyKey::OutputValueCalc)),
            Self::InputValueCalc => Some(PropertyKeyName::Known(PropertyKey::InputValueCalc)),
            Self::Length => Some(PropertyKeyName::Known(PropertyKey::Length)),
            Self::OccursCount => Some(PropertyKeyName::Known(PropertyKey::OccursCount)),
            Self::ChoiceDispatchKey => Some(PropertyKeyName::Known(PropertyKey::ChoiceDispatchKey)),
            Self::Discriminator => Some(PropertyKeyName::parse("discriminator")),
            Self::DiscriminatorMessage => Some(PropertyKeyName::parse("discriminatorMessage")),
            Self::DynamicProperty(key) => Some(PropertyKeyName::parse(key.as_dfdl_name())),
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

/// Compile-time expression, nil, or calendar error deferred to runtime evaluation.
///
/// Preserves DFDL lazy SDE semantics (untaken choice/optional branches must not fail eagerly
/// during schema lowering) and exact [`dfdl_types::SdeKind`] error taxonomy without requiring
/// runtime engines to re-parse raw schema strings.
///
/// # Normative References
///
/// - [DFDL 1.0 §2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570022) (Schema Definition Errors)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeferredExprError {
    /// Structured Schema Definition Error subcategory.
    pub kind: dfdl_types::SdeKind,
    /// Exact diagnostic message recorded during HIR-to-SIR lowering.
    pub message: alloc::boxed::Box<str>,
}

impl DeferredExprError {
    /// Creates a new deferred SDE from a structured `SdeKind` and message string.
    ///
    /// # Arguments
    ///
    /// - `kind`: Structured SDE classification.
    /// - `message`: Diagnostic message string.
    #[inline]
    #[must_use]
    pub fn new(kind: dfdl_types::SdeKind, message: impl Into<alloc::boxed::Box<str>>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// Captures a `DFDLError` as a `DeferredExprError`, preserving its `SdeKind` when it is
    /// already a `SchemaDefinition` error and otherwise using `default_kind`.
    ///
    /// # Arguments
    ///
    /// - `err`: Error returned during compile-time lowering or validation.
    /// - `default_kind`: Fallback `SdeKind` if `err` did not carry a `SchemaDefinition` class.
    #[inline]
    #[must_use]
    pub fn from_dfdl_error(
        err: &dfdl_types::error::DFDLError,
        default_kind: dfdl_types::SdeKind,
    ) -> Self {
        let kind = match err.class() {
            dfdl_types::ErrorClass::SchemaDefinition(k) => k,
            _ => default_kind,
        };
        Self {
            kind,
            message: alloc::boxed::Box::from(err.message.as_str()),
        }
    }

    /// Materializes this deferred error back into a [`dfdl_types::error::DFDLError`].
    #[inline]
    #[must_use]
    pub fn to_dfdl_error(&self) -> dfdl_types::error::DFDLError {
        dfdl_types::error::DFDLError::sde(self.kind, &self.message)
    }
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
    /// `true` when evaluating `ast` requires constructing the active infoset path/document
    /// (precomputed during lowering from `ExprAst::needs_infoset_doc`, conservatively `true` when
    /// `!parsed` so runtime never drops required context).
    pub needs_infoset_doc: bool,
    /// Deferred lowering-time SDE when compilation failed or property syntax was invalid (`SIR-01`).
    ///
    /// Preserves lazy SDE evaluation timing (untaken branches do not fail eagerly during lowering)
    /// and exact [`dfdl_types::SdeKind`] taxonomy without runtime `parse_expr()` calls.
    pub deferred_error: Option<alloc::boxed::Box<DeferredExprError>>,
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
    #[doc(hidden)]
    pub fn record_direct_handle(&mut self, origin: ExprOrigin, id: ExprId) {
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
            ExprOrigin::DynamicProperty(DynamicPropertyKey::Initiator) => {
                self.initiator_expr = Some(id)
            }
            ExprOrigin::DynamicProperty(DynamicPropertyKey::Terminator) => {
                self.terminator_expr = Some(id)
            }
            ExprOrigin::DynamicProperty(DynamicPropertyKey::Separator) => {
                self.separator_expr = Some(id)
            }
            ExprOrigin::DynamicProperty(DynamicPropertyKey::Encoding) => {
                self.encoding_expr = Some(id)
            }
            ExprOrigin::DynamicProperty(DynamicPropertyKey::ByteOrder) => {
                self.byte_order_expr = Some(id)
            }
            ExprOrigin::DynamicProperty(DynamicPropertyKey::BinaryFloatRep) => {
                self.binary_float_rep_expr = Some(id)
            }
            ExprOrigin::Assert(idx) => {
                // Grow `(test_expr, message_expr)` pairs up to `idx + 1` before writing.
                if idx >= self.assert_exprs.len() {
                    self.assert_exprs
                        .resize(idx.saturating_add(1), (None, None));
                }
                // Bind the test expression into tuple element `.0`.
                if let Some(slot) = self.assert_exprs.get_mut(idx) {
                    slot.0 = Some(id);
                }
            }
            ExprOrigin::AssertMessage(idx) => {
                // Grow `(test_expr, message_expr)` pairs up to `idx + 1` so message may precede test.
                if idx >= self.assert_exprs.len() {
                    self.assert_exprs
                        .resize(idx.saturating_add(1), (None, None));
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
            ExprOrigin::DynamicProperty(_) => {}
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
            ExprOrigin::DynamicProperty(DynamicPropertyKey::Initiator) => Some(self.initiator_expr),
            ExprOrigin::DynamicProperty(DynamicPropertyKey::Terminator) => {
                Some(self.terminator_expr)
            }
            ExprOrigin::DynamicProperty(DynamicPropertyKey::Separator) => Some(self.separator_expr),
            ExprOrigin::DynamicProperty(DynamicPropertyKey::Encoding) => Some(self.encoding_expr),
            ExprOrigin::DynamicProperty(DynamicPropertyKey::ByteOrder) => {
                Some(self.byte_order_expr)
            }
            ExprOrigin::DynamicProperty(DynamicPropertyKey::BinaryFloatRep) => {
                Some(self.binary_float_rep_expr)
            }
            // Indexed statement arrays: out-of-bounds index yields `Some(None)` cleanly.
            ExprOrigin::Assert(idx) => Some(self.assert_exprs.get(idx).and_then(|p| p.0)),
            ExprOrigin::AssertMessage(idx) => Some(self.assert_exprs.get(idx).and_then(|p| p.1)),
            ExprOrigin::SetVariable(idx) => Some(self.set_var_exprs.get(idx).copied().flatten()),
            ExprOrigin::NewVariableInstance(idx) => {
                Some(self.nvi_exprs.get(idx).copied().flatten())
            }
            // Signal caller to fall back to scanning `self.expr_ids` for rare/escape properties.
            ExprOrigin::DynamicProperty(_) => None,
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
    #[doc(hidden)]
    pub fn empty_for_lowering() -> Self {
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
#[doc(hidden)]
pub fn unwrap_trace_ast(mut ast: &ExprAst) -> &ExprAst {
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
