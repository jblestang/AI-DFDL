//! Evaluation context for DFDL expressions.
//!
//! Normative reference: [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215), [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217), [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221), [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225).

extern crate alloc;
use alloc::string::String;

use crate::error::DFDLResult;
use crate::infoset::tree::{InfosetDocument, InfosetElement};
use crate::infoset::value::DfdlValue;
use crate::types::InfosetPath;

/// Maximum evaluation recursion depth to prevent stack overflow.
pub const MAX_EVAL_DEPTH: usize = 64;

/// Cache key for unparser content/value length measurement (§18.5.3).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ContentLengthCacheKey {
    /// Target element address pointer (stable within an evaluation pass).
    pub elem_ptr: usize,
    /// Schema term NodeId index.
    pub term_id: u32,
    /// Whether element unused alignment/skip bits are included (`contentLength` vs `valueLength`).
    pub include_element_unused: bool,
    /// Bit offset where the element begins in the output stream.
    pub start_bit_offset: usize,
    /// 1-based array occurrence index.
    pub occurs_index: usize,
    /// Whether evaluated in an array context.
    pub in_array_context: bool,
    /// FNV-1a hash of the element infoset state and subtree.
    pub state_hash: u64,
    /// FNV-1a hash of variable bindings and OVC values visible to expressions.
    pub env_hash: u64,
}

/// Memoization cache mapping [`ContentLengthCacheKey`] to measured content length in bits.
pub type ContentLengthCache = alloc::collections::BTreeMap<ContentLengthCacheKey, usize>;

/// Stack-linked frame tracking active `dfdl:property(...)` lookups to detect real cycles without
/// false-positive depth rejections.
pub(crate) struct PropertyEvalFrame<'a> {
    pub name: &'a str,
    pub prev: Option<&'a PropertyEvalFrame<'a>>,
}

/// Evaluation context containing variables and target document.
pub struct ExprContext<'a> {
    /// Optional reference to active Infoset document.
    pub doc: Option<&'a InfosetDocument>,
    /// Optional reference to active Infoset builder for zero-copy parsing lookups.
    pub builder: Option<&'a crate::infoset::InfosetBuilder>,
    /// Current path context in document.
    pub current_path: &'a InfosetPath,
    /// Variable bindings available in scope (`(variable_name, value)`).
    pub variables: &'a [(&'a str, DfdlValue)],
    /// Optional DFDL schema variable map (`VariableMap`).
    pub variable_map: Option<&'a crate::expr::variables::VariableMap>,
    /// Optional compiled semantic schema for property lookups and path resolution.
    pub schema: Option<&'a crate::schema::semantic::SemanticSchema>,
    /// Current recursion depth.
    pub depth: usize,
    /// Current 1-based array iteration index (DFDL §18.5.3 `dfdl:occursIndex()`).
    pub occurs_index: usize,
    /// True when currently inside an array element (required by `dfdl:occursIndex()`, §18.5.3).
    pub in_array_context: bool,
    /// Indicates whether evaluation is occurring during parsing (`true`) or unparsing (`false`).
    pub is_parsing: bool,
    /// Optional lookahead function to read bits from the bitstream without advancing position.
    pub lookahead_fn: Option<&'a (dyn Fn(usize, usize) -> DFDLResult<u128> + 'a)>,
    /// Enclosing complex elements and their known lengths, length units, and encodings during parsing.
    pub enclosing_lengths: &'a [(String, usize, crate::schema::types::LengthUnits, crate::encoding::EncodingKind)],
    /// Policy for resolving unqualified path steps in expressions (§18.4).
    pub unqualified_path_step_policy: crate::types::UnqualifiedPathStepPolicy,
    /// In-scope namespaces at the expression evaluation point (`[(prefix, uri)]`).
    pub in_scope_namespaces: &'a [(alloc::string::String, alloc::string::String)],
    /// Computed outputValueCalc values for elements during unparsing.
    pub ovc_values: Option<&'a alloc::collections::BTreeMap<alloc::string::String, DfdlValue>>,
    /// Memoization cache for `measure_element_content_bits` during unparsing.
    pub content_length_cache: Option<&'a core::cell::RefCell<ContentLengthCache>>,
    /// Current 0-based reader or writer bit position for `dfdlx:currentPosition()` and length alignment.
    pub current_bit_pos: Option<usize>,
    /// Recorded element start bit offsets during unparsing, keyed by canonical element path.
    pub(crate) unparsed_start_bits: Option<&'a alloc::collections::BTreeMap<alloc::string::String, usize>>,
    /// Active schema term `NodeId` for lazy `dfdl:property()` lookups without holding HIR pointers.
    pub current_term_id: Option<crate::schema::types::NodeId>,
    /// Test-only direct schema property fallback for unit tests constructed without a [`SemanticSchema`].
    #[cfg(test)]
    pub current_props: Option<&'a crate::schema::ir::ResolvedProperties>,
    /// Stack of active `dfdl:property(...)` property names for circularity detection.
    pub(crate) active_property: Option<&'a PropertyEvalFrame<'a>>,
    /// True while evaluating an element's own `dfdl:length` expression (§18.5.3).
    pub evaluating_length_expr: bool,
    /// Optional context-scoped user-defined function registry; overrides the global fallback when set.
    pub function_registry: Option<&'a crate::expr::eval::functions::FunctionRegistry>,
    /// Optional context-scoped layer registry; overrides the global fallback when set.
    pub(crate) layer_registry: Option<&'a crate::kernel::layer::LayerRegistry>,
}

impl<'a> ExprContext<'a> {
    /// Creates a new [`ExprContext`].
    pub fn new(
        doc: Option<&'a InfosetDocument>,
        current_path: &'a InfosetPath,
        variables: &'a [(&'a str, DfdlValue)],
    ) -> Self {
        Self {
            doc,
            builder: None,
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
            current_bit_pos: None,
            unparsed_start_bits: None,
            current_term_id: None,
            #[cfg(test)]
            current_props: None,
            active_property: None,
            evaluating_length_expr: false,
            function_registry: None,
            layer_registry: None,
        }
    }

    /// Creates a new [`ExprContext`] with an active schema [`crate::expr::variables::VariableMap`].
    pub fn with_variable_map(
        doc: Option<&'a InfosetDocument>,
        current_path: &'a InfosetPath,
        variables: &'a [(&'a str, DfdlValue)],
        variable_map: Option<&'a crate::expr::variables::VariableMap>,
    ) -> Self {
        Self {
            doc,
            builder: None,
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
            current_bit_pos: None,
            unparsed_start_bits: None,
            current_term_id: None,
            #[cfg(test)]
            current_props: None,
            active_property: None,
            evaluating_length_expr: false,
            function_registry: None,
            layer_registry: None,
        }
    }

    /// Attaches the active schema term [`crate::schema::types::NodeId`] for lazy `dfdl:property($propertyName)` evaluation.
    #[inline]
    #[must_use]
    pub fn with_current_term(mut self, id: crate::schema::types::NodeId) -> Self {
        self.current_term_id = Some(id);
        self
    }

    /// Attaches active schema properties directly in unit tests constructed without a [`SemanticSchema`].
    #[cfg(test)]
    #[inline]
    #[must_use]
    pub fn with_current_props(
        mut self,
        props: &'a crate::schema::ir::ResolvedProperties,
    ) -> Self {
        self.current_props = Some(props);
        self
    }

    /// Attaches recorded element start bit offsets from the unparser.
    #[inline]
    #[must_use]
    pub fn with_unparsed_start_bits(
        mut self,
        bits: Option<&'a alloc::collections::BTreeMap<alloc::string::String, usize>>,
    ) -> Self {
        self.unparsed_start_bits = bits;
        self
    }

    /// Marks whether this evaluation is computing an element's `dfdl:length` expression.
    #[inline]
    #[must_use]
    pub fn with_evaluating_length_expr(mut self, evaluating: bool) -> Self {
        self.evaluating_length_expr = evaluating;
        self
    }

    /// Returns the DFDL processing error kind (`Parse` or `Unparse`) for the active phase (§9.1, §18).
    #[inline]
    #[must_use]
    pub const fn processing_error_kind(&self) -> crate::error::DFDLErrorKind {
        if self.is_parsing {
            crate::error::DFDLErrorKind::Parse
        } else {
            crate::error::DFDLErrorKind::Unparse
        }
    }

    /// Derives a child [`ExprContext`] targeting `path` while preserving all runtime bindings,
    /// phase flags, caches, and namespace/property scope.
    #[must_use]
    pub(crate) fn derive_for_path<'b>(&'b self, path: &'b InfosetPath) -> ExprContext<'b> {
        ExprContext {
            doc: self.doc,
            builder: self.builder,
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
            current_bit_pos: self.current_bit_pos,
            unparsed_start_bits: self.unparsed_start_bits,
            current_term_id: self.current_term_id,
            #[cfg(test)]
            current_props: self.current_props,
            active_property: self.active_property,
            evaluating_length_expr: false,
            function_registry: self.function_registry,
            layer_registry: self.layer_registry,
        }
    }

    /// Attaches a context-scoped [`FunctionRegistry`](crate::expr::FunctionRegistry) for user-defined functions.
    #[inline]
    #[must_use]
    pub fn with_function_registry(
        mut self,
        registry: &'a crate::expr::eval::functions::FunctionRegistry,
    ) -> Self {
        self.function_registry = Some(registry);
        self
    }

    /// Attaches an optional context-scoped [`FunctionRegistry`](crate::expr::FunctionRegistry).
    #[inline]
    #[must_use]
    pub(crate) fn with_function_registry_opt(
        mut self,
        registry: Option<&'a crate::expr::eval::functions::FunctionRegistry>,
    ) -> Self {
        self.function_registry = registry;
        self
    }

    /// Attaches an optional context-scoped [`LayerRegistry`](crate::kernel::layer::LayerRegistry).
    #[inline]
    #[must_use]
    pub(crate) fn with_layer_registry_opt(
        mut self,
        registry: Option<&'a crate::kernel::layer::LayerRegistry>,
    ) -> Self {
        self.layer_registry = registry;
        self
    }

    /// Attaches a memoization cache for unparser content-length measurement.
    #[must_use]
    pub fn with_content_length_cache(
        mut self,
        cache: Option<&'a core::cell::RefCell<ContentLengthCache>>,
    ) -> Self {
        self.content_length_cache = cache;
        self
    }

    /// Attaches precomputed OVC values for unparsing.
    #[must_use]
    pub fn with_ovc_values(
        mut self,
        ovc_values: Option<&'a alloc::collections::BTreeMap<alloc::string::String, DfdlValue>>,
    ) -> Self {
        self.ovc_values = ovc_values;
        self
    }

    /// Attaches known enclosing element lengths during parsing.
    #[must_use]
    pub fn with_enclosing_lengths(
        mut self,
        enclosing_lengths: &'a [(String, usize, crate::schema::types::LengthUnits, crate::encoding::EncodingKind)],
    ) -> Self {
        self.enclosing_lengths = enclosing_lengths;
        self
    }

    /// Attaches an active compiled schema for element property lookups and inherits its policy.
    #[must_use]
    pub fn with_schema<S: AsRef<crate::schema::semantic::SemanticSchema> + ?Sized>(
        mut self,
        schema: &'a S,
    ) -> Self {
        let schema = schema.as_ref();
        self.unqualified_path_step_policy = schema.unqualified_path_step_policy();
        self.schema = Some(schema);
        self
    }

    /// Attaches in-scope namespaces for prefix and default-namespace resolution.
    #[must_use]
    pub fn with_namespaces(
        mut self,
        namespaces: &'a [(alloc::string::String, alloc::string::String)],
    ) -> Self {
        self.in_scope_namespaces = namespaces;
        self
    }

    /// Overrides the policy for resolving unqualified path steps in expressions.
    #[must_use]
    pub fn with_unqualified_path_step_policy(
        mut self,
        policy: crate::types::UnqualifiedPathStepPolicy,
    ) -> Self {
        self.unqualified_path_step_policy = policy;
        self
    }

    /// Sets the active 1-based array iteration index for `dfdl:occursIndex()`.
    #[must_use]
    pub fn with_occurs_index(mut self, idx: usize) -> Self {
        self.occurs_index = idx;
        self.in_array_context = true;
        self
    }

    /// Overrides whether evaluation is inside an array element for `dfdl:occursIndex()`.
    #[must_use]
    pub fn with_in_array(mut self, in_array: bool) -> Self {
        self.in_array_context = in_array;
        self
    }

    /// Configures the context for unparser evaluation (`is_parsing = false`).
    #[must_use]
    pub fn for_unparsing(mut self) -> Self {
        self.is_parsing = false;
        self
    }

    /// Attaches an optional lookahead function for reading bits from the bitstream.
    #[must_use]
    pub fn with_lookahead(
        mut self,
        la_fn: Option<&'a (dyn Fn(usize, usize) -> DFDLResult<u128> + 'a)>,
    ) -> Self {
        self.lookahead_fn = la_fn;
        self
    }

    /// Attaches an active [`crate::infoset::InfosetBuilder`] for zero-copy element lookup during parsing.
    #[must_use]
    pub fn with_builder(mut self, builder: &'a crate::infoset::InfosetBuilder) -> Self {
        self.builder = Some(builder);
        self
    }

    /// Attaches the parser's current 0-based bit position for `dfdlx:currentPosition()`.
    #[must_use]
    pub fn with_current_bit_pos(mut self, bit_pos: usize) -> Self {
        self.current_bit_pos = Some(bit_pos);
        self
    }

    /// Resolves an element in the active document or builder respecting policy and namespaces.
    #[inline]
    #[must_use]
    pub fn find_element(&self, path: &InfosetPath) -> Option<&'a InfosetElement> {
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
            builder.find_element_with_policy_checked(
                path,
                self.occurs_index,
                false,
                self.unqualified_path_step_policy,
                self.in_scope_namespaces,
            )
            .ok()
            .flatten()
        } else {
            None
        }
    }

    /// Resolves an element in the active document or builder respecting policy and namespaces.
    #[inline]
    pub fn find_element_with_policy_checked(
        &self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
    ) -> DFDLResult<Option<&'a InfosetElement>> {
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
            Ok(None)
        }
    }

    /// Resolves all matching elements at `path` (including in-progress open elements and array items)
    /// without raising query-style ambiguity errors on the final step.
    pub fn find_elements_sequence(&self, path: &InfosetPath) -> DFDLResult<alloc::vec::Vec<&'a InfosetElement>> {
        if let Some(doc) = self.doc {
            doc.find_elements_sequence(
                path,
                self.unqualified_path_step_policy,
                self.in_scope_namespaces,
            )
        } else if let Some(builder) = self.builder {
            builder.find_elements_sequence(
                path,
                self.unqualified_path_step_policy,
                self.in_scope_namespaces,
            )
        } else {
            Ok(alloc::vec::Vec::new())
        }
    }

    /// Resolves an element with array index context.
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
