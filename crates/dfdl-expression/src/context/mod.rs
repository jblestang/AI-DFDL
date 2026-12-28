//! Evaluation context for DFDL expressions.
//!
//! This module defines `ExprContext` and its supporting types (`ContentLengthCacheKey`,
//! `ContentLengthCache`, and `PropertyEvalFrame`), which carry all runtime state needed
//! to evaluate DFDL XPath-like expressions during both parsing and unparsing.
//!
//! # Architecture Role
//! Expression evaluation in `dfdl-core` is pure with respect to the context borrow (`&ExprContext`):
//! - Infoset navigation resolves paths against either a finalized `InfosetDocument` (`doc`)
//!   or an in-progress `InfosetBuilder` (`builder`), with `doc` taking precedence when both exist.
//! - Schema metadata (`schema`, `current_term_id`, `in_scope_namespaces`,
//!   `unqualified_path_step_policy`) supports lazy `dfdl:property(...)` lookups and
//!   namespace-aware path resolution without retaining mutable schema pointers.
//! - Phase-specific hooks support parsing (`lookahead_fn`, `enclosing_lengths`,
//!   `current_bit_pos`) and unparsing (`ovc_values`, `content_length_cache`,
//!   `unparsed_start_bits`, `is_parsing = false`).
//!
//! # Key Invariants
//! - Recursion depth (`depth`) increases monotonically via `ExprContext::derive_for_path`
//!   using saturating addition and is bounded by `MAX_EVAL_DEPTH`.
//! - `evaluating_length_expr` is cleared (`false`) on contexts derived for a different path
//!   so self-length circularity checks only apply to the element currently computing its
//!   own `dfdl:length`.
//! - `active_property` forms a zero-allocation, stack-linked list of `PropertyEvalFrame`
//!   nodes used to detect circular `dfdl:property(...)` references.
//! - Array occurrence indices (`occurs_index`) are 1-based per XPath/DFDL convention, while
//!   bitstream positions (`current_bit_pos`, `unparsed_start_bits`, `start_bit_offset`) are
//!   0-based bit offsets.
//!
//! # Normative References
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
//! - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)

extern crate alloc;

/// Extensible registry for user-defined functions (`UserDefinedFunction`) and providers.
pub mod registry;
/// In-crate test fixtures verifying UDF and namespace provider registration and dispatch.
#[cfg(test)]
pub(crate) mod test_udfs;
use alloc::string::String;

use dfdl_core::expr::path::InfosetPath;
use dfdl_core::infoset::{
    InfosetArena, InfosetArenaQueryExt, InfosetBuilderQueryExt, InfosetDocumentQueryExt,
    InfosetNodeRef,
};
use dfdl_infoset::tree::{InfosetDocument, InfosetElement};
use dfdl_infoset::value::DfdlValue;
use dfdl_types::error::DFDLResult;

/// Maximum expression evaluation recursion depth permitted before aborting.
///
/// Enforced during nested expression evaluation and `derive_for_path` transitions to
/// prevent unbounded recursion and stack overflow in cyclic or deeply nested schemas.
///
/// # Normative References
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
pub const MAX_EVAL_DEPTH: usize = 64;

/// Composite memoization key for unparser content/value length measurement.
///
/// Used by `measure_element_content_bits_ex` to cache bit-length measurements across
/// repeated `dfdl:contentLength` and `dfdl:valueLength` evaluations when neither the
/// target element subtree nor the relevant unparser environment has changed.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ContentLengthCacheKey {
    /// Target `InfosetElement` pointer cast to `usize` (stable within an evaluation pass).
    ///
    /// Distinguishes distinct element instances that happen to share identical subtree values.
    pub elem_ptr: usize,
    /// Compiled schema term `NodeId` raw index (`u32`) for the measured element.
    pub term_id: u32,
    /// Whether unused alignment, skip, or framing padding bits are included in the length.
    ///
    /// `true` corresponds to `dfdl:contentLength`; `false` corresponds to `dfdl:valueLength`.
    pub include_element_unused: bool,
    /// 0-based bit offset where the element begins in the unparser output stream.
    ///
    /// Included because alignment fill bits depend on the starting bit alignment modulo 8.
    pub start_bit_offset: usize,
    /// 1-based array occurrence index active during measurement (`dfdl:occursIndex()`).
    pub occurs_index: usize,
    /// Whether measurement was performed while positioned inside an array element context.
    pub in_array_context: bool,
    /// 64-bit FNV-1a hash of the element's path, current state/value, and descendant subtree.
    pub state_hash: u64,
    /// 64-bit FNV-1a hash of visible variable bindings, `ovc_values`, and `unparsed_start_bits`.
    pub env_hash: u64,
}

/// Evaluation context for content- and value-length measurement during parsing and unparsing.
#[derive(Clone, Copy)]
pub struct MeasurementRequest<'a> {
    /// Compiled semantic schema containing term definitions, encodings, and codec plans.
    pub schema: &'a dfdl_sir::semantic::SemanticSchema,
    /// Optional root infoset document used to evaluate cross-element XPath expressions.
    pub doc: Option<&'a InfosetDocument>,
    /// Target infoset element whose content or value length is being measured.
    pub elem: &'a InfosetElement,
    /// Absolute infoset path to `elem`, used for term lookup and relative path navigation.
    pub path: &'a InfosetPath,
    /// Optional active variable bindings visible at the measurement site.
    pub vmap: Option<&'a dfdl_core::expr::variables::VariableMap>,
    /// Optional shared memoization cache keyed by `ContentLengthCacheKey`.
    pub cache: Option<&'a core::cell::RefCell<ContentLengthCache>>,
    /// Selects between content length (`true`) and value length (`false`).
    pub include_element_unused: bool,
    /// 0-based bit offset in the output stream where `elem` begins.
    pub start_bit_offset: usize,
    /// 1-based occurrence index (`dfdl:occursIndex()`) active when measuring array items.
    pub occurs_index: usize,
    /// Whether measurement is occurring inside an array context for `dfdl:occursIndex()`.
    pub in_array_context: bool,
    /// Pre-evaluated `dfdl:outputValueCalc` values keyed by infoset path string.
    pub ovc_values: Option<&'a alloc::collections::BTreeMap<alloc::string::String, DfdlValue>>,
    /// Recorded 0-based start bit positions of already-unparsed elements.
    pub unparsed_start_bits: Option<&'a alloc::collections::BTreeMap<alloc::string::String, usize>>,
    /// Active XML namespace prefix-to-URI bindings inherited from enclosing scopes.
    pub in_scope_namespaces: &'a [(alloc::string::String, alloc::string::String)],
    /// Optional custom DFDL extension function registry for expression evaluation.
    pub function_registry: Option<&'a registry::FunctionRegistry>,
    /// Optional DFDL layer transform registry for layered sequences.
    pub layer_registry: Option<&'a dfdl_core::kernel::layer::LayerRegistry>,
    /// Optional caller `ResourceLimits` propagated into speculative measurement sub-engines (`AUD-H08`).
    pub limits: Option<dfdl_types::limits::ResourceLimits>,
    /// Current unparser recursion nesting depth when invoking measurement (`AUD-H08`).
    pub nesting_depth: usize,
    /// Head of the stack-linked `MeasureEvalFrame` chain for cycle detection (`AUD2-F03`).
    pub active_measure: Option<&'a MeasureEvalFrame<'a>>,
}

/// Dependency-inversion hook allowing `dfdl-unparser` (or another length engine) to supply
/// schema-aware content/value length measurement to `dfdl-core` expression evaluation without
/// creating an upward `expr -> unparser` dependency.
pub trait ContentLengthMeasurer {
    /// Measures an element's rendered content or value length in bits.
    fn measure_element_content_bits(&self, req: &MeasurementRequest<'_>) -> DFDLResult<usize>;

    /// Measures an element's rendered content or value length in characters.
    fn measure_element_content_chars(&self, req: &MeasurementRequest<'_>) -> DFDLResult<usize>;
}

/// Ordered memoization cache mapping `ContentLengthCacheKey` entries to measured lengths in bits.
///
/// Uses `BTreeMap` rather than `HashMap` to remain `alloc`-only (`no_std` compatible) and
/// avoid extra hashing of an already pre-hashed composite key.
pub type ContentLengthCache = alloc::collections::BTreeMap<ContentLengthCacheKey, usize>;

/// Intrusive stack-linked frame tracking active `dfdl:outputValueCalc` evaluations
/// for zero-allocation circular dependency detection (`AUD2-F04`).
pub(crate) struct OvcEvalFrame<'a> {
    /// Raw `NodeId` of the term whose `dfdl:outputValueCalc` expression is active.
    pub term_id: u32,
    /// Canonical infoset path of the active `dfdl:outputValueCalc` element.
    pub path: &'a InfosetPath,
    /// Link to the enclosing `OvcEvalFrame` on the call stack, or `None` at the root.
    pub prev: Option<&'a OvcEvalFrame<'a>>,
}

/// Intrusive stack-linked frame tracking active `dfdl:contentLength` / `dfdl:valueLength`
/// measurements to detect true self-referential cycles immediately without heap allocation (`AUD2-F03`).
pub struct MeasureEvalFrame<'a> {
    /// Address of the `InfosetElement` currently being measured.
    pub elem_ptr: usize,
    /// Raw `NodeId` of the semantic term being measured.
    pub term_id: u32,
    /// `true` for `dfdl:contentLength`, `false` for `dfdl:valueLength`.
    pub include_element_unused: bool,
    /// Link to the enclosing `MeasureEvalFrame` on the call stack, or `None` at the root.
    pub prev: Option<&'a MeasureEvalFrame<'a>>,
}

/// Intrusive stack-linked frame tracking active `dfdl:property(...)` lookups.
///
/// Each recursive `dfdl:property($propertyName)` evaluation pushes a `PropertyEvalFrame` on
/// the Rust call stack and links it to `ExprContext::active_property`. Walking `prev`
/// detects genuine property reference cycles (such as `A -> B -> A`) and enforces the
/// property lookup depth cap without heap allocation or false-positive depth rejections
/// from unrelated expression nesting.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
pub(crate) struct PropertyEvalFrame<'a> {
    /// Name of the DFDL property currently being evaluated by `dfdl:property(...)`.
    pub name: &'a str,
    /// Link to the enclosing `PropertyEvalFrame` on the call stack, or `None` at the root.
    pub prev: Option<&'a PropertyEvalFrame<'a>>,
}

/// Immutable evaluation environment passed through DFDL expression evaluation.
///
/// Bundles the active Infoset view (`doc` or `builder`), current evaluation node path,
/// lexical variable scopes, compiled schema metadata, namespace bindings, phase flags,
/// circularity guards, and parse/unparse runtime hooks. Derived child contexts can be
/// created cheaply by copying references and overriding only the path or active frame.
///
/// # Normative References
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
pub struct ExprContext<'a> {
    /// Optional reference to the finalized `InfosetDocument` for post-parse or unparse queries.
    ///
    /// Takes precedence over `builder` when both `doc` and `builder` are present.
    pub doc: Option<&'a InfosetDocument>,
    /// Optional reference to the active `InfosetBuilder` for zero-copy lookups during parsing.
    ///
    /// Queried only when `doc` is `None`; includes open (in-progress) elements on the stack.
    pub builder: Option<&'a dfdl_core::infoset::InfosetBuilder>,
    /// Optional reference to a flat [`InfosetArena`] for zero-copy parse/unparse queries.
    ///
    /// Queried when both `doc` and `builder` are `None`.
    pub arena: Option<&'a InfosetArena>,
    /// Current node path in the Infoset relative to which expression paths are evaluated.
    pub current_path: &'a InfosetPath,
    /// Flat slice of local variable bindings in scope as `(variable_name, value)` pairs.
    ///
    /// Primarily used by standalone expression tests or callers without a `VariableMap`.
    pub variables: &'a [(&'a str, DfdlValue)],
    /// Optional schema-level DFDL `VariableMap` holding defined variables and their states.
    pub variable_map: Option<&'a dfdl_core::expr::variables::VariableMap>,
    /// Optional compiled `SemanticSchema` used for `dfdl:property()` lookups and term metadata.
    pub schema: Option<&'a dfdl_sir::semantic::SemanticSchema>,
    /// Current expression evaluation nesting depth (`0` at the top-level entry point).
    ///
    /// Incremented by `derive_for_path` and checked against `MAX_EVAL_DEPTH`.
    pub depth: usize,
    /// Current 1-based array iteration index returned by `dfdl:occursIndex()`.
    ///
    /// Defaults to `1`; only valid to query when `in_array_context` is `true` per DFDL §18.5.3.
    pub occurs_index: usize,
    /// Whether the current evaluation point is inside a repeating array element (`dfdl:occursIndex()`).
    pub in_array_context: bool,
    /// Processing phase indicator: `true` during parsing, `false` during unparsing.
    ///
    /// Determines whether runtime failures map to `DFDLErrorKind::Parse` or `DFDLErrorKind::Unparse`.
    pub is_parsing: bool,
    /// Optional lookahead callback reading `(bit_offset, bit_count)` bits as `u128` without advancing.
    ///
    /// Used by extension or length-inspection functions during parsing when the bitstream is readable.
    pub lookahead_fn: Option<&'a (dyn Fn(usize, usize) -> DFDLResult<u128> + 'a)>,
    /// Stack of enclosing complex elements with known explicit lengths during parsing.
    ///
    /// Each entry stores `(element_name_or_path, length_value, length_units, encoding_kind)`
    /// so nested `dfdl:valueLength` / `dfdl:contentLength` calls can resolve an enclosing element's
    /// explicit length when permitted without triggering circularity errors.
    pub enclosing_lengths: &'a [(
        String,
        usize,
        dfdl_sir::types::LengthUnits,
        dfdl_core::encoding::EncodingKind,
    )],
    /// Policy governing how unprefixed path steps match namespaced elements in expressions.
    ///
    /// Defaults to `UnqualifiedPathStepPolicy::default()` and is updated by `with_schema`.
    pub unqualified_path_step_policy: dfdl_types::types::UnqualifiedPathStepPolicy,
    /// In-scope XML namespace bindings at the expression site as `(prefix, uri)` pairs.
    ///
    /// Used for QName prefix resolution and default-namespace matching during path navigation.
    pub in_scope_namespaces: &'a [(alloc::string::String, alloc::string::String)],
    /// Precomputed `dfdl:outputValueCalc` values keyed by element path during unparsing.
    pub ovc_values: Option<&'a alloc::collections::BTreeMap<alloc::string::String, DfdlValue>>,
    /// Shared interior-mutable cache for `measure_element_content_bits_ex` during unparsing.
    pub content_length_cache: Option<&'a core::cell::RefCell<ContentLengthCache>>,
    /// Optional schema-aware content/value length measurer (e.g., `dfdl_unparser::UNPARSER_CONTENT_MEASURER`).
    pub content_length_measurer: Option<&'a dyn ContentLengthMeasurer>,
    /// Current 0-based bit position in the parser or unparser stream, if known.
    ///
    /// Supplies `dfdlx:currentPosition()` and alignment-sensitive length calculations.
    pub current_bit_pos: Option<usize>,
    /// Recorded element start positions in 0-based bits during unparsing, keyed by canonical path.
    pub unparsed_start_bits: Option<&'a alloc::collections::BTreeMap<alloc::string::String, usize>>,
    /// Active schema term `NodeId` enabling `dfdl:property()` lookups against `schema`.
    pub current_term_id: Option<dfdl_sir::types::NodeId>,
    /// Head of the stack-linked `PropertyEvalFrame` chain for `dfdl:property(...)` cycle detection.
    pub(crate) active_property: Option<&'a PropertyEvalFrame<'a>>,
    /// Head of the stack-linked `MeasureEvalFrame` chain for `dfdl:contentLength`/`dfdl:valueLength` cycle detection (`AUD2-F03`).
    pub active_measure: Option<&'a MeasureEvalFrame<'a>>,
    /// Head of the stack-linked `OvcEvalFrame` chain for `dfdl:outputValueCalc` cycle detection (`AUD2-F04`).
    pub(crate) active_ovc: Option<&'a OvcEvalFrame<'a>>,
    /// `true` while evaluating an element's own `dfdl:length` expression.
    ///
    /// Triggers a retryable Schema Definition Error if the expression queries its own
    /// `dfdl:valueLength` or `dfdl:contentLength` before the length is known (DFDL §18.5.3).
    pub evaluating_length_expr: bool,
    /// Optional context-scoped user-defined function registry; overrides the global fallback when set.
    pub function_registry: Option<&'a registry::FunctionRegistry>,
    /// Optional context-scoped Daffodil layer registry; overrides the global fallback when set.
    pub layer_registry: Option<&'a dfdl_core::kernel::layer::LayerRegistry>,
    /// Maximum abstract evaluation steps allowed before raising `ImplementationLimit`.
    pub max_work: usize,
    /// Optional caller `ResourceLimits` propagated into speculative unparser measurement (`AUD-H08`).
    pub limits: Option<dfdl_types::limits::ResourceLimits>,
    /// Active engine nesting depth propagated into speculative unparser measurement (`AUD-H08`).
    pub nesting_depth: usize,
    /// Whether proprietary `dfdlx:*` / `daf:*` extension functions are rejected at runtime (`AUD-H05`).
    pub disallow_extensions: bool,
    /// Whether `xs:dateTime($str)` truncates fractional seconds to milliseconds (`AUD-H19`).
    pub truncate_datetime_to_millis: bool,
    /// Owned step counter used by the root `ExprContext` when no parent counter is shared.
    owned_work_used: core::cell::Cell<usize>,
    /// Shared step counter borrowed from an ancestor `ExprContext` across `derive_for_path`.
    ///
    /// Sharing via `Cell<usize>` ensures predicate and sub-path evaluations are charged
    /// against the root evaluation budget instead of resetting on each copy-by-value derive.
    shared_work_used: Option<&'a core::cell::Cell<usize>>,
}

impl<'a> ExprContext<'a> {
    /// Creates a new `ExprContext` configured for parsing with default runtime state.
    ///
    /// Initializes `depth = 0`, `occurs_index = 1` (1-based), `in_array_context = false`,
    /// `is_parsing = true`, and leaves optional schema, builder, registries, and unparser
    /// caches unset (`None` or empty slices).
    ///
    /// # Arguments
    /// - `doc`: Optional finalized `InfosetDocument` to query.
    /// - `current_path`: Current evaluation node `InfosetPath` in the Infoset.
    /// - `variables`: Slice of `(name, value)` local variable bindings in scope.
    ///
    /// # Returns
    /// A newly constructed `ExprContext` ready for builder-style refinement.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    pub fn new(
        doc: Option<&'a InfosetDocument>,
        current_path: &'a InfosetPath,
        variables: &'a [(&'a str, DfdlValue)],
    ) -> Self {
        Self {
            doc,
            builder: None,
            arena: None,
            current_path,
            variables,
            variable_map: None,
            schema: None,
            depth: 0,
            occurs_index: 1,
            in_array_context: false,
            is_parsing: true,
            lookahead_fn: None,
            enclosing_lengths: &[],
            unqualified_path_step_policy: Default::default(),
            in_scope_namespaces: &[],
            ovc_values: None,
            content_length_cache: None,
            content_length_measurer: None,
            current_bit_pos: None,
            unparsed_start_bits: None,
            current_term_id: None,
            active_property: None,
            active_measure: None,
            active_ovc: None,
            evaluating_length_expr: false,
            function_registry: None,
            layer_registry: None,
            max_work: dfdl_types::limits::ResourceLimits::default().max_expression_work,
            limits: None,
            nesting_depth: 0,
            disallow_extensions: false,
            truncate_datetime_to_millis: false,
            owned_work_used: core::cell::Cell::new(0),
            shared_work_used: None,
        }
    }

    /// Creates a new `ExprContext` initialized with an active schema `VariableMap`.
    ///
    /// Identical to `ExprContext::new`, except `variable_map` is populated up front so
    /// DFDL schema variables (`$ns:varName`) resolve through `VariableMap` lookup rules.
    ///
    /// # Arguments
    /// - `doc`: Optional finalized `InfosetDocument` to query.
    /// - `current_path`: Current evaluation node `InfosetPath` in the Infoset.
    /// - `variables`: Slice of `(name, value)` local variable bindings in scope.
    /// - `variable_map`: Optional schema-level `VariableMap` containing defined variables.
    ///
    /// # Returns
    /// A newly constructed `ExprContext` configured for parsing with the supplied variable map.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    pub fn with_variable_map(
        doc: Option<&'a InfosetDocument>,
        current_path: &'a InfosetPath,
        variables: &'a [(&'a str, DfdlValue)],
        variable_map: Option<&'a dfdl_core::expr::variables::VariableMap>,
    ) -> Self {
        Self {
            doc,
            builder: None,
            arena: None,
            current_path,
            variables,
            variable_map,
            schema: None,
            depth: 0,
            occurs_index: 1,
            in_array_context: false,
            is_parsing: true,
            lookahead_fn: None,
            enclosing_lengths: &[],
            unqualified_path_step_policy: Default::default(),
            in_scope_namespaces: &[],
            ovc_values: None,
            content_length_cache: None,
            content_length_measurer: None,
            current_bit_pos: None,
            unparsed_start_bits: None,
            current_term_id: None,
            active_property: None,
            active_measure: None,
            active_ovc: None,
            evaluating_length_expr: false,
            function_registry: None,
            layer_registry: None,
            max_work: dfdl_types::limits::ResourceLimits::default().max_expression_work,
            limits: None,
            nesting_depth: 0,
            disallow_extensions: false,
            truncate_datetime_to_millis: false,
            owned_work_used: core::cell::Cell::new(0),
            shared_work_used: None,
        }
    }

    /// Configures the maximum expression evaluation work budget enforced on this context.
    ///
    /// Exceeding `max_work` AST dispatches raises a fatal `DFDLErrorKind::ImplementationLimit`.
    #[inline]
    #[must_use]
    pub fn with_max_work(mut self, max_work: usize) -> Self {
        self.max_work = max_work;
        self
    }

    /// Propagates caller `ResourceLimits` and active nesting depth into measurement sub-engines (`AUD-H08`).
    #[inline]
    #[must_use]
    pub fn with_limits_and_depth(
        mut self,
        limits: dfdl_types::limits::ResourceLimits,
        nesting_depth: usize,
    ) -> Self {
        self.max_work = limits.max_expression_work;
        self.limits = Some(limits);
        self.nesting_depth = nesting_depth;
        self
    }

    /// Enables or disables rejection of proprietary `dfdlx:*`/`daf:*` extension functions at runtime (`AUD-H05`).
    #[inline]
    #[must_use]
    pub fn with_disallow_extensions(mut self, disallow: bool) -> Self {
        self.disallow_extensions = disallow;
        self
    }

    /// Configures whether `xs:dateTime($str)` truncates fractional seconds to milliseconds (`AUD-H19`).
    #[inline]
    #[must_use]
    pub fn with_truncate_datetime_to_millis(mut self, truncate: bool) -> Self {
        self.truncate_datetime_to_millis = truncate;
        self
    }

    /// Returns the active shared (or root-owned) work-counter cell for this evaluation tree.
    #[inline]
    fn active_work_cell(&self) -> &core::cell::Cell<usize> {
        self.shared_work_used.unwrap_or(&self.owned_work_used)
    }

    /// Returns the cumulative abstract work steps charged to this evaluation tree so far.
    #[inline]
    #[must_use]
    pub fn work_used(&self) -> usize {
        self.active_work_cell().get()
    }

    /// Charges `steps` abstract evaluation steps against the shared work budget.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` when cumulative steps exceed `self.max_work`.
    #[inline]
    pub(crate) fn charge_work_n(&self, steps: usize) -> DFDLResult<()> {
        let cell = self.active_work_cell();
        let next = cell.get().saturating_add(steps);
        cell.set(next);
        if next > self.max_work {
            return Err(dfdl_types::error::DFDLError::limit_static(
                dfdl_types::LimitKind::ExpressionWork,
                "Implementation Limit: expression evaluation work limit exceeded",
            ));
        }
        Ok(())
    }

    /// Charges one abstract evaluation step against the shared work budget.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` when cumulative steps exceed `self.max_work`.
    #[inline]
    pub(crate) fn charge_work(&self) -> DFDLResult<()> {
        self.charge_work_n(1)
    }

    /// Attaches the active schema term `NodeId` for lazy `dfdl:property($propertyName)` evaluation.
    ///
    /// # Arguments
    /// - `id`: Compiled `NodeId` identifying the schema term whose properties are in scope.
    ///
    /// # Returns
    /// The updated `ExprContext` with `current_term_id` set to `Some(id)`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    #[inline]
    #[must_use]
    pub fn with_current_term(mut self, id: dfdl_sir::types::NodeId) -> Self {
        self.current_term_id = Some(id);
        self
    }

    /// Attaches recorded element start bit offsets from the unparser.
    ///
    /// # Arguments
    /// - `bits`: Optional map from canonical element path to 0-based start bit offset in the
    ///   unparser output stream.
    ///
    /// # Returns
    /// The updated `ExprContext` with `unparsed_start_bits` set to `bits`.
    #[inline]
    #[must_use]
    pub fn with_unparsed_start_bits(
        mut self,
        bits: Option<&'a alloc::collections::BTreeMap<alloc::string::String, usize>>,
    ) -> Self {
        self.unparsed_start_bits = bits;
        self
    }

    /// Marks whether this evaluation is computing an element's own `dfdl:length` expression.
    ///
    /// When `true`, nested calls to `dfdl:valueLength` or `dfdl:contentLength` on the current
    /// element are rejected as circular self-references with a retryable Schema Definition Error.
    ///
    /// # Arguments
    /// - `evaluating`: `true` when evaluating the element's `dfdl:length` property expression.
    ///
    /// # Returns
    /// The updated `ExprContext` with `evaluating_length_expr` set.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    #[inline]
    #[must_use]
    pub fn with_evaluating_length_expr(mut self, evaluating: bool) -> Self {
        self.evaluating_length_expr = evaluating;
        self
    }

    /// Returns the DFDL processing error kind (`Parse` or `Unparse`) for the active phase.
    ///
    /// # Returns
    /// `DFDLErrorKind::Parse` when `self.is_parsing` is `true`, or `DFDLErrorKind::Unparse`
    /// during unparsing.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
    #[inline]
    #[must_use]
    pub const fn processing_error_kind(&self) -> dfdl_types::error::DFDLErrorKind {
        // Select phase-specific error classification so runtime failures report Parse vs Unparse accurately.
        if self.is_parsing {
            dfdl_types::error::DFDLErrorKind::Parse
        } else {
            dfdl_types::error::DFDLErrorKind::Unparse
        }
    }

    /// Derives a child `ExprContext` targeting `path` while preserving runtime bindings and caches.
    ///
    /// Increments `depth` via `saturating_add(1)` to guard against recursive evaluation cycles,
    /// preserves phase flags, variable maps, namespaces, `active_property`, and registries,
    /// and resets `evaluating_length_expr` to `false` because the derived evaluation targets
    /// `path` (for example, a sub-expression or predicate) rather than the enclosing element's
    /// direct `dfdl:length` check.
    ///
    /// # Arguments
    /// - `path`: New current node `InfosetPath` for the derived context.
    ///
    /// # Returns
    /// A child `ExprContext` borrowing from `self` with `depth` incremented by one.
    #[must_use]
    pub(crate) fn derive_for_path<'b>(&'b self, path: &'b InfosetPath) -> ExprContext<'b> {
        ExprContext {
            doc: self.doc,
            builder: self.builder,
            arena: self.arena,
            current_path: path,
            variables: self.variables,
            variable_map: self.variable_map,
            schema: self.schema,
            depth: self.depth.saturating_add(1),
            occurs_index: self.occurs_index,
            in_array_context: self.in_array_context,
            is_parsing: self.is_parsing,
            lookahead_fn: self.lookahead_fn,
            enclosing_lengths: self.enclosing_lengths,
            unqualified_path_step_policy: self.unqualified_path_step_policy,
            in_scope_namespaces: self.in_scope_namespaces,
            ovc_values: self.ovc_values,
            content_length_cache: self.content_length_cache,
            content_length_measurer: self.content_length_measurer,
            current_bit_pos: self.current_bit_pos,
            unparsed_start_bits: self.unparsed_start_bits,
            current_term_id: self.current_term_id,
            active_property: self.active_property,
            active_measure: self.active_measure,
            active_ovc: self.active_ovc,
            evaluating_length_expr: false,
            function_registry: self.function_registry,
            layer_registry: self.layer_registry,
            max_work: self.max_work,
            limits: self.limits,
            nesting_depth: self.nesting_depth,
            disallow_extensions: self.disallow_extensions,
            truncate_datetime_to_millis: self.truncate_datetime_to_millis,
            owned_work_used: core::cell::Cell::new(0),
            // Charge all child/predicate evaluations against the root context's counter.
            shared_work_used: Some(self.active_work_cell()),
        }
    }

    /// Attaches a context-scoped `FunctionRegistry` for user-defined functions.
    ///
    /// When set, expression evaluation resolves user-defined extension functions against
    /// `registry` instead of falling back to the global registry.
    ///
    /// # Arguments
    /// - `registry`: Borrowed `FunctionRegistry` valid for the lifetime of this context.
    ///
    /// # Returns
    /// The updated `ExprContext` with `function_registry` set to `Some(registry)`.
    #[inline]
    #[must_use]
    pub fn with_function_registry(mut self, registry: &'a registry::FunctionRegistry) -> Self {
        self.function_registry = Some(registry);
        self
    }

    /// Attaches an optional context-scoped `FunctionRegistry`.
    ///
    /// Useful when propagating an optional registry handle from a parser or unparser driver
    /// without branching at the call site.
    ///
    /// # Arguments
    /// - `registry`: Optional `FunctionRegistry`; `None` restores the global fallback.
    ///
    /// # Returns
    /// The updated `ExprContext` with `function_registry` set to `registry`.
    #[inline]
    #[must_use]
    pub fn with_function_registry_opt(
        mut self,
        registry: Option<&'a registry::FunctionRegistry>,
    ) -> Self {
        self.function_registry = registry;
        self
    }

    /// Attaches an optional context-scoped `LayerRegistry`.
    ///
    /// When present, layer-related lookups resolve against `registry` instead of the
    /// global fallback registry.
    ///
    /// # Arguments
    /// - `registry`: Optional `LayerRegistry`; `None` restores the global fallback.
    ///
    /// # Returns
    /// The updated `ExprContext` with `layer_registry` set to `registry`.
    ///
    /// # Normative References
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    #[inline]
    #[must_use]
    pub fn with_layer_registry_opt(
        mut self,
        registry: Option<&'a dfdl_core::kernel::layer::LayerRegistry>,
    ) -> Self {
        self.layer_registry = registry;
        self
    }

    /// Attaches an optional schema-aware [`ContentLengthMeasurer`] hook for `dfdl:contentLength` / `dfdl:valueLength`.
    #[inline]
    #[must_use]
    pub fn with_content_length_measurer(mut self, measurer: &'a dyn ContentLengthMeasurer) -> Self {
        self.content_length_measurer = Some(measurer);
        self
    }

    /// Attaches the active stack-linked [`MeasureEvalFrame`] chain for cycle detection (`AUD2-F03`).
    #[inline]
    #[must_use]
    pub fn with_active_measure(mut self, frame: Option<&'a MeasureEvalFrame<'a>>) -> Self {
        self.active_measure = frame;
        self
    }

    /// Attaches an optional memoization cache for unparser content-length measurement.
    ///
    /// # Arguments
    /// - `cache`: Optional `RefCell<ContentLengthCache>` shared across measurement calls in an
    ///   unparse pass.
    ///
    /// # Returns
    /// The updated `ExprContext` with `content_length_cache` set to `cache`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    #[must_use]
    pub fn with_content_length_cache(
        mut self,
        cache: Option<&'a core::cell::RefCell<ContentLengthCache>>,
    ) -> Self {
        self.content_length_cache = cache;
        self
    }

    /// Attaches precomputed `dfdl:outputValueCalc` values for unparsing.
    ///
    /// # Arguments
    /// - `ovc_values`: Optional map from canonical element path to precomputed `DfdlValue`.
    ///
    /// # Returns
    /// The updated `ExprContext` with `ovc_values` set to `ovc_values`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    #[must_use]
    pub fn with_ovc_values(
        mut self,
        ovc_values: Option<&'a alloc::collections::BTreeMap<alloc::string::String, DfdlValue>>,
    ) -> Self {
        self.ovc_values = ovc_values;
        self
    }

    /// Attaches known explicit lengths for enclosing complex elements during parsing.
    ///
    /// Allows `dfdl:valueLength` and `dfdl:contentLength` to resolve an enclosing element's
    /// explicit length without raising a circularity error when its `dfdl:lengthKind` is
    /// fixed or expression-derived and already known.
    ///
    /// # Arguments
    /// - `enclosing_lengths`: Slice of `(element_name_or_path, length, length_units, encoding)`
    ///   ordered from outermost to innermost enclosing element.
    ///
    /// # Returns
    /// The updated `ExprContext` with `enclosing_lengths` set.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    #[must_use]
    pub fn with_enclosing_lengths(
        mut self,
        enclosing_lengths: &'a [(
            String,
            usize,
            dfdl_sir::types::LengthUnits,
            dfdl_core::encoding::EncodingKind,
        )],
    ) -> Self {
        self.enclosing_lengths = enclosing_lengths;
        self
    }

    /// Attaches an active compiled `SemanticSchema` and inherits its unqualified path-step policy.
    ///
    /// # Arguments
    /// - `schema`: Any reference convertible to `&SemanticSchema` via `AsRef<SemanticSchema>`.
    ///
    /// # Returns
    /// The updated `ExprContext` with `schema` set and `unqualified_path_step_policy`
    /// synchronized to `schema.unqualified_path_step_policy()`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    #[must_use]
    pub fn with_schema<S: AsRef<dfdl_sir::semantic::SemanticSchema> + ?Sized>(
        mut self,
        schema: &'a S,
    ) -> Self {
        let schema = schema.as_ref();
        // Synchronize the path-step policy from the compiled schema before attaching it.
        self.unqualified_path_step_policy = schema.unqualified_path_step_policy();
        self.schema = Some(schema);
        self
    }

    /// Attaches in-scope XML namespace bindings for prefix and default-namespace resolution.
    ///
    /// # Arguments
    /// - `namespaces`: Slice of `(prefix, namespace_uri)` pairs active at the expression site,
    ///   where an empty prefix `""` denotes the default XML namespace.
    ///
    /// # Returns
    /// The updated `ExprContext` with `in_scope_namespaces` set to `namespaces`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    #[must_use]
    pub fn with_namespaces(
        mut self,
        namespaces: &'a [(alloc::string::String, alloc::string::String)],
    ) -> Self {
        self.in_scope_namespaces = namespaces;
        self
    }

    /// Overrides the policy for resolving unqualified path steps in expressions.
    ///
    /// Call this after `with_schema` if an expression requires a policy different from the
    /// schema's default `unqualifiedPathStepPolicy` tunable.
    ///
    /// # Arguments
    /// - `policy`: `UnqualifiedPathStepPolicy` controlling unprefixed step namespace matching.
    ///
    /// # Returns
    /// The updated `ExprContext` with `unqualified_path_step_policy` set to `policy`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    #[must_use]
    pub fn with_unqualified_path_step_policy(
        mut self,
        policy: dfdl_types::types::UnqualifiedPathStepPolicy,
    ) -> Self {
        self.unqualified_path_step_policy = policy;
        self
    }

    /// Sets the active 1-based array iteration index and marks `in_array_context = true`.
    ///
    /// # Arguments
    /// - `idx`: 1-based occurrence index (`>= 1`) of the array element being processed.
    ///
    /// # Returns
    /// The updated `ExprContext` with `occurs_index = idx` and `in_array_context = true`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    #[must_use]
    pub fn with_occurs_index(mut self, idx: usize) -> Self {
        self.occurs_index = idx;
        self.in_array_context = true;
        self
    }

    /// Overrides whether evaluation is inside an array element for `dfdl:occursIndex()`.
    ///
    /// Calling `dfdl:occursIndex()` when `in_array_context` is `false` raises a Schema
    /// Definition Error per DFDL 1.0 §18.5.3.
    ///
    /// # Arguments
    /// - `in_array`: `true` if the current schema component is an array element.
    ///
    /// # Returns
    /// The updated `ExprContext` with `in_array_context` set to `in_array`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    #[must_use]
    pub fn with_in_array(mut self, in_array: bool) -> Self {
        self.in_array_context = in_array;
        self
    }

    /// Configures the context for unparser evaluation (`is_parsing = false`).
    ///
    /// # Returns
    /// The updated `ExprContext` with `is_parsing` set to `false`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
    #[must_use]
    pub fn for_unparsing(mut self) -> Self {
        self.is_parsing = false;
        self
    }

    /// Attaches an optional lookahead callback for non-destructive bitstream reads.
    ///
    /// # Arguments
    /// - `la_fn`: Optional closure taking `(bit_offset, bit_count)` in bits and returning
    ///   the unsigned integer value packed in `u128` without advancing the parser cursor.
    ///
    /// # Returns
    /// The updated `ExprContext` with `lookahead_fn` set to `la_fn`.
    #[must_use]
    pub fn with_lookahead(
        mut self,
        la_fn: Option<&'a (dyn Fn(usize, usize) -> DFDLResult<u128> + 'a)>,
    ) -> Self {
        self.lookahead_fn = la_fn;
        self
    }

    /// Attaches an active `InfosetBuilder` for zero-copy element lookup during parsing.
    ///
    /// Queried whenever `doc` is `None`, allowing expressions to navigate already-parsed
    /// siblings and open ancestor elements without materializing a final `InfosetDocument`.
    ///
    /// # Arguments
    /// - `builder`: Active `InfosetBuilder` holding the in-progress element stack.
    ///
    /// # Returns
    /// The updated `ExprContext` with `builder` set to `Some(builder)`.
    #[must_use]
    pub fn with_builder(mut self, builder: &'a dfdl_core::infoset::InfosetBuilder) -> Self {
        self.builder = Some(builder);
        self
    }

    /// Attaches a flat [`InfosetArena`] for zero-copy XPath lookups during parsing or unparsing.
    #[must_use]
    pub fn with_arena(mut self, arena: &'a InfosetArena) -> Self {
        self.arena = Some(arena);
        self
    }

    /// Returns `true` when any infoset backing (`doc`, `builder`, or `arena`) is attached.
    #[inline]
    #[must_use]
    pub const fn has_infoset(&self) -> bool {
        self.doc.is_some() || self.builder.is_some() || self.arena.is_some()
    }

    /// Resolves a single [`InfosetNodeRef`] in the active document, builder, or arena, discarding errors.
    #[inline]
    #[must_use]
    pub fn find_node(&self, path: &InfosetPath) -> Option<InfosetNodeRef<'a>> {
        self.find_node_with_policy_checked(path, self.occurs_index, false)
            .ok()
            .flatten()
    }

    /// Resolves a single [`InfosetNodeRef`] with explicit policy, occurrence index, and self-ref handling.
    #[inline]
    pub fn find_node_with_policy_checked(
        &self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
    ) -> DFDLResult<Option<InfosetNodeRef<'a>>> {
        if let Some(doc) = self.doc {
            doc.find_element_with_policy_checked(
                path,
                occurs_index,
                is_self_ref,
                self.unqualified_path_step_policy,
                self.in_scope_namespaces,
            )
            .map(|o| o.map(InfosetNodeRef::Tree))
        } else if let Some(builder) = self.builder {
            builder
                .find_element_with_policy_checked(
                    path,
                    occurs_index,
                    is_self_ref,
                    self.unqualified_path_step_policy,
                    self.in_scope_namespaces,
                )
                .map(|o| o.map(InfosetNodeRef::Tree))
        } else if let Some(arena) = self.arena {
            arena
                .find_node_with_policy_checked(
                    path,
                    occurs_index,
                    is_self_ref,
                    self.unqualified_path_step_policy,
                    self.in_scope_namespaces,
                )
                .map(|o| o.map(|id| InfosetNodeRef::Arena { arena, id }))
        } else {
            Ok(None)
        }
    }

    /// Resolves a single [`InfosetNodeRef`] using an explicit 1-based array occurrence index.
    #[inline]
    #[must_use]
    pub fn find_node_with_context(
        &self,
        path: &InfosetPath,
        occurs_index: usize,
    ) -> Option<InfosetNodeRef<'a>> {
        self.find_node_with_policy_checked(path, occurs_index, false)
            .ok()
            .flatten()
    }

    /// Resolves all matching nodes at `path` across `doc`, `builder`, or `arena`.
    pub fn find_nodes_sequence(
        &self,
        path: &InfosetPath,
    ) -> DFDLResult<alloc::vec::Vec<InfosetNodeRef<'a>>> {
        let res: alloc::vec::Vec<InfosetNodeRef<'a>> = if let Some(doc) = self.doc {
            doc.find_elements_sequence(
                path,
                self.unqualified_path_step_policy,
                self.in_scope_namespaces,
            )?
            .into_iter()
            .map(InfosetNodeRef::Tree)
            .collect()
        } else if let Some(builder) = self.builder {
            builder
                .find_elements_sequence(
                    path,
                    self.unqualified_path_step_policy,
                    self.in_scope_namespaces,
                )?
                .into_iter()
                .map(InfosetNodeRef::Tree)
                .collect()
        } else if let Some(arena) = self.arena {
            arena
                .find_nodes_sequence(
                    path,
                    self.unqualified_path_step_policy,
                    self.in_scope_namespaces,
                )?
                .into_iter()
                .map(|id| InfosetNodeRef::Arena { arena, id })
                .collect()
        } else {
            return Ok(alloc::vec::Vec::new());
        };
        if res.len() >= 64 {
            self.charge_work_n(res.len() / 64)?;
        }
        Ok(res)
    }

    /// Attaches the parser or unparser's current 0-based bit position.
    ///
    /// # Arguments
    /// - `bit_pos`: Current 0-based bit offset in the data stream, queried by
    ///   `dfdlx:currentPosition()` and alignment-aware length helpers.
    ///
    /// # Returns
    /// The updated `ExprContext` with `current_bit_pos` set to `Some(bit_pos)`.
    #[must_use]
    pub fn with_current_bit_pos(mut self, bit_pos: usize) -> Self {
        self.current_bit_pos = Some(bit_pos);
        self
    }

    /// Resolves a single element in the active document or builder, discarding lookup errors.
    ///
    /// Queries `self.doc` first and falls back to `self.builder` if `self.doc` is `None`,
    /// passing `self.occurs_index`, `is_self_ref = false`, `self.unqualified_path_step_policy`,
    /// and `self.in_scope_namespaces`. Any navigation or ambiguity error is converted to `None`.
    ///
    /// # Arguments
    /// - `path`: Target `InfosetPath` to resolve.
    ///
    /// # Returns
    /// `Some(&InfosetElement)` if uniquely resolved without error, or `None` if absent,
    /// unattached, or if resolution raised an error.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    #[inline]
    #[must_use]
    pub fn find_element(&self, path: &InfosetPath) -> Option<&'a InfosetElement> {
        // Prefer the finalized InfosetDocument when available; otherwise query the live builder stack.
        if let Some(doc) = self.doc {
            doc.find_element_with_policy_checked(
                path,
                self.occurs_index,
                false,
                self.unqualified_path_step_policy,
                self.in_scope_namespaces,
            )
            .ok()
            .flatten()
        } else if let Some(builder) = self.builder {
            builder
                .find_element_with_policy_checked(
                    path,
                    self.occurs_index,
                    false,
                    self.unqualified_path_step_policy,
                    self.in_scope_namespaces,
                )
                .ok()
                .flatten()
        } else {
            // No Infoset source attached (e.g., constant/literal-only expression evaluation).
            None
        }
    }

    /// Resolves a single element in the active document or builder with explicit policy checks.
    ///
    /// Queries `self.doc` first and falls back to `self.builder` when `self.doc` is `None`.
    /// Unlike `find_element`, this propagates navigation, ambiguity, and bounds errors to the
    /// caller and accepts explicit `occurs_index` and `is_self_ref` overrides.
    ///
    /// # Arguments
    /// - `path`: Target `InfosetPath` to resolve.
    /// - `occurs_index`: 1-based array occurrence index for final-step disambiguation (`0` if unset).
    /// - `is_self_ref`: `true` when `occurs_index` may disambiguate a multi-occurrence self path
    ///   without raising an ambiguity Schema Definition Error.
    ///
    /// # Returns
    /// `Ok(Some(&InfosetElement))` if uniquely resolved, or `Ok(None)` if absent or no
    /// Infoset source is attached.
    ///
    /// # Errors
    /// Returns `Err(DFDLError)` on ambiguous unpredicated multi-match steps, non-integer
    /// predicates, or out-of-range array indices.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    #[inline]
    pub fn find_element_with_policy_checked(
        &self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
    ) -> DFDLResult<Option<&'a InfosetElement>> {
        // Prefer finalized `doc`; fall back to in-progress `builder` during parsing.
        if let Some(doc) = self.doc {
            doc.find_element_with_policy_checked(
                path,
                occurs_index,
                is_self_ref,
                self.unqualified_path_step_policy,
                self.in_scope_namespaces,
            )
        } else if let Some(builder) = self.builder {
            builder.find_element_with_policy_checked(
                path,
                occurs_index,
                is_self_ref,
                self.unqualified_path_step_policy,
                self.in_scope_namespaces,
            )
        } else {
            // Without `doc` or `builder`, no Infoset nodes exist to resolve.
            Ok(None)
        }
    }

    /// Resolves all matching elements at `path` as a node sequence without final-step ambiguity errors.
    ///
    /// Used by sequence-accepting DFDL/XPath functions (such as `fn:count` and `fn:exists`)
    /// where a final path step matching multiple array occurrences is valid. Includes open,
    /// in-progress elements when querying `self.builder`.
    ///
    /// # Arguments
    /// - `path`: Target `InfosetPath` whose matching elements should be collected in document order.
    ///
    /// # Returns
    /// `Ok(Vec<&InfosetElement>)` containing all matching nodes, or an empty `Vec` if no
    /// matches exist or neither `doc` nor `builder` is attached.
    ///
    /// # Errors
    /// Returns `Err(DFDLError)` on invalid intermediate predicates or non-final-step errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    pub fn find_elements_sequence(
        &self,
        path: &InfosetPath,
    ) -> DFDLResult<alloc::vec::Vec<&'a InfosetElement>> {
        // Delegate in `Sequence` lookup mode to `doc` first, then `builder`.
        let res = if let Some(doc) = self.doc {
            doc.find_elements_sequence(
                path,
                self.unqualified_path_step_policy,
                self.in_scope_namespaces,
            )?
        } else if let Some(builder) = self.builder {
            builder.find_elements_sequence(
                path,
                self.unqualified_path_step_policy,
                self.in_scope_namespaces,
            )?
        } else {
            // Return an empty node sequence when no Infoset tree is present.
            return Ok(alloc::vec::Vec::new());
        };
        // Charge proportional work for large sequence scans (`AUD-H06`).
        if res.len() >= 64 {
            self.charge_work_n(res.len() / 64)?;
        }
        Ok(res)
    }

    /// Resolves a single element using an explicit 1-based array occurrence index.
    ///
    /// Convenience wrapper over `find_element_with_policy_checked` passing `is_self_ref = false`
    /// and discarding lookup errors via `.ok().flatten()`.
    ///
    /// # Arguments
    /// - `path`: Target `InfosetPath` to resolve.
    /// - `occurs_index`: Explicit 1-based array occurrence index overriding `self.occurs_index`.
    ///
    /// # Returns
    /// `Some(&InfosetElement)` if resolved without error, or `None` otherwise.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    #[inline]
    #[must_use]
    pub fn find_element_with_context(
        &self,
        path: &InfosetPath,
        occurs_index: usize,
    ) -> Option<&'a InfosetElement> {
        self.find_element_with_policy_checked(path, occurs_index, false)
            .ok()
            .flatten()
    }
}

#[cfg(test)]
mod work_budget_tests {
    use super::*;

    /// Verifies that `derive_for_path` shares the root work counter cell so child
    /// sub-path/predicate work accumulates against the parent `max_work` budget.
    #[test]
    fn test_derive_for_path_shares_work_budget() {
        let root_path = InfosetPath::parse("/root");
        let child_path = InfosetPath::parse("/root/child");
        let parent = ExprContext::new(None, &root_path, &[]).with_max_work(2);
        assert!(parent.charge_work().is_ok());
        let child = parent.derive_for_path(&child_path);
        assert!(child.charge_work().is_ok());
        assert_eq!(parent.work_used(), 2);
        assert_eq!(child.work_used(), 2);
        assert_eq!(
            child.charge_work().err().map(|e| e.kind),
            Some(dfdl_types::error::DFDLErrorKind::ImplementationLimit)
        );
        assert_eq!(parent.work_used(), 3);
    }
}
