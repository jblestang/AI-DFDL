//! Schema IR Builder and Schema Graph Validation.
//!
//! This module implements the programmatic High-Level IR (HIR) construction and multi-stage
//! validation pipeline for DFDL schemas. Callers—both the XML schema parser/compiler and
//! programmatic unit tests—register terms, properties, variables, and compilation tunables via
//! `SchemaBuilder`, which interns shared `ResolvedProperties`, precompiles static expressions and
//! regular expressions, resolves implicit alignments, and lowers the validated graph into an
//! immutable `CompiledSchema` (and optionally a `SemanticSchema`).
//!
//! # Architecture Role & Compilation Pipeline
//!
//! ```text
//!   Caller (XML Compiler / Tests)
//!      │
//!      ├─► add_term / add_term_with_props
//!      │      ├─ normalize encoding_prop & length_prop
//!      │      ├─ compile expressions (IVC, OVC, setVariable, newVariableInstance, assert, discriminator, choiceDispatchKey)
//!      │      ├─ constant-fold pure numeric IVC & setVariable ASTs for static SDEs
//!      │      ├─ compile regexes (lengthPattern, xs:pattern facets, pattern asserts/discriminators)
//!      │      ├─ resolve non-complex Table 14 implicit alignments
//!      │      └─ intern Arc<ResolvedProperties> and assign dense NodeId
//!      │
//!      └─► build / build_semantic / build_with_path_validation
//!             ├─ Pass 1: finalize non-complex implicit alignments (if units/bits changed)
//!             ├─ Pass 2: propagate model-group alignment to implicit complex elements
//!             ├─ HIR Structural Validation (`validate_hir_structural_parts`)
//!             ├─ SIR Lowering (`SemanticLowerer::lower`)
//!             └─ SIR Semantic Validation (`validate_sir_semantic_parts`)
//! ```
//!
//! Schema compilation separates responsibilities into two distinct phases:
//! 1. **Pre-lowering HIR construction & structural validation**: `SchemaBuilder::add_term_with_props`
//!    normalizes local property pairs (such as `encoding` vs. `encoding_prop` and `length` vs.
//!    `length_prop`), compiles regexes and XPath ASTs, checks pure-constant expressions at compile
//!    time, and stores deduplicated property records via `Arc<ResolvedProperties>`. During `build`,
//!    `validate_hir_structural_parts` checks term-count limits, `NodeId` uniqueness, root-element
//!    validity, dangling references, reference cycles, depth bounds, and local element/choice rules.
//! 2. **Post-lowering SIR semantic validation**: After `SemanticLowerer` builds `FramingPlan`,
//!    `PhysicalCodecPlan`, and `TermAnalysis` tables, `validate_sir_semantic_parts` checks invariants
//!    that depend on inherited/resolved semantic state, including skip-byte tunables, mandatory text
//!    alignment multiples, `textNumberRep="zoned"` float/double restrictions, and
//!    `initiatedContent="yes"` child requirements.
//!
//! # Validation Responsibility Split (HIR vs. SIR)
//!
//! | Check Category | Phase | Rationale |
//! |---|---|---|
//! | `NodeId` uniqueness, term count, cycles, depth | HIR (`validate_hir_view`) | Graph-structural preconditions before recursion or lowering |
//! | Cardinality (`minOccurs <= maxOccurs`), `occursCountKind`, `occursStopValue` | HIR (`validate_element_term`) | Local element properties independent of SIR framing/codec inheritance |
//! | `lengthKind="pattern"` representation/encoding (`DFDL-12-088R`) | HIR (`validate_element_pattern_and_type`) | Recursive check across complex-type descendants |
//! | Choice `choiceLength`, `choiceDispatchKey`, branch keys/ranges | HIR (`validate_choice_term`) | Local choice model-group invariants |
//! | `leadingSkip` / `trailingSkip` vs. `maxSkipLengthInBytes` | SIR (`validate_sir_semantic_parts`) | Requires resolved `FramingPlan` bit skips |
//! | Bit-aligned text element alignment % MTA | SIR (`validate_sir_semantic_parts`) | Depends on resolved `PhysicalCodecPlan` & `FramingPlan` |
//! | `textNumberRep="zoned"` forbidden on `xs:float`/`xs:double` | SIR (`validate_sir_semantic_parts`) | Depends on resolved `PhysicalCodecPlan::TextNumber` |
//! | `Sequence` `initiatedContent="yes"` on represented children | SIR (`validate_sir_semantic_parts`) | Uses `TermAnalysis::has_representation` |
//!
//! # Tunable Configuration Matrix
//!
//! | Tunable Field | Default | Enforced In |
//! |---|---|---|
//! | `unqualified_path_step_policy` | `NoNamespace` | SIR path resolution (`build_with_path_validation`) |
//! | `max_hex_binary_length_in_bytes` | `None` (unbounded) | Runtime/SIR hexBinary bounds |
//! | `max_skip_length_in_bytes` | `DEFAULT_MAX_SKIP_LENGTH_IN_BYTES` | `validate_sir_semantic_parts` |
//! | `disallow_signed_integer_length_1bit` | `false` | `CompiledSchema` / SIR codec lowering |
//! | `max_occurs_bounds` | `None` (unbounded) | `CompiledSchema` / runtime array bounds |
//! | `disallow_expression_result_coercion` | `false` | `CompiledSchema` / expression evaluator |
//!
//! # Error Classification
//!
//! - `DFDLErrorKind::SchemaDefinition`: Invalid DFDL/XSD schema properties, dangling references,
//!   cycles, regex syntax errors, static expression type/range failures, or exceeded user tunables.
//! - `DFDLErrorKind::ImplementationLimit`: Schema exceeds `MAX_COMPILE_SCHEMA_TERMS` or
//!   `MAX_COMPILE_GRAPH_DEPTH`.
//! - `DFDLErrorKind::InternalInvariant`: Corrupted HIR/SIR state (duplicate `NodeId`, conflicting
//!   `length` vs. `length_prop`, or missing lowered `FramingPlan` slot).
//! - Non-fatal diagnostics are appended to `SchemaBuilder::warnings` and preserved across
//!   `build_with_path_validation` even when lowering fails.
//!
//! # Example Lifecycle
//!
//! ```text
//! let mut builder = SchemaBuilder::new();
//! let elem_id = builder.add_term_with_props(name, TermKind::Element(elem), props)?;
//! builder.set_root(elem_id);
//! let semantic = builder.build_with_path_validation()?;
//! ```
//!
//! # Key Invariants
//!
//! - **Unique, bounded `NodeId` allocation**: Terms are assigned dense `0`-based `NodeId` indices
//!   checked against `u32::MAX` and `MAX_COMPILE_SCHEMA_TERMS`.
//! - **Property interning**: Equivalent `ResolvedProperties` instances share a single heap allocation
//!   (`Arc::ptr_eq`), keeping `CompiledTerm` compact and reducing memory overhead on large schemas.
//! - **Cycle-free reference graph**: `detect_reference_cycles` performs a DFS from `root_element_id`
//!   before recursive property checks or SIR lowering, preventing stack overflow on malformed graphs.
//! - **Two-pass implicit alignment**: Non-complex terms resolve DFDL Table 14 implicit alignments
//!   first; complex elements with `alignment="implicit"` then inherit their resolved model group's
//!   alignment (following `GroupRef` chains safely).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Schema Definition Errors)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Optional / Tunable Checks)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and Skip Properties)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Initiated Content)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Occurs Count Properties)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Unqualified Path Step Policy)

extern crate alloc;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::ir::{CompiledSchema, CompiledTerm, NodeId, ResolvedProperties, TermKind};
use dfdl_core::util::try_push;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_types::QName;

/// Programmatic builder for [`CompiledSchema`] intermediate representations.
///
/// Collects schema terms (`Element`, `Sequence`, `Choice`, `GroupRef`), DFDL variables,
/// interned `ResolvedProperties`, and compiler tunables before validating the schema graph
/// and lowering it into an immutable `CompiledSchema` or `SemanticSchema`.
///
/// # Root Selection Semantics
///
/// The first term inserted via `add_term` or `add_term_with_props` becomes the provisional
/// root (`root_id`), which can be explicitly overridden via `set_root`. `build` requires a
/// valid root pointing to a `TermKind::Element`.
///
/// # Property Interning & Memory Model
///
/// Each term references its `ResolvedProperties` via an `Arc` deduplicated in `interned_props`.
/// Because DFDL schemas often share identical format properties across dozens or hundreds of
/// sibling elements, interning keeps `CompiledTerm` compact (`<= 160` bytes) and allows fast
/// pointer-equality comparisons (`Arc::ptr_eq`) during lowering.
///
/// # Two-Pass Implicit Alignment
///
/// Terms with `dfdl:alignment="implicit"` resolve their alignment in two stages:
/// - **Non-complex terms** (simple elements, sequences, choices, group refs) resolve Table 14
///   alignments immediately in `add_term_with_props` (and are verified in `build` Pass 1).
/// - **Complex elements** resolve in `build` Pass 2 by inheriting the resolved bit alignment
///   of their target model group (traversing `GroupRef` chains with implicit alignment).
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Schema Component Model)
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (DFDL Variables)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Implicit Alignment)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Expression Path Resolution)
#[derive(Debug, Default)]
pub struct SchemaBuilder {
    /// Monotonically increasing counter for the next `0`-based `NodeId` to allocate.
    next_id: u32,
    /// Ordered table of all `CompiledTerm` nodes added to the schema graph so far.
    terms: Vec<CompiledTerm>,
    /// Deduplication pool of `Arc<ResolvedProperties>` instances shared across terms.
    interned_props: Vec<Arc<ResolvedProperties>>,
    /// Distinguished root element `NodeId`, defaulting to the first added term unless overridden.
    root_id: Option<NodeId>,
    /// Schema-level DFDL variable registry (`dfdl:defineVariable` declarations and defaults).
    ///
    /// Populated via `define_variable`, `define_variable_with_direction`, and `define_variable_full`.
    pub variable_map: dfdl_core::expr::variables::VariableMap,
    /// Policy controlling how unqualified path steps in DFDL expressions are resolved.
    ///
    /// See [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221).
    pub unqualified_path_step_policy: dfdl_types::UnqualifiedPathStepPolicy,
    /// Optional tunable ceiling for `xs:hexBinary` byte lengths (`maxHexBinaryLengthInBytes`).
    ///
    /// When `None`, the engine's default or unbounded policy applies.
    pub max_hex_binary_length_in_bytes: Option<usize>,
    /// Tunable ceiling in bytes for `dfdl:leadingSkip` and `dfdl:trailingSkip` (`maxSkipLengthInBytes`).
    ///
    /// Enforced during post-lowering SIR validation in `validate_sir_semantic_parts`.
    pub max_skip_length_in_bytes: usize,
    /// Inverse of the `allowSignedIntegerLength1Bit` tunable.
    ///
    /// When `true`, 1-bit signed binary integers trigger a Schema Definition Error.
    disallow_signed_integer_length_1bit: bool,
    /// Optional upper bound for array occurrence counts (`maxOccursBounds`; `None` means unlimited).
    max_occurs_bounds: Option<usize>,
    /// Inverse of the `allowExpressionResultCoercion` tunable.
    ///
    /// When `true`, implicit type coercion of DFDL expression evaluation results is rejected.
    disallow_expression_result_coercion: bool,
    truncate_datetime_to_millis: bool,
    disallow_extensions: bool,
    compat_ivc_infoset_rsde: bool,
    /// Optional source file path or schema model identifier retained on the compiled schema for diagnostics.
    source_name: Option<alloc::string::String>,
    /// Non-fatal Schema Definition Warnings accumulated during schema construction and lowering.
    pub warnings: Vec<alloc::string::String>,
}

impl SchemaBuilder {
    /// Constructs a new [`SchemaBuilder`] with empty term/variable tables and default tunables.
    ///
    /// Initializes `max_skip_length_in_bytes` to `DEFAULT_MAX_SKIP_LENGTH_IN_BYTES`,
    /// leaves `max_hex_binary_length_in_bytes` and `max_occurs_bounds` unbounded (`None`),
    /// and permits 1-bit signed integers and expression result coercion by default.
    ///
    /// # Examples
    ///
    /// ```text
    /// let mut builder = SchemaBuilder::new();
    /// builder.set_max_occurs_bounds(Some(1024));
    /// ```
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self {
            next_id: 0,
            terms: Vec::new(),
            interned_props: Vec::new(),
            root_id: None,
            variable_map: dfdl_core::expr::variables::VariableMap::new(),
            unqualified_path_step_policy: Default::default(),
            max_hex_binary_length_in_bytes: None,
            max_skip_length_in_bytes: dfdl_types::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            disallow_signed_integer_length_1bit: false,
            max_occurs_bounds: None,
            disallow_expression_result_coercion: false,
            truncate_datetime_to_millis: false,
            disallow_extensions: false,
            compat_ivc_infoset_rsde: false,
            source_name: None,
            warnings: Vec::new(),
        }
    }

    /// Configures whether 1-bit signed binary integers are disallowed (`allowSignedIntegerLength1Bit=false`).
    ///
    /// By default (`false`), DFDL allows 1-bit signed binary integers when explicitly configured.
    /// Setting `disallow` to `true` causes 1-bit signed integers to fail compilation with a
    /// Schema Definition Error during SIR codec lowering.
    ///
    /// # Arguments
    ///
    /// - `disallow`: When `true`, rejects signed binary integers with `length = 1` bit during compilation.
    #[inline]
    pub fn set_disallow_signed_integer_length_1bit(&mut self, disallow: bool) {
        self.disallow_signed_integer_length_1bit = disallow;
    }

    /// Configures the `maxOccursBounds` tunable (`None` means unlimited).
    ///
    /// Limits the maximum unbounded/dynamic occurrence count accepted for array elements during
    /// parsing and unparsing. Setting `Some(n)` enforces an upper ceiling of `n` occurrences.
    ///
    /// # Arguments
    ///
    /// - `bounds`: Optional maximum bounded occurrence count enforced during parsing/unparsing.
    #[inline]
    pub fn set_max_occurs_bounds(&mut self, bounds: Option<usize>) {
        self.max_occurs_bounds = bounds;
    }

    /// Configures whether automatic expression result coercion is disallowed.
    ///
    /// By default (`false`), DFDL expressions may coerce evaluated results to the target
    /// property or element type. Setting `disallow` to `true` enforces strict result typing.
    ///
    /// # Arguments
    ///
    /// - `disallow`: When `true`, disables implicit type coercion on DFDL expression outputs.
    #[inline]
    pub fn set_disallow_expression_result_coercion(&mut self, disallow: bool) {
        self.disallow_expression_result_coercion = disallow;
    }

    /// Configures whether parsed `xs:dateTime` fractional seconds truncate to milliseconds.
    #[inline]
    pub fn set_truncate_datetime_to_millis(&mut self, truncate: bool) {
        self.truncate_datetime_to_millis = truncate;
    }

    /// Configures whether proprietary `dfdlx:*` / `daf:*` extensions are disallowed at runtime (`AUD-H05`).
    #[inline]
    pub fn set_disallow_extensions(&mut self, disallow: bool) {
        self.disallow_extensions = disallow;
    }

    /// Configures whether `inputValueCalc` missing-node / OOB infoset errors are promoted to
    /// fatal `SchemaDefinition` errors (`Compat`) vs backtrackable `Parse` errors (`StrictDfdl10`).
    #[inline]
    pub fn set_compat_ivc_infoset_rsde(&mut self, enable: bool) {
        self.compat_ivc_infoset_rsde = enable;
    }

    /// Configures the optional source file or model identifier attached to the compiled schema.
    ///
    /// Propagated into `CompiledSchema` and `SemanticSchema` so downstream error formatting
    /// can identify which schema file or programmatic model triggered a diagnostic.
    ///
    /// # Arguments
    ///
    /// - `source_name`: Human-readable file path or model name surfaced in diagnostics.
    #[inline]
    pub fn set_source_name(&mut self, source_name: Option<alloc::string::String>) {
        self.source_name = source_name;
    }

    /// Records a non-fatal Schema Definition Warning message.
    ///
    /// Warnings do not abort compilation and are retained even if `build_with_path_validation`
    /// fails during SIR lowering or static XPath path validation.
    ///
    /// # Arguments
    ///
    /// - `msg`: Diagnostic warning text stored in `self.warnings` and propagated to `CompiledSchema`.
    #[inline]
    pub fn add_warning(&mut self, msg: alloc::string::String) {
        self.warnings.push(msg);
    }

    /// Defines a DFDL variable in the schema builder with default direction (`both`) and `external=false`.
    ///
    /// Convenience wrapper over [`Self::define_variable_full`] for standard internal variables
    /// whose values may be read or set in both parse and unparse directions.
    ///
    /// # Arguments
    ///
    /// - `name`: Qualified variable name (`QName`).
    /// - `var_type`: XSD/DFDL simple type of the variable.
    /// - `default_value`: Optional static default value (`None` if initialized dynamically or externally).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091) (`dfdl:defineVariable`)
    pub fn define_variable(
        &mut self,
        name: QName,
        var_type: dfdl_infoset::value::DfdlSimpleType,
        default_value: Option<dfdl_infoset::value::DfdlValue>,
    ) {
        self.variable_map
            .define_variable(name, var_type, default_value);
    }

    /// Defines a variable with an explicit direction (`both`, `parseOnly`, or `unparseOnly`) in the variable map.
    ///
    /// Defaults `external` to `false`. Use [`Self::define_variable_full`] when external
    /// callers should be allowed to override the variable's initial binding at runtime.
    ///
    /// # Arguments
    ///
    /// - `name`: Qualified variable name (`QName`).
    /// - `var_type`: XSD/DFDL simple type of the variable.
    /// - `default_value`: Optional default value.
    /// - `direction`: Directionality constraint controlling parse/unparse visibility.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091) (`dfdl:defineVariable`)
    pub fn define_variable_with_direction(
        &mut self,
        name: QName,
        var_type: dfdl_infoset::value::DfdlSimpleType,
        default_value: Option<dfdl_infoset::value::DfdlValue>,
        direction: dfdl_core::expr::variables::VariableDirection,
    ) {
        self.variable_map
            .define_variable_with_direction(name, var_type, default_value, direction);
    }

    /// Defines a variable with explicit direction and `external` flag in the variable map.
    ///
    /// Registers the variable definition in `self.variable_map`, which is later transferred
    /// verbatim into `CompiledSchema` and cloned into runtime `VariableRuntime` instances.
    ///
    /// # Arguments
    ///
    /// - `name`: Qualified variable name (`QName`).
    /// - `var_type`: XSD/DFDL simple type of the variable.
    /// - `default_value`: Optional default value.
    /// - `direction`: Parse/unparse directionality (`Both`, `ParseOnly`, `UnparseOnly`).
    /// - `external`: Whether callers may supply an initial value from outside the schema.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091) (`dfdl:defineVariable`)
    pub fn define_variable_full(
        &mut self,
        name: QName,
        var_type: dfdl_infoset::value::DfdlSimpleType,
        default_value: Option<dfdl_infoset::value::DfdlValue>,
        direction: dfdl_core::expr::variables::VariableDirection,
        external: bool,
    ) {
        self.variable_map
            .define_variable_full(name, var_type, default_value, direction, external);
    }

    /// Allocates a new unique [`NodeId`], failing if the 32-bit ID space is exhausted.
    ///
    /// IDs are assigned sequentially starting from `0`, so `id.0 as usize` ordinarily matches
    /// the term's index in `self.terms`, enabling `O(1)` index-first lookups in `build` Pass 2
    /// and `HirValidationView::get_term`.
    ///
    /// # Returns
    ///
    /// The next sequential `0`-based `NodeId`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `next_id` would overflow `u32::MAX`.
    fn alloc_id(&mut self) -> DFDLResult<NodeId> {
        let id = NodeId(self.next_id);
        // Guard against u32 wrap-around so NodeIds remain strictly unique within the graph.
        self.next_id = self.next_id.checked_add(1).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Schema term NodeId space exhausted (u32::MAX)",
            )
        })?;
        Ok(id)
    }

    /// Interns resolved properties so identical property configurations share one `Arc`.
    ///
    /// Performs a linear equality scan over `self.interned_props` and returns a clone of the
    /// existing `Arc<ResolvedProperties>` on hit, or allocates and stores a new `Arc` on miss.
    /// A linear scan is used instead of a `HashMap` because `ResolvedProperties` contains
    /// floating-point facets, boxed ASTs, and regex wrappers that do not implement `Hash`, while
    /// distinct property configurations per schema typically remain modest in count.
    ///
    /// # Arguments
    ///
    /// - `props`: Fully normalized `ResolvedProperties` ready to be shared across terms.
    ///
    /// # Returns
    ///
    /// A shared `Arc<ResolvedProperties>` pointing to the canonical interned instance.
    ///
    /// # Errors
    ///
    /// Propagates allocation failure from `try_push` if `self.interned_props` cannot grow.
    fn intern_props(&mut self, props: ResolvedProperties) -> DFDLResult<Arc<ResolvedProperties>> {
        // Reuse an existing Arc when an identical ResolvedProperties value was already interned.
        if let Some(existing) = self.interned_props.iter().find(|p| ***p == props) {
            return Ok(Arc::clone(existing));
        }
        // Allocate once on miss and record in the deduplication pool before returning.
        let arc = Arc::new(props);
        try_push(&mut self.interned_props, Arc::clone(&arc))?;
        Ok(arc)
    }

    /// Adds a compiled term with default `ResolvedProperties` to the schema graph builder.
    ///
    /// Convenient wrapper for structural model groups (`Sequence`, `Choice`, `GroupRef`) or
    /// simple elements that rely exclusively on default DFDL properties. Elements or groups
    /// carrying explicit format annotations, expressions, facets, assertions, or variables should
    /// use [`Self::add_term_with_props`] instead so property precompilation runs.
    ///
    /// If no root element has been assigned yet, this term becomes the provisional `root_id`.
    ///
    /// # Arguments
    ///
    /// - `name`: Qualified name (`QName`) of the element, sequence, choice, or group reference.
    /// - `kind`: Structural term payload (`TermKind`).
    ///
    /// # Returns
    ///
    /// The newly allocated [`NodeId`] for the inserted term.
    ///
    /// # Errors
    ///
    /// Fails if `NodeId` allocation overflows `u32::MAX` or `self.terms` cannot allocate.
    pub fn add_term(&mut self, name: QName, kind: TermKind) -> DFDLResult<NodeId> {
        let id = self.alloc_id()?;
        // Intern default properties so all plain terms share a single default Arc instance.
        let properties = self.intern_props(ResolvedProperties::default())?;
        let term = CompiledTerm {
            id,
            name,
            kind,
            properties,
        };

        // Default the root to the first added term so simple builders need not call set_root.
        if self.root_id.is_none() {
            self.root_id = Some(id);
        }

        try_push(&mut self.terms, term)?;
        Ok(id)
    }

    /// Adds a compiled term with explicit resolved properties to the schema graph builder.
    ///
    /// Before allocating a [`NodeId`] and interning `properties`, this method normalizes and
    /// precompiles property fields so downstream HIR/SIR passes observe canonical state:
    /// 1. Parses expression-valued `encoding` into `encoding_prop` and refreshes `encoding_char_bits`
    ///    and `encoding_unit_bits`.
    /// 2. Reconciles `length` and `length_prop` (rejecting conflicting constant values).
    /// 3. Upgrades literal `{...}` strings in `input_value_calc_prop` / `output_value_calc_prop`
    ///    to parsed AST expressions, and evaluates pure-constant numeric `inputValueCalc`
    ///    expressions at compile time to catch static range/conversion SDEs early.
    /// 4. Compiles `setVariable` and `newVariableInstance` expressions (evaluating pure-constant
    ///    `setVariable` expressions for static conversion errors).
    /// 5. Precompiles `lengthPattern`, `xs:pattern` facets (leaving XSD-invalid lookarounds
    ///    uncompiled for runtime `dfdl:checkConstraints` detection), `dfdl:assert`,
    ///    `dfdl:discriminator`, and `dfdl:choiceDispatchKey`.
    /// 6. Resolves non-complex DFDL Table 14 implicit alignment bits immediately when
    ///    `alignment="implicit"`.
    ///
    /// # Arguments
    ///
    /// - `name`: Qualified name (`QName`) of the term.
    /// - `kind`: Term variant (`Element`, `Sequence`, `Choice`, or `GroupRef`).
    /// - `properties`: Resolved DFDL/XSD property bundle for this term.
    ///
    /// # Returns
    ///
    /// The newly allocated [`NodeId`] for the inserted term.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::InternalInvariant` on conflicting constant `length` and
    /// `length_prop`, or `DFDLErrorKind::SchemaDefinition` on invalid expressions, regexes,
    /// constant numeric overflows, or unbraced `choiceDispatchKey` literals.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Encoding)
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment)
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthPattern`)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (DFDL Expressions)
    pub fn add_term_with_props(
        &mut self,
        name: QName,
        kind: TermKind,
        mut properties: crate::ir::ResolvedProperties,
    ) -> DFDLResult<NodeId> {
        // Stage 1: Normalize `encoding` / `encoding_prop` and cache encoding bit widths.
        // When callers construct ResolvedProperties with an expression string in `encoding`
        // (e.g. `"{ ../enc }"`), `encoding_prop` may still be a `Constant`; promote it to an
        // `Expression` property while retaining `EncodingKind::parse_name` for constant cases.
        if properties.encoding_prop.is_constant()
            && !dfdl_core::expr::PropertySyntax::parse(properties.encoding.as_str()).is_literal()
        {
            // Parse the `{ ... }` expression body and rewrap the EncodingKind converter.
            properties.encoding_prop =
                crate::ir::DfdlProp::parse_with(properties.encoding.as_str(), |s| {
                    dfdl_core::encoding::EncodingKind::parse_name(s)
                        .map_err(dfdl_core::encoding::encoding_error_to_dfdl)
                })?;
        }
        // Cache bit-width metadata derived from the resolved EncodingKind so framing/length
        // planners do not repeatedly recompute fixed-width vs. variable-width encoding sizes.
        properties.encoding_char_bits = properties.encoding.char_bits();
        properties.encoding_unit_bits = properties.encoding.unit_bits();

        // Stage 2: Synchronize the scalar `length` field and `length_prop` DfdlProp wrapper.
        // Downstream framing and length planners read both fields depending on whether
        // static fixed length (`length`) or generic constant/expression (`length_prop`) is needed.
        match (properties.length, properties.length_prop.as_ref()) {
            // Both populated with differing constant numbers indicates a broken caller invariant.
            (Some(len), Some(crate::ir::DfdlProp::Constant(prop_len))) if len != *prop_len => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal HIR invariant error: conflicting constant length and length_prop",
                ));
            }
            // Caller only set `length_prop = Constant(n)`: mirror into `length` for fast access.
            (None, Some(crate::ir::DfdlProp::Constant(prop_len))) => {
                properties.length = Some(*prop_len);
            }
            // Caller only set scalar `length = Some(n)`: synthesize `length_prop = Constant(n)`.
            (Some(len), None) => {
                properties.length_prop = Some(crate::ir::DfdlProp::constant(len));
            }
            // Either both match, `length_prop` is an Expression, or neither is set.
            _ => {}
        }
        // Stage 3: Upgrade programmatic `{ ... }` strings passed in Constant calc slots into Expression ASTs.
        // Both `dfdl:inputValueCalc` and `dfdl:outputValueCalc` share identical expression syntax rules.
        for calc_slot in [
            &mut properties.input_value_calc_prop,
            &mut properties.output_value_calc_prop,
        ] {
            if let Some(crate::ir::DfdlProp::Constant(ref c)) = calc_slot {
                // Only promote strings wrapped in `{ ... }`; invalid ASTs fall through cleanly
                // so downstream SIR/expression checks can report context-specific errors.
                if let Some(inner) = dfdl_core::expr::PropertySyntax::parse_expression_body(c)? {
                    if let Ok(ast) = dfdl_core::expr::parse_expr(inner) {
                        *calc_slot = Some(crate::ir::DfdlProp::expression(c.clone(), ast));
                    }
                }
            }
        }
        // Stage 4: Purity helper determining whether an expression can be folded at compile time.
        /// Returns `true` if `node` can be evaluated purely at compile time without any
        /// infoset context, variables, paths, or runtime/DFDL extension functions.
        ///
        /// # Purity Rules
        ///
        /// - `Literal`: always pure.
        /// - `Variable` / `Path`: always impure (requires runtime variable bindings or infoset cursor).
        /// - `Unary` / `Binary` / `IfThenElse`: pure iff all sub-expressions are pure.
        /// - `FnCall`:
        ///   - `dfdl:byte`, `dfdl:short`, `dfdl:int`, `dfdl:long`, `dfdl:unsignedByte`,
        ///     `dfdl:unsignedShort`, `dfdl:unsignedInt`, and `dfdl:unsignedLong` cast constructors
        ///     are treated as pure when their argument is pure.
        ///   - All other `dfdl:*` and `dfdlx:*` extension functions are conservatively impure.
        ///   - Context-dependent or error-raising XPath/DFDL functions (`error`, `checkConstraints`,
        ///     `count`, `exists`, `empty`, `valueLength`, `contentLength`, `namespace-uri`,
        ///     `local-name`, `nilled`, `occursIndex`, `testBit`) are impure because their output
        ///     depends on runtime infoset state, bit-stream length, or intentional parse failure.
        fn is_pure_constant_ast(node: &dfdl_core::expr::ast::ExprAst) -> bool {
            match node {
                // Scalar XPath/DFDL literals (numbers, strings, booleans) are always constant.
                dfdl_core::expr::ast::ExprAst::Literal(_) => true,
                // Variable references and infoset paths depend on runtime parse/unparse state.
                dfdl_core::expr::ast::ExprAst::Variable(_)
                | dfdl_core::expr::ast::ExprAst::Path(_) => false,
                // Unary operators (+, -, fn:not) preserve purity of their operand.
                dfdl_core::expr::ast::ExprAst::Unary { expr, .. } => is_pure_constant_ast(expr),
                // Binary arithmetic, comparison, and boolean operators are pure iff both sides are pure.
                dfdl_core::expr::ast::ExprAst::Binary { left, right, .. } => {
                    is_pure_constant_ast(left) && is_pure_constant_ast(right)
                }
                // Conditional branches are pure iff condition and both arms are constant.
                dfdl_core::expr::ast::ExprAst::IfThenElse {
                    cond,
                    then_expr,
                    else_expr,
                } => {
                    is_pure_constant_ast(cond)
                        && is_pure_constant_ast(then_expr)
                        && is_pure_constant_ast(else_expr)
                }
                dfdl_core::expr::ast::ExprAst::FnCall { name, args } => {
                    // Integer narrowing/widening constructors in the `dfdl:` namespace are pure.
                    let is_dfdl_cast = name.prefix.as_deref() == Some("dfdl")
                        && matches!(
                            name.local_name.as_str(),
                            "byte"
                                | "short"
                                | "int"
                                | "long"
                                | "unsignedByte"
                                | "unsignedShort"
                                | "unsignedInt"
                                | "unsignedLong"
                        );
                    // Reject DFDL/Daffodil extension functions (except pure casts) and functions
                    // that inspect infoset nodes, occurrences, bit positions, or force fn:error():
                    // - `error`: intentionally raises runtime processing error
                    // - `checkConstraints`: evaluates XSD facets on current node
                    // - `count`, `exists`, `empty`, `occursIndex`: query array/sequence state
                    // - `valueLength`, `contentLength`: query data-stream lengths
                    // - `namespace-uri`, `local-name`, `nilled`: inspect infoset metadata
                    // - `testBit`: inspects bit flags in binary values
                    if (matches!(name.prefix.as_deref(), Some("dfdl") | Some("dfdlx"))
                        && !is_dfdl_cast)
                        || matches!(
                            name.local_name.as_str(),
                            "error"
                                | "checkConstraints"
                                | "count"
                                | "exists"
                                | "empty"
                                | "valueLength"
                                | "contentLength"
                                | "namespace-uri"
                                | "local-name"
                                | "nilled"
                                | "occursIndex"
                                | "testBit"
                        )
                    {
                        return false;
                    }
                    // Remaining standard XPath functions are pure if every argument is pure.
                    args.iter().all(is_pure_constant_ast)
                }
            }
        }
        // Stage 5: Pre-evaluate constant numeric `dfdl:inputValueCalc` expressions at compile time so
        // static overflows, division by zero, and conversion failures surface as SDEs early.
        if let TermKind::Element(ref elem) = kind {
            // Only simple-type elements can carry inputValueCalc; complex IVC is rejected in HIR validation.
            if let crate::ir::CompiledType::Simple(st) = elem.type_ir {
                if let Some(crate::ir::DfdlProp::Expression(ref prop_expr)) =
                    properties.input_value_calc_prop
                {
                    let ast = &prop_expr.ast;

                    // Restrict eager constant-folding to numeric types with context-free ASTs.
                    // String/date IVC coercions or path-referencing expressions are evaluated later.
                    if st.is_numeric() && is_pure_constant_ast(ast) {
                        // Evaluate against an empty root context (no infoset, no variables).
                        let root_path = dfdl_core::expr::path::InfosetPath::root();
                        let mut ctx = dfdl_expression::ExprContext::new(None, &root_path, &[]);
                        match dfdl_expression::eval_expr(ast, &mut ctx) {
                            Ok(raw_val) => {
                                // Validate integer/float range and xs:positiveInteger (> 0) bounds.
                                // Pass `min_exclusive == Some("0")` so `xs:positiveInteger` rejects `0`.
                                if let Err(err) = dfdl_sir::common::coercion::coerce_and_validate_ivc_value_with_positive(
                                    &raw_val,
                                    &st,
                                    properties.facets.min_exclusive.as_deref() == Some("0"),
                                ) {
                                    // Escalate static numeric range violations immediately as SDEs;
                                    // non-range coercion nuances remain deferred to runtime.
                                    if err.code == Some(dfdl_types::error::DFDLErrorCode::ValueOutOfRange) {
                                        let msg = alloc::format!(
                                            "Schema Definition Error: Cannot convert on element '{}': {}",
                                            name.local_name, err.message
                                        );
                                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                    }
                                }
                            }
                            Err(err) => {
                                // Propagate deterministic static evaluation failures as SDEs:
                                // - ConversionFailed: invalid string/number cast
                                // - ValueOutOfRange: literal/cast overflow
                                // - IntegerDivByZero: constant division/modulo by 0
                                // - MaxHexDigitsExceeded: oversized hex literal
                                if matches!(
                                    err.code,
                                    Some(
                                        dfdl_types::error::DFDLErrorCode::ConversionFailed
                                            | dfdl_types::error::DFDLErrorCode::ValueOutOfRange
                                            | dfdl_types::error::DFDLErrorCode::IntegerDivByZero
                                            | dfdl_types::error::DFDLErrorCode::MaxHexDigitsExceeded
                                    )
                                ) {
                                    let msg = alloc::format!(
                                        "Schema Definition Error: on element '{}': {}",
                                        name.local_name,
                                        err.message
                                    );
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        &msg,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        // Stage 6: Compile any unparsed `dfdl:setVariable` value expressions and reject static conversion errors.
        // Tuple entries hold `(var_qname, compiled_ast_opt, raw_value_str)`.
        for (_, ast_opt, raw) in &mut properties.set_variables_compiled {
            // Parse raw value string if the XML front-end left `ast_opt` unpopulated.
            if ast_opt.is_none() {
                match dfdl_core::expr::PropertySyntax::parse(raw) {
                    // `{ ... }` expression body -> parse into ExprAst.
                    dfdl_core::expr::PropertySyntax::Expression(body) => {
                        *ast_opt = Some(dfdl_core::expr::parse_expr(body)?);
                    }
                    // Missing closing `}` -> report syntax error immediately.
                    dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                        return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                    }
                    // Plain literal values require no expression AST compilation.
                    dfdl_core::expr::PropertySyntax::Literal(_) => {}
                }
            }
            // Pre-evaluate constant setVariable expressions to catch invalid static casts
            // (e.g. `xs:long('abc')` or numeric conversions that fail deterministically).
            if let Some(ref ast) = *ast_opt {
                if is_pure_constant_ast(ast) {
                    let root_path = dfdl_core::expr::path::InfosetPath::root();
                    let mut ctx = dfdl_expression::ExprContext::new(None, &root_path, &[]);
                    if let Err(err) = dfdl_expression::eval_expr(ast, &mut ctx) {
                        if err.code == Some(dfdl_types::error::DFDLErrorCode::ConversionFailed) {
                            let msg = alloc::format!(
                                "Schema Definition Error: {} (from string to long)",
                                err.message
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
        }
        // Stage 7: Compile any unparsed `dfdl:newVariableInstance` defaultValue expressions.
        // Unlike `dfdl:setVariable`, `newVariableInstance` only parses the default expression AST
        // here; static evaluation/typing is handled by variable-scope lowering.
        for (_, ast_opt, raw_opt) in &mut properties.new_variable_instances_compiled {
            if ast_opt.is_none() {
                // `defaultValue` is optional on dfdl:newVariableInstance; skip when absent.
                if let Some(ref raw) = raw_opt {
                    match dfdl_core::expr::PropertySyntax::parse(raw) {
                        // Braced expression `{ ... }` -> parse into ExprAst.
                        dfdl_core::expr::PropertySyntax::Expression(body) => {
                            *ast_opt = Some(dfdl_core::expr::parse_expr(body)?);
                        }
                        // Unclosed `{ ...` -> immediate SDE.
                        dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                        }
                        // Plain literal default value -> no AST required.
                        dfdl_core::expr::PropertySyntax::Literal(_) => {}
                    }
                }
            }
        }
        // Stage 8: Precompile `dfdl:lengthPattern` regex once per term when present and non-empty.
        if let Some(ref mut ext) = properties.ext {
            if ext.length_pattern_regex.is_none() {
                if let Some(ref lp) = ext.length_pattern {
                    // Empty lengthPattern strings are ignored here (validated later if used).
                    if !lp.is_empty() {
                        // Compile using DFDL regex dialect (supporting DFDL character classes/escapes).
                        let re = dfdl_core::pattern::DfdlRegex::new(lp).map_err(|e| {
                            DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Invalid dfdl:lengthPattern '{}': {}",
                                    lp,
                                    e
                                ),
                            )
                        })?;
                        // Store in Arc so interned property clones share the compiled regex automaton.
                        ext.length_pattern_regex = Some(Arc::new(re));
                    }
                }
            }
        }
        // Stage 9: Precompile primary and extra `xs:pattern` facet regexes if not already compiled.
        if properties.facets.compiled_pattern.is_none() {
            if let Some(ref pat) = properties.facets.pattern {
                // Leave uncompilable XSD xs:pattern facets (e.g. lookarounds rejected by XSD Part 2)
                // uncompiled so dfdl:checkConstraints(.) fails at parse time per regexLookaheadFail2.
                properties.facets.compiled_pattern =
                    dfdl_core::pattern::DfdlRegex::new_xsd_pattern(pat)
                        .ok()
                        .map(Arc::new);
            }
        }
        // Precompile any additional inherited/restricted `xs:pattern` facet regexes.
        for (pat, compiled) in properties.facets.extra_patterns.iter_mut() {
            if compiled.is_none() {
                // Match primary pattern semantics: defer invalid XSD patterns to runtime checks.
                *compiled = dfdl_core::pattern::DfdlRegex::new_xsd_pattern(pat)
                    .ok()
                    .map(Arc::new);
            }
        }
        // Stage 10: Precompile `dfdl:assert` patterns or XPath test expressions depending on `testKind`.
        for assert_item in &mut properties.asserts {
            match assert_item.test_kind {
                crate::ir::TestKind::Pattern => {
                    // Compile assert regex eagerly so invalid patterns fail at schema compile time.
                    if assert_item.compiled_regex.is_none() {
                        let re = dfdl_core::pattern::DfdlRegex::new(&assert_item.test_expr).map_err(
                            |e| {
                                DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Schema Definition Error: Invalid regex pattern in dfdl:assert: '{}': {}",
                                        assert_item.test_expr, e
                                    ),
                                )
                            },
                        )?;
                        assert_item.compiled_regex = Some(re);
                    }
                }
                crate::ir::TestKind::Expression => {
                    // Strip `{ ... }` delimiters and parse the XPath test expression AST.
                    // Note: unbraced or literal expressions return `None` here and are handled downstream.
                    if assert_item.test_ast.is_none() {
                        if let Some(inner) = dfdl_core::expr::PropertySyntax::parse_expression_body(
                            &assert_item.test_expr,
                        )? {
                            assert_item.test_ast = Some(dfdl_core::expr::parse_expr(inner)?);
                        }
                    }
                }
            }
        }
        // Stage 11: Precompile `dfdl:discriminator` pattern regex or XPath expression AST.
        if let Some(ref disc) = properties.discriminator {
            if !disc.is_empty() {
                match properties.discriminator_test_kind {
                    crate::ir::TestKind::Pattern => {
                        // Box compiled regex to keep `ResolvedProperties` stack footprint small.
                        if properties.discriminator_regex.is_none() {
                            let re = dfdl_core::pattern::DfdlRegex::new(disc).map_err(|e| {
                                DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Schema Definition Error: Invalid regex pattern in dfdl:discriminator: '{}': {}",
                                        disc, e
                                    ),
                                )
                            })?;
                            properties.discriminator_regex = Some(alloc::boxed::Box::new(re));
                        }
                    }
                    crate::ir::TestKind::Expression => {
                        // Skip whitespace-only discriminator strings when building the AST.
                        if properties.discriminator_ast.is_none() && !disc.trim().is_empty() {
                            if let Some(inner) =
                                dfdl_core::expr::PropertySyntax::parse_expression_body(disc)?
                            {
                                properties.discriminator_ast = Some(alloc::boxed::Box::new(
                                    dfdl_core::expr::parse_expr(inner)?,
                                ));
                            }
                        }
                    }
                }
            }
        }
        // Stage 12: Precompile `dfdl:choiceDispatchKey` and enforce DFDL §15.1 requirement that it be an expression.
        if properties.choice_dispatch_key_ast.is_none() {
            if let Some(ref key_expr) = properties.choice_dispatch_key {
                let trimmed = key_expr.trim();
                if !trimmed.is_empty() {
                    match dfdl_core::expr::PropertySyntax::parse(trimmed) {
                        // Valid `{ ... }` expression -> compile and box AST.
                        dfdl_core::expr::PropertySyntax::Expression(inner) => {
                            properties.choice_dispatch_key_ast =
                                Some(alloc::boxed::Box::new(dfdl_core::expr::parse_expr(inner)?));
                        }
                        // Unclosed `{ ...` -> report unterminated DFDL expression syntax error.
                        dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                        }
                        // DFDL §15.1 forbids plain string literals for dfdl:choiceDispatchKey.
                        dfdl_core::expr::PropertySyntax::Literal(_) => {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: dfdl:choiceDispatchKey must be a DFDL expression '{...}'",
                            ));
                        }
                    }
                }
            }
        }
        // Stage 13: Resolve implicit alignment immediately for non-complex terms; complex elements defer
        // until `build()` Pass 2 once their target model group's alignment is finalized.
        if properties.is_alignment_implicit()
            && !matches!(
                kind,
                TermKind::Element(ref e)
                    if matches!(e.type_ir, crate::ir::CompiledType::Complex(_))
            )
        {
            let implicit_bits = compute_term_implicit_alignment_bits(&kind, &properties);
            apply_implicit_alignment_bits(&mut properties, implicit_bits);
        }
        // Allocate unique NodeId, deduplicate ResolvedProperties via Arc, and append the term.
        let id = self.alloc_id()?;
        let interned = self.intern_props(properties)?;
        let term = CompiledTerm {
            id,
            name,
            kind,
            properties: interned,
        };

        // First term added becomes the default root unless overridden by `set_root`.
        if self.root_id.is_none() {
            self.root_id = Some(id);
        }

        try_push(&mut self.terms, term)?;
        Ok(id)
    }

    /// Returns a reference to the resolved properties of a term by [`NodeId`].
    ///
    /// Performs a linear scan over `self.terms` during builder construction before `CompiledSchema`
    /// indexes terms for `O(1)` lookup.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term identifier.
    ///
    /// # Returns
    ///
    /// `Some(&ResolvedProperties)` if a term with `id` exists in the builder, or `None` otherwise.
    #[must_use]
    pub fn get_term_props(&self, id: NodeId) -> Option<&crate::ir::ResolvedProperties> {
        self.terms
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.properties.as_ref())
    }

    /// Returns a reference to a [`CompiledTerm`] by [`NodeId`].
    ///
    /// Performs a linear scan over `self.terms` during builder construction.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term identifier.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledTerm)` if present in `self.terms`, or `None` if `id` is unknown.
    #[must_use]
    pub fn get_term(&self, id: NodeId) -> Option<&CompiledTerm> {
        self.terms.iter().find(|t| t.id == id)
    }

    /// Sets the distinguished root element [`NodeId`].
    ///
    /// Overrides the default provisional root (the first term inserted). Multiple calls overwrite
    /// the previous selection; the final `root_id` must refer to an existing `TermKind::Element`
    /// in `self.terms` when [`Self::build`] runs.
    ///
    /// # Arguments
    ///
    /// - `root_id`: `NodeId` of the global root element. Validated during `build()` to ensure it
    ///   exists in `self.terms` and refers to `TermKind::Element`.
    #[inline]
    pub fn set_root(&mut self, root_id: NodeId) {
        self.root_id = Some(root_id);
    }

    /// Builds and validates the immutable [`CompiledSchema`] without path/signature checks.
    ///
    /// Consumes `self`, transferring `terms`, `variable_map`, tunables, `warnings`, and
    /// `source_name` into `CompiledSchemaParts`.
    ///
    /// Pass order:
    /// 1. Resolve [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) implicit
    ///    alignments across non-complex and complex terms.
    /// 2. Validate HIR structural integrity (`validate_hir_structural_parts`).
    /// 3. Lower bounded [`SemanticSchema`](dfdl_sir::semantic::SemanticSchema) (SIR).
    /// 4. Verify SIR structural, type, `ExprId`, and optimization invariants (`SemanticSchema::verify_invariants`).
    /// 5. Validate SIR semantic constraints (`validate_sir_semantic_parts`).
    ///
    /// Production schema compilation should prefer [`Self::build_with_path_validation`], which
    /// additionally runs `CompiledSchema::validate_query_style_paths` after SIR lowering.
    ///
    /// # Usage Guidance
    ///
    /// - Use `build` when inspecting the HIR `CompiledSchema` directly or in structural unit tests.
    /// - Use `build_semantic` when you need a `SemanticSchema` without static XPath path validation.
    /// - Use `build_with_path_validation` for full production schema compilation.
    ///
    /// # Returns
    ///
    /// A validated, immutable [`CompiledSchema`] ready for parsing/unparsing or further lowering.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition`, `DFDLErrorKind::ImplementationLimit`, or
    /// `DFDLErrorKind::InternalInvariant` if no root is set or any HIR/SIR validation pass fails.
    pub fn build(mut self) -> DFDLResult<CompiledSchema> {
        // Every compiled DFDL schema requires a distinguished global root element.
        let root_element_id = self.root_id.ok_or_else(|| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Cannot build schema IR without a root element",
            )
        })?;

        // Pass 1: resolve non-complex terms (simple elements, sequences, choices, group refs).
        // `add_term_with_props` already resolves most non-complex terms at insertion time, so
        // Pass 1 acts as an idempotent sweep catching terms added with raw properties or mutated
        // prior to `build()`, cloning and re-interning only when the resolved bits/alignment differ.
        // Iterate by index so we can inspect `self.terms[idx]` before mutating `self.interned_props`.
        for idx in 0..self.terms.len() {
            let pending_bits = self.terms.get(idx).and_then(|term| {
                // Defer complex elements to Pass 2 because their implicit alignment depends on their model group.
                if term.properties.is_alignment_implicit()
                    && !matches!(
                        term.kind,
                        TermKind::Element(ref e)
                            if matches!(e.type_ir, crate::ir::CompiledType::Complex(_))
                    )
                {
                    let implicit_bits =
                        compute_term_implicit_alignment_bits(&term.kind, &term.properties);
                    // Convert implicit bit alignment into the term's configured alignmentUnits.
                    let expected_align = match term.properties.alignment_units {
                        crate::ir::AlignmentUnits::Bits => implicit_bits,
                        crate::ir::AlignmentUnits::Bytes => implicit_bits.div_ceil(8).max(1),
                    };
                    let current_bits = term
                        .properties
                        .ext
                        .as_ref()
                        .map_or(0, |e| e.implicit_alignment_bits);
                    // Only clone and re-intern properties if the resolved alignment changed.
                    if current_bits != implicit_bits || term.properties.alignment != expected_align
                    {
                        return Some(implicit_bits);
                    }
                }
                None
            });
            // Re-intern updated properties when Pass 1 computed a new implicit alignment.
            if let Some(implicit_bits) = pending_bits {
                if let Some(mut updated) = self.terms.get(idx).map(|t| (*t.properties).clone()) {
                    apply_implicit_alignment_bits(&mut updated, implicit_bits);
                    let interned = self.intern_props(updated)?;
                    if let Some(term) = self.terms.get_mut(idx) {
                        term.properties = interned;
                    }
                }
            }
        }
        // Pass 2: DFDL §12.1 — complex element with `alignment="implicit"` inherits its model group's alignment.
        // Fast O(1) lookup by index when NodeIds are dense, falling back to linear scan otherwise.
        let find_term_ref = |id: NodeId| -> Option<&CompiledTerm> {
            let idx = id.0 as usize;
            if let Some(t) = self.terms.get(idx) {
                if t.id == id {
                    return Some(t);
                }
            }
            self.terms.iter().find(|t| t.id == id)
        };
        // Collect `(term_index, resolved_model_group_bits)` pairs before mutating `self.terms`
        // so the borrow of `self.terms` by `find_term_ref` ends cleanly prior to re-interning.
        let complex_aligns: Vec<(usize, usize)> = self
            .terms
            .iter()
            .enumerate()
            .filter_map(|(idx, term)| {
                // Only complex elements whose own alignment is still "implicit" inherit from their model group.
                if !term.properties.is_alignment_implicit() {
                    return None;
                }
                let TermKind::Element(ref elem) = term.kind else {
                    return None;
                };
                let crate::ir::CompiledType::Complex(mg_id) = elem.type_ir else {
                    return None;
                };
                // Follow GroupRef chains with `alignment="implicit"`, bounded by `terms.len()`
                // so cyclic graphs cannot loop indefinitely before HIR validation catches them.
                let mut cur_id = mg_id;
                let mut steps = 0usize;
                let mg_align = loop {
                    // Fallback to 1-bit alignment on excessive hop count (cycles fail later in HIR validation).
                    if steps >= self.terms.len() {
                        break 1usize;
                    }
                    steps = steps.saturating_add(1);
                    // Missing target terms also fall back to 1-bit here and fail in `validate_hir_view`.
                    let Some(mg_term) = find_term_ref(cur_id) else {
                        break 1usize;
                    };
                    // Continue through GroupRef only if the reference itself uses implicit alignment;
                    // an explicit alignment on the GroupRef overrides the target group's alignment.
                    if let TermKind::GroupRef(target_id) = mg_term.kind {
                        if mg_term.properties.is_alignment_implicit() {
                            cur_id = target_id;
                            continue;
                        }
                    }
                    // Alignment must be at least 1 bit even if a model group has 0 alignment.
                    break mg_term.properties.alignment_in_bits().max(1);
                };
                Some((idx, mg_align))
            })
            .collect();
        // Apply computed model-group alignments back to each implicit-alignment complex element.
        for (idx, mg_align) in complex_aligns {
            if let Some(mut updated) = self.terms.get(idx).map(|t| (*t.properties).clone()) {
                apply_implicit_alignment_bits(&mut updated, mg_align);
                let interned = self.intern_props(updated)?;
                if let Some(term) = self.terms.get_mut(idx) {
                    term.properties = interned;
                }
            }
        }

        // Hand off assembled HIR parts + tunables to `CompiledSchema` construction, which runs
        // `validate_hir_structural_parts`, `SemanticLowerer::lower`, and `validate_sir_semantic_parts`.
        CompiledSchema::try_from_builder_parts(crate::ir::schema::CompiledSchemaParts {
            root_element_id,
            terms: self.terms,
            variable_map: self.variable_map,
            disallow_signed_integer_length_1bit: self.disallow_signed_integer_length_1bit,
            max_occurs_bounds: self.max_occurs_bounds,
            unqualified_path_step_policy: self.unqualified_path_step_policy,
            max_hex_binary_length_in_bytes: self.max_hex_binary_length_in_bytes,
            max_skip_length_in_bytes: self.max_skip_length_in_bytes,
            disallow_expression_result_coercion: self.disallow_expression_result_coercion,
            truncate_datetime_to_millis: self.truncate_datetime_to_millis,
            disallow_extensions: self.disallow_extensions,
            compat_ivc_infoset_rsde: self.compat_ivc_infoset_rsde,
            warnings: self.warnings,
            source_name: self.source_name,
        })
    }

    /// Builds the HIR [`CompiledSchema`] and explicitly lowers it into an executable
    /// [`SemanticSchema`](dfdl_sir::semantic::SemanticSchema).
    ///
    /// Runs HIR construction (`self.build()`, including implicit alignment resolution and
    /// `validate_hir_structural_parts`), followed by `SemanticLowerer::lower` (which constructs
    /// `FramingPlan`, `PhysicalCodecPlan`, `TermAnalysis`, verifies SIR invariants, and executes
    /// `validate_sir_semantic_parts`). Skips static XPath query-style path resolution (`SIR-04`).
    ///
    /// # Returns
    ///
    /// The lowered `SemanticSchema` without query-style XPath path validation.
    ///
    /// # Errors
    ///
    /// Returns any HIR validation, SIR invariant, or SIR semantic validation error.
    pub fn build_semantic(self) -> DFDLResult<dfdl_sir::semantic::SemanticSchema> {
        let hir = self.build()?;
        crate::SemanticLowerer::lower(hir)
    }

    /// Builds the HIR [`CompiledSchema`], lowers it into [`SemanticSchema`](dfdl_sir::semantic::SemanticSchema),
    /// and executes full static XPath query-style path and expression-signature validation across
    /// all reachable enclosing contexts (`SIR-04`), returning `(error, warnings)` on failure so
    /// callers retain partial diagnostics.
    ///
    /// Prefer this entry point for end-to-end schema compilation so invalid relative/absolute
    /// XPath steps (e.g., referencing non-existent sibling or parent elements) and incompatible
    /// expression return types are caught prior to parsing/unparsing.
    ///
    /// # Returns
    ///
    /// Fully validated `SemanticSchema` ready for execution.
    ///
    /// # Errors
    ///
    /// Returns `(DFDLError, Vec<String>)` containing the failure alongside any warnings collected
    /// prior to or during lowering/path validation.
    pub fn build_with_path_validation(
        self,
    ) -> Result<dfdl_sir::semantic::SemanticSchema, (DFDLError, Vec<alloc::string::String>)> {
        // Snapshot pre-build warnings in case `self.build()` fails before lowering starts.
        let pre_warnings = self.warnings.clone();
        let hir = self.build().map_err(|err| (err, pre_warnings))?;
        crate::SemanticLowerer::lower_with_path_validation(hir)
    }
}

/// Computes DFDL Table 14 implicit alignment in bits for a [`crate::ir::CompiledType`].
///
/// Summarizes the mandatory alignment rules by representation and simple type:
/// - Complex types and model groups have 1-bit implicit alignment (complex elements later
///   inherit their model group's resolved alignment in `SchemaBuilder::build` Pass 2).
/// - `xs:string` and any text-represented non-`xs:hexBinary` simple type align to the
///   encoding's mandatory text alignment (`encoding_mandatory_alignment_bits`).
/// - `xs:hexBinary`, `xs:byte`, `xs:unsignedByte`, `xs:decimal`, `xs:integer`,
///   `xs:nonNegativeInteger`, and BCD/packed binary numbers/calendars align to 8 bits (1 byte).
/// - Binary `xs:short`/`xs:unsignedShort` align to 16 bits; binary `xs:int`/`xs:unsignedInt`,
///   `xs:float`, `xs:boolean`, and `binarySeconds` calendars align to 32 bits; binary
///   `xs:long`/`xs:unsignedLong`, `xs:double`, and `binaryMilliseconds` calendars align to 64 bits.
///
/// # DFDL Table 14 Mapping
///
/// | Type / Representation | Implicit Alignment (Bits) |
/// |---|---|
/// | `Complex(_)` | `1` (overridden in Pass 2 by model group alignment) |
/// | `xs:string` (any rep) or `Text` rep (non-`xs:hexBinary`) | `encoding_mandatory_alignment_bits(encoding)` |
/// | `xs:hexBinary` (note: exempt from text MTA) | `8` |
/// | `xs:byte`, `xs:unsignedByte`, `xs:decimal`, `xs:integer`, `xs:nonNegativeInteger` | `8` |
/// | `xs:short`, `xs:unsignedShort` | `16` (`Binary`) / `8` (BCD / Packed) |
/// | `xs:int`, `xs:unsignedInt` | `32` (`Binary`) / `8` (BCD / Packed) |
/// | `xs:long`, `xs:unsignedLong` | `64` (`Binary`) / `8` (BCD / Packed) |
/// | `xs:boolean`, `xs:float` | `32` |
/// | `xs:double` | `64` |
/// | `xs:date`, `xs:time`, `xs:dateTime` | `32` (`BinarySeconds`) / `64` (`BinaryMilliseconds`) / `8` (Packed / BCD) |
///
/// # Arguments
///
/// - `compiled_type`: Type descriptor (simple or complex) of the element.
/// - `props`: Resolved properties providing `encoding`, `representation`, `binary_number_rep`,
///   and `binary_calendar_rep()`.
///
/// # Returns
///
/// Implicit alignment in bits (`>= 1`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment & Table 14)
/// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (`binaryCalendarRep`)
#[must_use]
pub fn compute_type_implicit_alignment_bits(
    compiled_type: &crate::ir::CompiledType,
    props: &crate::ir::ResolvedProperties,
) -> usize {
    use crate::ir::{BinaryCalendarRep, BinaryNumberRep, CompiledType, Representation};
    use dfdl_infoset::DfdlSimpleType;

    // Mandatory text alignment (MTA) in bits for the resolved character encoding.
    // Lazy helper so non-text binary paths skip encoding mandatory alignment lookups.
    let mta_bits = || dfdl_core::encoding::encoding_mandatory_alignment_bits(props.encoding);
    match compiled_type {
        // Complex types have 1-bit base alignment; enclosing element or child framing adjusts alignment.
        CompiledType::Complex(_) => 1,
        CompiledType::Simple(st) => {
            // Strings always require encoding mandatory text alignment regardless of `representation`,
            // because string data is always character-decoded per DFDL Table 14.
            if *st == DfdlSimpleType::String {
                return mta_bits();
            }
            // Text-represented simple types (except `xs:hexBinary`, which stays byte-aligned even in text)
            // align to the encoding's mandatory text alignment (e.g., 8 bits UTF-8, 16 bits UTF-16).
            if *st != DfdlSimpleType::HexBinary && props.representation == Representation::Text {
                return mta_bits();
            }
            match st {
                // Unreachable due to early return above, retained for exhaustive match completeness.
                DfdlSimpleType::String => mta_bits(),
                // Binary `xs:boolean` occupies a 32-bit aligned word per DFDL Table 14.
                DfdlSimpleType::Boolean => 32,
                // Binary `xs:hexBinary`, 8-bit integers, and arbitrary-precision decimal/integer types align to bytes.
                DfdlSimpleType::HexBinary
                | DfdlSimpleType::Byte
                | DfdlSimpleType::UnsignedByte
                | DfdlSimpleType::Decimal
                | DfdlSimpleType::Integer
                | DfdlSimpleType::NonNegativeInteger => 8,
                // 16-bit integer types align to 16 bits in binary rep, or 8 bits in BCD/packed rep
                // because packed/BCD digits occupy byte/nibble sequences without 2-byte word alignment.
                DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => {
                    if props.binary_number_rep == BinaryNumberRep::Binary {
                        16
                    } else {
                        8
                    }
                }
                // 32-bit integer types align to 32 bits in binary rep, or 8 bits in BCD/packed rep.
                DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => {
                    if props.binary_number_rep == BinaryNumberRep::Binary {
                        32
                    } else {
                        8
                    }
                }
                // 64-bit integer types align to 64 bits in binary rep, or 8 bits in BCD/packed rep.
                DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => {
                    if props.binary_number_rep == BinaryNumberRep::Binary {
                        64
                    } else {
                        8
                    }
                }
                // IEEE 754 single- and double-precision floats align to 32 and 64 bits respectively
                // (regardless of IEEE vs IBM hexadecimal float byte ordering).
                DfdlSimpleType::Float => 32,
                DfdlSimpleType::Double => 64,
                // Binary calendars align to 32 bits (epoch seconds), 64 bits (epoch ms), or 8 bits (packed/BCD).
                DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
                    match props.binary_calendar_rep() {
                        // Unsigned/signed 32-bit seconds-since-epoch timestamp.
                        BinaryCalendarRep::BinarySeconds => 32,
                        // 64-bit milliseconds-since-epoch timestamp.
                        BinaryCalendarRep::BinaryMilliseconds => 64,
                        // Packed/BCD calendar digit formats are byte-oriented (`8` bits).
                        BinaryCalendarRep::Packed
                        | BinaryCalendarRep::Bcd
                        | BinaryCalendarRep::Ibm4690Packed => 8,
                    }
                }
            }
        }
    }
}

/// Computes DFDL Table 14 implicit alignment for `compiled_type` converted to `props.alignment_units`.
///
/// Converts the bit-level result of `compute_type_implicit_alignment_bits` into bytes
/// (rounding up via `div_ceil(8).max(1)`) when `props.alignment_units == AlignmentUnits::Bytes`.
///
/// # Arguments
///
/// - `compiled_type`: Element type descriptor.
/// - `props`: Resolved properties specifying representation, encoding, and `alignment_units`.
///
/// # Returns
///
/// Implicit alignment expressed in `props.alignment_units` (`>= 1`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment & `alignmentUnits`)
#[must_use]
pub fn compute_type_implicit_alignment(
    compiled_type: &crate::ir::CompiledType,
    props: &crate::ir::ResolvedProperties,
) -> usize {
    // First determine raw bit-level implicit alignment (e.g., 1, 8, 16, 32, or 64 bits).
    let bits = compute_type_implicit_alignment_bits(compiled_type, props);
    match props.alignment_units {
        // Keep exact bit count when schema specifies `alignmentUnits="bits"`.
        crate::ir::AlignmentUnits::Bits => bits,
        // Convert bit alignment to whole bytes, rounding partial bytes (e.g. 1 bit) up to 1 byte.
        crate::ir::AlignmentUnits::Bytes => bits.div_ceil(8).max(1),
    }
}

/// Applies resolved DFDL Table 14 implicit alignment bits to `props` before interning.
///
/// Stores the exact bit count in `props.ext_mut().implicit_alignment_bits` and updates
/// `props.alignment` in `props.alignment_units` (bits or ceiling-divided bytes, minimum `1`).
///
/// # Why Store Both Fields?
///
/// Retaining `implicit_alignment_bits` in extended properties lets SIR `FramingPlan` distinguish
/// bit-granular encoding alignment (e.g., 1-bit complex/group baseline) even when the user
/// configured `alignmentUnits="bytes"`, which rounds `props.alignment` up to whole bytes.
///
/// # Arguments
///
/// - `props`: Mutable `ResolvedProperties` record to update in place.
/// - `implicit_bits`: Resolved implicit alignment in bits (`>= 1`).
///
/// # Side Effects
///
/// Allocates `props.ext` lazily via `props.ext_mut()` if it was `None`.
fn apply_implicit_alignment_bits(props: &mut crate::ir::ResolvedProperties, implicit_bits: usize) {
    // Record exact bit-level implicit alignment in ExtendedProperties for downstream planners.
    props.ext_mut().implicit_alignment_bits = implicit_bits;
    // Update `props.alignment` in the configured alignmentUnits, clamping byte alignment to >= 1.
    props.alignment = match props.alignment_units {
        crate::ir::AlignmentUnits::Bits => implicit_bits,
        crate::ir::AlignmentUnits::Bytes => implicit_bits.div_ceil(8).max(1),
    };
}

/// Computes DFDL Table 14 implicit alignment bits for a compiled term.
///
/// Sequences, choices, and group references default to `1`-bit alignment; elements delegate to
/// `compute_type_implicit_alignment_bits`.
///
/// # Arguments
///
/// - `kind`: Term kind (`Sequence`, `Choice`, `GroupRef`, or `Element`).
/// - `props`: Resolved properties for the term.
///
/// # Returns
///
/// Implicit alignment in bits (`>= 1`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Table 14)
#[must_use]
pub fn compute_term_implicit_alignment_bits(
    kind: &TermKind,
    props: &crate::ir::ResolvedProperties,
) -> usize {
    match kind {
        // Model groups and references have no intrinsic scalar byte/word alignment requirement (`1` bit).
        TermKind::Sequence(_) | TermKind::Choice(_) | TermKind::GroupRef(_) => 1,
        // Elements derive implicit alignment from their simple/complex type and representation.
        TermKind::Element(elem) => compute_type_implicit_alignment_bits(&elem.type_ir, props),
    }
}

/// Unit test suite verifying programmatic schema construction, property interning,
/// expression/regex precompilation, HIR structural graph validation, and SIR semantic checks.
///
/// # Test Coverage Matrix
///
/// - **Core Builder & Graph Integrity**: `test_schema_builder_and_validation`,
///   `test_invalid_reference_rejection`, and `test_schema_builder_and_validation_error_branches`
///   cover root binding, dangling references, cycle detection, `Arc<ResolvedProperties>` interning,
///   `CompiledTerm` size bounds, and eager expression/regex compilation.
/// - **Wave PU-31 (`test_wave_pu31_builder_validations`)**: `xs:float` facet precision/formatting,
///   choice `choiceLengthKind` / `choiceDispatchKey` / `choiceBranchKey` / `choiceBranchKeyRanges`
///   collision checks, cardinality-gated `occursCountKind` validation, and `inputValueCalc` /
///   `outputValueCalc` restrictions.
/// - **Wave PU-37 (`test_wave_pu37_builder_validations`)**: `occursStopValue` literal vs.
///   expression and `%ES;` type gating, plus `initiatedContent="yes"` enforcement across
///   `Sequence` (SIR `has_representation`), `GroupRef` chains, and `Choice` branches.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Schema Definition Errors)
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`initiatedContent`)
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Properties)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Occurs Count Properties)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc` / `outputValueCalc`)
#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::field_reassign_with_default,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;
    use crate::ir::{CompiledElement, CompiledSequence, CompiledType, LengthKind};
    use dfdl_infoset::value::DfdlSimpleType;

    /// Verifies basic single-element schema construction and root element binding.
    ///
    /// # Phases
    /// - **Arrange**: Create a `SchemaBuilder` and register a scalar `xs:int` element `root`.
    /// - **Act**: Explicitly set `root` and call `SchemaBuilder::build`.
    /// - **Assert**: Compilation succeeds and `schema.root_element_id()` matches the registered ID.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
    #[test]
    fn test_schema_builder_and_validation() {
        // Arrange: construct a minimal single-element schema with scalar `xs:int` (`1..=1`).
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        // Act: register the element, bind it as root, and build the HIR/SIR schema.
        let id = builder
            .add_term(QName::local("root"), TermKind::Element(elem))
            .unwrap();
        // Calling `set_root` explicitly confirms idempotency with the provisional root assignment.
        builder.set_root(id);

        let schema = builder.build().unwrap();
        // Assert: compiled schema preserves the assigned root element NodeId.
        assert_eq!(schema.root_element_id(), id);
    }

    /// Verifies that a sequence referencing a non-existent member `NodeId` is rejected during `build`.
    ///
    /// # Phases
    /// - **Arrange**: Register a `CompiledSequence` containing dangling member `NodeId(999)`.
    /// - **Act**: Set the sequence as root and invoke `SchemaBuilder::build`.
    /// - **Assert**: Validation fails with an error before SIR lowering.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Schema Definition Errors)
    #[test]
    fn test_invalid_reference_rejection() {
        // Arrange: create a sequence pointing to an unallocated NodeId(999) (`next_id` only reached 1).
        let mut builder = SchemaBuilder::new();
        let seq = CompiledSequence {
            members: Vec::from([NodeId(999)]), // Non-existent ID
        };

        // Act: add the sequence, designate it as root, and attempt to build.
        let id = builder
            .add_term(QName::local("seq"), TermKind::Sequence(seq))
            .unwrap();
        builder.set_root(id);

        // Assert: missing member reference must fail validation in `validate_hir_view`.
        assert!(builder.build().is_err());
    }

    /// Verifies variable declarations, accessors, property interning, precompilation, and HIR/SIR error branches.
    ///
    /// # Covered Scenarios
    /// 1. `define_variable` / `define_variable_with_direction` and `get_term` / `get_term_props`.
    /// 2. Cardinality SDE (`minOccurs > maxOccurs`).
    /// 3. Dangling `Choice` branch and `GroupRef` target `NodeId`s.
    /// 4. Complex `lengthKind="pattern"` containing a binary simple descendant (`DFDL-12-088R`).
    /// 5. Missing root element and root `NodeId` pointing to an unallocated term.
    /// 6. Mutual reference cycle detection (`s1` <-> `s2`, and `c1` -> `c2` -> `c1`).
    /// 7. `Arc<ResolvedProperties>` deduplication (`Arc::ptr_eq`) and `CompiledTerm` size bound (`<= 160` bytes).
    /// 8. Eager precompilation of `separator_prop`, `length_prop`, `occurs_count_prop`,
    ///    `input_value_calc_prop`, `output_value_calc_prop`, `discriminator_ast`,
    ///    `choice_dispatch_key_ast`, `asserts[].compiled_regex`, and `facets.compiled_pattern`.
    /// 9. Invalid `dfdl:lengthPattern` regex, non-element root term, and dangling complex type ID.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091) (`dfdl:defineVariable`)
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Schema Definition Errors)
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc` / `outputValueCalc`)
    #[test]
    fn test_schema_builder_and_validation_error_branches() {
        use crate::ir::{CompiledChoice, Representation, ResolvedProperties};

        // 1. Arrange: declare a string variable with a default and a ParseOnly integer variable.
        // Verifies both `define_variable` (default External direction) and
        // `define_variable_with_direction` (explicit ParseOnly), plus `get_term` / `get_term_props`.
        let mut b = SchemaBuilder::new();
        b.define_variable(
            QName::local("v1"),
            DfdlSimpleType::String,
            Some(dfdl_infoset::value::DfdlValue::String("val".into())),
        );
        // ParseOnly variable without default value (must be initialized via setVariable before read).
        b.define_variable_with_direction(
            QName::local("v2"),
            DfdlSimpleType::Int,
            None,
            dfdl_core::expr::variables::VariableDirection::ParseOnly,
        );

        // Act: register a valid scalar `xs:int` element with default properties; `add_term_with_props`
        // normalizes implicit alignment and interns the properties into `Arc<ResolvedProperties>`.
        let elem_valid = CompiledElement {
            name: QName::local("e1"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let e1_id = b
            .add_term_with_props(
                QName::local("e1"),
                TermKind::Element(elem_valid),
                ResolvedProperties::default(),
            )
            .unwrap();

        // Assert: both `CompiledTerm` and its interned `ResolvedProperties` are retrievable by `NodeId`.
        assert!(b.get_term(e1_id).is_some());
        assert!(b.get_term_props(e1_id).is_some());

        // 2. Test `minOccurs > maxOccurs` rejection (5 > 2).
        // Per XML Schema Part 1 §3.8.2 and DFDL §16.1, a finite `maxOccurs` cannot be less than `minOccurs`.
        // Arrange: create an element whose lower cardinality bound (5) exceeds its upper bound (2).
        let mut b_min_max = SchemaBuilder::new();
        let elem_invalid = CompiledElement {
            name: QName::local("badOccurs"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 5,
            max_occurs: Some(2),
            is_nillable: false,
            default_value: None,
        };
        // Act: set as root and validate HIR structure (`validate_element_term`).
        let bad_id = b_min_max
            .add_term(QName::local("badOccurs"), TermKind::Element(elem_invalid))
            .unwrap();
        b_min_max.set_root(bad_id);
        // Assert: violates XSD cardinality invariant `minOccurs <= maxOccurs`.
        assert!(b_min_max.build().is_err());

        // 3a. Test non-existent choice branch reference (`NodeId(888)`).
        // Pass 1 HIR validation must reject dangling branch pointers before cycle detection or lowering.
        // Arrange: create a Choice referencing an unallocated branch `NodeId`.
        let mut b_choice = SchemaBuilder::new();
        let choice = CompiledChoice {
            branches: alloc::vec![NodeId(888)],
        };
        // Act & Assert: dangling Choice branch fails `validate_choice_term` in Pass 1.
        let c_id = b_choice
            .add_term(QName::local("choice"), TermKind::Choice(choice))
            .unwrap();
        b_choice.set_root(c_id);
        assert!(b_choice.build().is_err());

        // 3b. Test non-existent group ref target (`NodeId(777)`).
        // Pass 1 validates every `TermKind::GroupRef(target_id)` against the HIR term table.
        // Arrange: create a GroupRef pointing to an unallocated target `NodeId`.
        let mut b_grp = SchemaBuilder::new();
        // Act & Assert: dangling GroupRef target fails HIR validation.
        let g_id = b_grp
            .add_term(QName::local("grp"), TermKind::GroupRef(NodeId(777)))
            .unwrap();
        b_grp.set_root(g_id);
        assert!(b_grp.build().is_err());

        // 4. Test `lengthKind="pattern"` complex element with binary child rejection (DFDL-12-088R).
        // Pattern-length elements scan characters decoded under a regex; therefore every physically
        // represented simple descendant must use `representation="text"` (or ISO-8859-1 `xs:hexBinary`).
        // Arrange: create a binary `xs:int` child nested inside a `lengthKind="pattern"` complex root.
        let mut b_pat = SchemaBuilder::new();
        let mut bin_props = ResolvedProperties::default();
        // Explicitly mark child representation as `Representation::Binary` (`xs:int` in binary form).
        bin_props.representation = Representation::Binary;
        let bin_elem = CompiledElement {
            name: QName::local("binChild"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let bin_id = b_pat
            .add_term_with_props(
                QName::local("binChild"),
                TermKind::Element(bin_elem),
                bin_props,
            )
            .unwrap();

        // Wrap the binary element inside a Sequence model group.
        let seq_pat = CompiledSequence {
            members: alloc::vec![bin_id],
        };
        let seq_id = b_pat
            .add_term(QName::local("patSeq"), TermKind::Sequence(seq_pat))
            .unwrap();

        // Configure the parent complex element with lengthKind="pattern".
        let mut pat_props = ResolvedProperties::default();
        pat_props.length_kind = LengthKind::Pattern;
        let pat_elem = CompiledElement {
            name: QName::local("patRoot"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Act: attach root and build.
        let pat_root_id = b_pat
            .add_term_with_props(
                QName::local("patRoot"),
                TermKind::Element(pat_elem),
                pat_props,
            )
            .unwrap();
        b_pat.set_root(pat_root_id);
        // Assert: binary child under pattern-length complex element fails SDE via check_pattern_complex_descendants.
        assert!(b_pat.build().is_err());

        // 5a. Test `build` without any root element registered.
        // A builder with zero terms leaves `root_id == None`, which `build()` must reject immediately.
        // Arrange, Act & Assert: empty builder has `root_id == None` and fails.
        let b_no_root = SchemaBuilder::new();
        assert!(b_no_root.build().is_err());

        // 5b. Test root ID referring to a missing term (`NodeId(9999)`).
        // Calling `set_root` with a fabricated ID tests `validate_hir_view`'s root existence lookup.
        // Arrange, Act & Assert: dangling `root_id` fails lookup in `validate_hir_view`.
        let mut b_missing_root = SchemaBuilder::new();
        b_missing_root.set_root(NodeId(9999));
        assert!(b_missing_root.build().is_err());

        // 6. Test cycle detection in schema graph (two mutually referencing sequences).
        // Arrange: `NodeId(0)` (`s1`) points forward to `NodeId(1)` (`s2`), which points back to `s1`,
        // forming a 2-node mutual recursion cycle in the HIR graph.
        let mut b_cycle = SchemaBuilder::new();
        let s1_id = b_cycle
            .add_term(
                QName::local("s1"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![NodeId(1)],
                }),
            )
            .unwrap();
        let _s2_id = b_cycle
            .add_term(
                QName::local("s2"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![s1_id],
                }),
            )
            .unwrap();
        // Act & Assert: Pass 1 rejects non-element root (or Pass 2 rejects mutual cycle if wrapped);
        // see Scenario 9d below for a cycle rooted at a valid `Element`.
        b_cycle.set_root(s1_id);
        assert!(b_cycle.build().is_err());

        // 7. Test `Arc<ResolvedProperties>` interning and compact `CompiledTerm` memory footprint.
        // Every schema term embeds a `ResolvedProperties` pointer; keeping `CompiledTerm <= 160` bytes
        // ensures dense arrays of terms fit cleanly in CPU L1/L2 caches during HIR/SIR passes.
        assert!(core::mem::size_of::<CompiledTerm>() <= 160);
        // Arrange: create two distinct elements `a` and `b` with structurally identical properties (`length=4`).
        // After `add_term_with_props` normalizes `length_prop` (`Some(4) -> Constant(4)`) and applies
        // implicit 8-bit `xs:int` alignment, `p1` and `p2` still hash identically in `interned_props`.
        let mut b_intern = SchemaBuilder::new();
        let p1 = ResolvedProperties {
            length: Some(4),
            ..Default::default()
        };
        let p2 = ResolvedProperties {
            length: Some(4),
            ..Default::default()
        };
        // Register element `a` with `p1`: allocates the first shared `Arc<ResolvedProperties>` entry.
        let e1 = b_intern
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p1,
            )
            .unwrap();
        // Register element `b` with `p2`: deduplicated against `e1`'s `Arc` via `intern_props`.
        let e2 = b_intern
            .add_term_with_props(
                QName::local("b"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p2,
            )
            .unwrap();
        // Group both elements in a `Sequence` so the schema forms a single reachable root tree.
        let seq = b_intern
            .add_term(
                QName::local("s"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![e1, e2],
                }),
            )
            .unwrap();
        // Wrap the sequence under complex root element `doc` required by `validate_hir_view`.
        let doc = b_intern
            .add_term(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Act: build the schema and inspect the interned property pointers of both sibling elements.
        b_intern.set_root(doc);
        let built = b_intern.build().unwrap();
        // Assert: structurally identical properties share the exact same `Arc` allocation (`Arc::ptr_eq`).
        assert!(Arc::ptr_eq(
            &built.get_term(e1).unwrap().properties,
            &built.get_term(e2).unwrap().properties
        ));

        // 8. Verify builder precompilation populates all remaining regex/AST/DfdlProp fields.
        // Note: DFDL §17 forbids `inputValueCalc` and `outputValueCalc` on the same element (P2-3),
        // so IVC and OVC expression compilation are exercised on sibling elements (`pre` and `preOvc`).
        // Arrange: configure raw expression strings, pattern assert, discriminator, choiceDispatchKey, and xs:pattern facet.
        let mut b_pre = SchemaBuilder::new();
        let p_pre = ResolvedProperties {
            // Sequence/element separator literal retained through interning.
            separator_prop: Some(",".into()),
            // Constant length and occursCount wrappers synchronized with scalar fields (Stages 5 & 6).
            length_prop: Some(crate::ir::DfdlProp::constant(4)),
            occurs_count_prop: Some(crate::ir::DfdlProp::constant(2)),
            // Raw `{ 1 + 2 }` in Constant slot is promoted to a parsed Expression AST in Stage 3.
            input_value_calc_prop: Some(crate::ir::DfdlProp::constant("{ 1 + 2 }".into())),
            // Expression discriminator (`fn:true()`) compiled to boxed `discriminator_ast` in Stage 11.
            discriminator: Some("{ fn:true() }".into()),
            discriminator_test_kind: crate::ir::TestKind::Expression,
            // Expression choiceDispatchKey (`'A'`) compiled to boxed `choice_dispatch_key_ast` in Stage 12.
            choice_dispatch_key: Some("{ 'A' }".into()),
            // Pattern assert (`[0-9]+`) compiled to `compiled_regex` in Stage 10.
            asserts: alloc::vec![crate::ir::CompiledAssert {
                test_expr: "[0-9]+".into(),
                test_ast: None,
                compiled_regex: None,
                test_kind: crate::ir::TestKind::Pattern,
                failure_type: crate::ir::FailureType::ProcessingError,
                message: None,
            }],
            // Primary XSD `xs:pattern` facet (`[a-z]+`) compiled to `compiled_pattern` in Stage 9.
            facets: crate::ir::SimpleTypeFacets {
                pattern: Some("[a-z]+".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        // Sibling element exercises `output_value_calc_prop` `{ ../a }` promotion in Stage 4 independently.
        let p_pre_ovc = ResolvedProperties {
            output_value_calc_prop: Some(crate::ir::DfdlProp::constant("{ ../a }".into())),
            ..Default::default()
        };
        // Register `pre` (with IVC + assertions + discriminator + choiceDispatchKey + xs:pattern).
        let ep = b_pre
            .add_term_with_props(
                QName::local("pre"),
                TermKind::Element(CompiledElement {
                    name: QName::local("pre"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p_pre,
            )
            .unwrap();
        // Register `preOvc` (with OVC expression referencing sibling `../a`).
        let ep_ovc = b_pre
            .add_term_with_props(
                QName::local("preOvc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("preOvc"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p_pre_ovc,
            )
            .unwrap();
        // Wrap both sibling elements in Sequence `seq` under root complex element `doc`.
        let pre_seq = b_pre
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ep, ep_ovc],
                }),
            )
            .unwrap();
        let pre_root = b_pre
            .add_term(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(pre_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Act: build schema and inspect precompiled AST/regex slots on both interned property sets.
        b_pre.set_root(pre_root);
        let built_pre = b_pre.build().unwrap();
        let tp = &built_pre.get_term(ep).unwrap().properties;
        let tp_ovc = &built_pre.get_term(ep_ovc).unwrap().properties;
        // Assert: all expression ASTs and regexes were compiled eagerly during `add_term_with_props`.
        // Separator, length, and occursCount constants remain populated on the interned properties.
        assert!(tp.separator_prop.is_some());
        assert!(tp.length_prop.is_some());
        assert!(tp.occurs_count_prop.is_some());
        // Constant `{ 1 + 2 }` and `{ ../a }` strings were promoted to parsed Expression ASTs.
        assert!(tp
            .input_value_calc_prop
            .as_ref()
            .is_some_and(|p| p.is_expression()));
        assert!(tp_ovc
            .output_value_calc_prop
            .as_ref()
            .is_some_and(|p| p.is_expression()));
        // Discriminator, choiceDispatchKey, pattern assert, and xs:pattern facet are precompiled.
        assert!(tp.discriminator_ast.is_some());
        assert!(tp.choice_dispatch_key_ast.is_some());
        assert!(tp
            .asserts
            .first()
            .is_some_and(|a| a.compiled_regex.is_some()));
        assert!(tp.facets.compiled_pattern.is_some());

        // 9a. Wave C2: invalid regex in `lengthPattern` propagates SDE either at `add_term_with_props` or `build`.
        // Ensures malformed pattern lengths cannot silently postpone syntax failures until runtime parsing.
        // Arrange: unclosed character class `[unclosed` in `dfdl:lengthPattern`.
        let mut b_bad_pat = SchemaBuilder::new();
        let mut bad_pat_props = ResolvedProperties {
            length_kind: crate::ir::LengthKind::Pattern,
            ..Default::default()
        };
        // Inject syntactically invalid regex pattern directly into extended properties.
        bad_pat_props.ext_mut().length_pattern = Some("[unclosed".into());
        // Act: attempt to add the term and, if accepted, proceed through `build()`.
        let add_res = b_bad_pat.add_term_with_props(
            QName::local("bp"),
            TermKind::Element(CompiledElement {
                name: QName::local("bp"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            bad_pat_props,
        );
        // Accepting at `add_term_with_props` would still be caught at `build()`.
        let build_ok = add_res.map(|id| {
            b_bad_pat.set_root(id);
            b_bad_pat.build()
        });
        // Assert: fails with SchemaDefinition error at one of the two compile stages.
        assert!(matches!(build_ok, Err(_) | Ok(Err(_))));

        // 9b. Non-element root (a `Sequence` set as root) must fail with SDE.
        // DFDL documents always have an `Element` information item at the root (`validate_hir_view`).
        // Arrange: empty Sequence registered as the schema's root term.
        let mut b_non_elem = SchemaBuilder::new();
        let seq_root = b_non_elem
            .add_term(
                QName::local("s"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![],
                }),
            )
            .unwrap();
        // Act & Assert: `validate_hir_view` requires `root_element_id` to be `TermKind::Element`.
        b_non_elem.set_root(seq_root);
        assert!(b_non_elem.build().is_err());

        // 9c. Element with dangling `Complex(NodeId(999))` target must fail with SDE.
        // Arrange: Element whose `type_ir` points to a non-existent complex model group ID.
        let mut b_dangling = SchemaBuilder::new();
        let d_id = b_dangling
            .add_term(
                QName::local("d"),
                TermKind::Element(CompiledElement {
                    name: QName::local("d"),
                    type_ir: CompiledType::Complex(crate::ir::NodeId(999)),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Act & Assert: reference existence check in `validate_element_pattern_and_type` rejects missing target.
        b_dangling.set_root(d_id);
        assert!(b_dangling.build().is_err());

        // 9d. Cycle through `Sequence -> GroupRef -> Sequence` starting from a valid `Element` root.
        // Because Pass 1 requires root to be an Element and `Sequence -> GroupRef -> Sequence` has
        // valid local NodeIds, this exercises Pass 2 `detect_reference_cycles` in isolation.
        // Arrange: create empty sequence `c1`, GroupRef `c2 -> c1`, then patch `c1` to contain `c2`.
        let mut b_cyc = SchemaBuilder::new();
        let c1 = b_cyc
            .add_term(
                QName::local("c1"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![],
                }),
            )
            .unwrap();
        // Add `GroupRef(c1)` pointing back to sequence `c1`.
        let c2 = b_cyc
            .add_term(QName::local("c2"), TermKind::GroupRef(c1))
            .unwrap();
        // Close the cycle by mutating sequence `c1`'s members to reference group reference `c2`.
        b_cyc.terms[0].kind = TermKind::Sequence(CompiledSequence {
            members: alloc::vec![c2],
        });
        // Root at valid complex element `doc` wrapping `c1` so Pass 1 succeeds and Pass 2 runs DFS.
        let cyc_doc = b_cyc
            .add_term(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(c1),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Act & Assert: `detect_reference_cycles` catches the `Sequence -> GroupRef -> Sequence` back-edge.
        b_cyc.set_root(cyc_doc);
        assert!(b_cyc.build().is_err());
    }

    /// Verifies Wave PU-31 facet formatting, choice validation, `occursCountKind`, and IVC/OVC rules.
    ///
    /// # Covered Scenarios
    /// - **P1-9**: `xs:float` range facets (`minInclusive`, `maxInclusive`, `maxExclusive`) in native
    ///   `f32` precision, clean error message formatting, and `INF` / `-INF` bounds.
    /// - **P1-10**: Choice SDE checks (`choiceLengthKind="explicit"` without `choiceLength`,
    ///   unbraced literal `choiceDispatchKey`, mutual exclusion of `choiceDispatchKey` and
    ///   `initiatedContent="yes"`, duplicate `choiceBranchKey`, overlapping `choiceBranchKeyRanges`,
    ///   and missing branch keys under `choiceDispatchKey`).
    /// - **P1-11**: `occursCountKind` SDEs gated by `is_optional_or_array` (scalar `(1, Some(1))`
    ///   elements remain valid, whereas array/optional elements validate `Fixed`, `Expression`,
    ///   and typed `StopValue` tokens).
    /// - **P2-3**: Mutual exclusion of `inputValueCalc` and `outputValueCalc`, rejection of
    ///   `inputValueCalc` on complex elements, and rejection of direct `inputValueCalc` branches
    ///   in choices with `initiatedContent="yes"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Simple Types & Facets)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`initiatedContent`)
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Properties)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc` / `outputValueCalc`)
    #[test]
    fn test_wave_pu31_builder_validations() {
        use crate::ir::{
            CompiledChoice, CompiledElement, CompiledSequence, CompiledType, OccursCountKind,
            SimpleTypeFacets,
        };
        use dfdl_infoset::{DfdlSimpleType, DfdlValue};

        // Helper closure to construct, root, and run HIR+cycle+XPath validation (`build()`)
        // on a standalone element with configurable properties, type IR, and `(minOccurs, maxOccurs)`.
        let build_elem =
            |props: ResolvedProperties, ty: CompiledType, min: usize, max: Option<usize>| {
                // Initialize an isolated SchemaBuilder so each case verifies standalone element rules.
                let mut b = SchemaBuilder::new();
                let id = b
                    .add_term_with_props(
                        QName::local("e"),
                        TermKind::Element(CompiledElement {
                            name: QName::local("e"),
                            type_ir: ty,
                            min_occurs: min,
                            max_occurs: max,
                            is_nillable: false,
                            default_value: None,
                        }),
                        props,
                    )
                    .unwrap();
                // Root at element `e` and execute Pass 1 HIR validation + Pass 2 graph checks.
                b.set_root(id);
                b.build()
            };

        // P1-9: xs:float range bounds in native f32 + clean formatting + INF/NaN bounds.
        // Arrange: closed interval [0.1, 0.7] checked in native IEEE-754 `f32` precision so
        // binary-float boundary comparisons do not fail spuriously against decimal strings.
        let f_facets = SimpleTypeFacets {
            min_inclusive: Some("0.1".into()),
            max_inclusive: Some("0.7".into()),
            ..Default::default()
        };
        // Act & Assert: boundary values 0.1_f32 and 0.7_f32 pass inclusively.
        assert!(f_facets
            .validate_value_detailed(&DfdlValue::Float(0.1_f32))
            .is_ok());
        assert!(f_facets
            .validate_value_detailed(&DfdlValue::Float(0.7_f32))
            .is_ok());
        // Out-of-range 0.8_f32 fails, and its diagnostic message formats in `f32` precision.
        let f_err = f_facets
            .validate_value_detailed(&DfdlValue::Float(0.8_f32))
            .unwrap_err();
        // Verify error message formats f32 `0.8` cleanly rather than widening to `0.8000000119...`.
        assert!(
            !f_err.message.as_str().contains("0.800000"),
            "{}",
            f_err.message
        );
        // Arrange & Assert: +/-INF inclusive bounds accept infinities; maxExclusive="INF" rejects +INF
        // per XML Schema Part 2 §3.2.4 float lexical infinity rules.
        let inf_facets = SimpleTypeFacets {
            min_inclusive: Some("-INF".into()),
            max_inclusive: Some("INF".into()),
            ..Default::default()
        };
        assert!(inf_facets
            .validate_value_detailed(&DfdlValue::Float(f32::INFINITY))
            .is_ok());
        assert!(inf_facets
            .validate_value_detailed(&DfdlValue::Float(f32::NEG_INFINITY))
            .is_ok());
        let inf_err = SimpleTypeFacets {
            max_exclusive: Some("INF".into()),
            ..Default::default()
        }
        .validate_value_detailed(&DfdlValue::Float(f32::INFINITY))
        .unwrap_err();
        // Verify XSD infinity renders as "INF" rather than float-formatted "INF.0".
        assert!(
            !inf_err.message.as_str().contains("INF.0"),
            "{}",
            inf_err.message
        );

        // P1-10a: `choiceLengthKind="explicit"` without `dfdl:choiceLength` -> SDE.
        // DFDL §15.1 requires a concrete fixed `choiceLength` whenever `choiceLengthKind="explicit"`
        // so parsers and unparsers know the exact bounded choice frame width.
        // Arrange: Choice with `choice_length_kind=Explicit` and `choice_length=None`.
        let mut b_exp = SchemaBuilder::new();
        let e1 = b_exp
            .add_term(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Choice omits mandatory `choice_length` despite `choice_length_kind = Explicit`.
        let ch_exp = b_exp
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![e1],
                }),
                ResolvedProperties {
                    choice_length_kind: LengthKind::Explicit,
                    choice_length: None,
                    ..Default::default()
                },
            )
            .unwrap();
        // Wrap `ch_exp` in valid root complex element `doc` so validation reaches `validate_choice_term`.
        let r_exp = b_exp
            .add_term(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(ch_exp),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Act & Assert: missing `choiceLength` triggers `SchemaDefinition` error in `validate_choice_term`.
        b_exp.set_root(r_exp);
        assert_eq!(
            b_exp.build().unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );

        // P1-10b: Unbraced literal `choiceDispatchKey` and mutual exclusion with `initiatedContent="yes"`.
        // Arrange & Act: test `("1", false)` (forbidden unbraced literal dispatch key) and
        // `("{ 'a' }", true)` (forbidden simultaneous `choiceDispatchKey` + `initiatedContent="yes"`).
        for (dk, ic) in [("1", false), ("{ 'a' }", true)] {
            let mut b = SchemaBuilder::new();
            // Branch supplies valid `"a"` key (without an initiator) so any failure isolates `dk` / `ic` checks.
            let br = b
                .add_term_with_props(
                    QName::local("a"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("a"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        choice_branch_key: Some("a".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Case 1 fails in `add_term_with_props` Stage 12; Case 2 fails in Pass 1 `validate_choice_term`.
            let ch_res = b.add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![br],
                }),
                ResolvedProperties {
                    choice_dispatch_key: Some(dk.into()),
                    initiated_content: ic,
                    ..Default::default()
                },
            );
            // If choice registration succeeded (Case 2), wrap under root `doc` and run `build()`.
            let build_res = ch_res.map(|ch| {
                let r = b
                    .add_term(
                        QName::local("doc"),
                        TermKind::Element(CompiledElement {
                            name: QName::local("doc"),
                            type_ir: CompiledType::Complex(ch),
                            min_occurs: 1,
                            max_occurs: Some(1),
                            is_nillable: false,
                            default_value: None,
                        }),
                    )
                    .unwrap();
                b.set_root(r);
                b.build()
            });
            // Assert: both cases fail with a `SchemaDefinition` error at their respective pipeline stage.
            assert!(matches!(build_res, Err(_) | Ok(Err(_))));
        }

        // P1-10c: Duplicate `choiceBranchKey`, overlapping `choiceBranchKeyRanges`, and missing key -> SDE.
        // Matrix covers three collision/coverage violations under `choiceDispatchKey`:
        // 1. Both branches declare identical discrete key `"x"`.
        // 2. Closed ranges `[1, 5]` and `[5, 10]` share boundary integer `5` (inclusive overlap).
        // 3. Branch 1 declares neither `choiceBranchKey` nor `choiceBranchKeyRanges`.
        for (k1, r1, k2, r2) in [
            (Some("x"), None, Some("x"), None),
            (None, Some("1 5"), None, Some("5 10")),
            (None, None, Some("y"), None),
        ] {
            let mut b = SchemaBuilder::new();
            // Arrange: register first branch `a` with key/range `(k1, r1)`.
            let b1 = b
                .add_term_with_props(
                    QName::local("a"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("a"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        choice_branch_key: k1.map(Into::into),
                        choice_branch_key_ranges: r1.map(Into::into),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Arrange: register second branch `b` with key/range `(k2, r2)`.
            let b2 = b
                .add_term_with_props(
                    QName::local("b"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        choice_branch_key: k2.map(Into::into),
                        choice_branch_key_ranges: r2.map(Into::into),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Choice uses expression dispatch key `{ ../k }`, activating branch key/range totality and uniqueness checks.
            let ch = b
                .add_term_with_props(
                    QName::local("ch"),
                    TermKind::Choice(CompiledChoice {
                        branches: alloc::vec![b1, b2],
                    }),
                    ResolvedProperties {
                        choice_dispatch_key: Some("{ ../k }".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Wrap `ch` under complex root `doc` and run `build()`.
            let r = b
                .add_term(
                    QName::local("doc"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("doc"),
                        type_ir: CompiledType::Complex(ch),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Act & Assert: every invalid key/range combination produces a `SchemaDefinition` error.
            b.set_root(r);
            assert_eq!(b.build().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
        }

        // P1-11: occursCountKind SDEs gated by `is_optional_or_array` (DFDL §16.1).
        // Case A: Fixed cardinality on an array (`min=1, max=Some(2)`) fails because
        // `occursCountKind="fixed"` requires `minOccurs == maxOccurs` with a bounded `Some(max)`.
        assert!(build_elem(
            ResolvedProperties {
                occurs_count_kind: OccursCountKind::Fixed,
                ..Default::default()
            },
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(2),
        )
        .is_err());
        // Case B: Expression cardinality on an array/optional (`0..=2`) without `dfdl:occursCount`
        // fails because runtime repetition count has no expression source.
        assert!(build_elem(
            ResolvedProperties {
                occurs_count_kind: OccursCountKind::Expression,
                ..Default::default()
            },
            CompiledType::Simple(DfdlSimpleType::Int),
            0,
            Some(2),
        )
        .is_err());
        // Case C: Scalar element `(1, Some(1))` inheriting `occursCountKind="expression"` (or
        // `fixed`) remains valid per DFDL §16.1 because scalar elements are not arrays/optionals,
        // so `validate_element_occurs_count` skips array-only `occursCount` checks.
        assert!(build_elem(
            ResolvedProperties {
                occurs_count_kind: OccursCountKind::Expression,
                ..Default::default()
            },
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
        )
        .is_ok());
        // Case D: `occursCountKind="stopValue"` on an unbounded array (`0..unbounded`) of `xs:int`
        // validates each whitespace-delimited stop token in `occurs_stop_value` against the target
        // `DfdlSimpleType`; `"NOT_AN_INT"` cannot parse as `xs:int` and therefore raises an SDE.
        let mut sv_props = ResolvedProperties {
            occurs_count_kind: OccursCountKind::StopValue,
            ..Default::default()
        };
        sv_props.ext_mut().occurs_stop_value = Some("NOT_AN_INT".into());
        assert!(build_elem(sv_props, CompiledType::Simple(DfdlSimpleType::Int), 0, None).is_err());

        // P2-3a: Simultaneous `inputValueCalc` and `outputValueCalc` on the same element -> SDE.
        // Per DFDL §17, an element cannot simultaneously derive its infoset value during parse
        // and synthesize its unparse value from an expression; `validate_element_term` rejects it.
        assert!(build_elem(
            ResolvedProperties {
                input_value_calc_prop: Some(crate::ir::DfdlProp::constant("1".into())),
                output_value_calc_prop: Some(crate::ir::DfdlProp::constant("2".into())),
                ..Default::default()
            },
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
        )
        .is_err());

        // P2-3b: `inputValueCalc` attached to a Complex element -> SDE.
        // Per DFDL §17, `dfdl:inputValueCalc` computes a single simple scalar infoset value and is
        // illegal on elements whose `type_ir` is `CompiledType::Complex(_)`.
        // Arrange: create empty sequence `s` wrapped by complex root element `doc`.
        let mut b_c = SchemaBuilder::new();
        let seq_c = b_c
            .add_term(
                QName::local("s"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![],
                }),
            )
            .unwrap();
        let e_c = b_c
            .add_term_with_props(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(seq_c),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    input_value_calc_prop: Some(crate::ir::DfdlProp::constant("1".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        // Act & Assert: `validate_element_term` rejects `inputValueCalc` on complex elements.
        b_c.set_root(e_c);
        assert!(b_c.build().is_err());

        // P2-3c: Direct `inputValueCalc` branch in a Choice with `initiatedContent="yes"` -> SDE.
        // Per DFDL §14.2.1 and §15, when a choice relies on `initiatedContent="yes"`, every direct
        // branch must be initiated in the physical bitstream; an IVC branch consumes no bytes and
        // cannot serve as a discriminator, unlike an IVC sibling inside a `Sequence` (`2b` below).
        // Arrange: Choice (`initiated_content: true`) with single element branch `ivc`.
        let mut b_ic = SchemaBuilder::new();
        let ivc_br = b_ic
            .add_term_with_props(
                QName::local("ivc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ivc"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    input_value_calc_prop: Some(crate::ir::DfdlProp::constant("1".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        // Attach the IVC element directly to `ch.branches` so `validate_choice_term` inspects it.
        let ch_ic = b_ic
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![ivc_br],
                }),
                ResolvedProperties {
                    initiated_content: true,
                    ..Default::default()
                },
            )
            .unwrap();
        // Wrap `ch` inside a valid root complex element `doc` required by `SchemaBuilder::build`.
        let r_ic = b_ic
            .add_term(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(ch_ic),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Act & Assert: `validate_choice_term` rejects direct IVC branch under `initiatedContent="yes"`.
        b_ic.set_root(r_ic);
        assert!(b_ic.build().is_err());
    }

    /// Verifies Wave PU-37 semantic validations via `build_semantic` for `occursStopValue` and `initiatedContent`.
    ///
    /// # Pipeline Exercised
    /// Unlike unit checks that stop at `SchemaBuilder::build` (HIR + Pass 2 checks), these tests call
    /// `SchemaBuilder::build_semantic` so the full HIR validation -> SIR lowering -> Pass 3 SIR semantic
    /// validator (`validate_sir_semantic_parts`) executes end-to-end.
    ///
    /// # Covered Scenarios
    /// 1. **P2-5 (`occursStopValue`)**:
    ///    - Rejects unescaped DFDL `{...}` expressions and `%ES;` on `xs:int` arrays.
    ///    - Accepts `%ES;` on string/hexBinary types (`xs:string`, `xs:hexBinary`) and escaped
    ///      literal `{{stop}` on `xs:string`.
    /// 2. **P1-13 (`initiatedContent="yes"`)**:
    ///    - Rejects Sequence members with missing (`None`), empty (`""`), `%ES;`, or
    ///      `%WSP*;`-containing initiators during Pass 3 SIR validation.
    ///    - Accepts a Sequence containing a `GroupRef` whose target defines a non-empty initiator
    ///      alongside a non-represented `inputValueCalc` sibling element.
    ///    - Rejects a Choice branch lacking a non-empty initiator when `initiatedContent="yes"`
    ///      during Pass 1 HIR validation.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals & Escaped `{`)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Zero-Length Delimiter Tokens)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`initiatedContent`)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind="stopValue"`)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc` non-represented semantics)
    #[test]
    fn test_wave_pu37_builder_validations() {
        use crate::ir::{
            CompiledChoice, CompiledElement, CompiledSequence, CompiledType, DfdlProp,
            OccursCountKind,
        };
        use dfdl_infoset::DfdlSimpleType;

        // 1a. P2-5: `occursStopValue` rejects `{...}` expressions and `%ES;` on non-string/non-hexBinary.
        // Arrange: iterate forbidden tokens on an unbounded `xs:int` array (`minOccurs=0`, `maxOccurs=unbounded`),
        // which triggers `is_optional_or_array == true` in `validate_occurs_stop_value`.
        for bad_sv in ["{ ../s }", "%ES;"] {
            let mut sb = SchemaBuilder::new();
            // Configure `StopValue` mode and store the stop token in the extended properties slot.
            let mut props = ResolvedProperties {
                occurs_count_kind: OccursCountKind::StopValue,
                ..Default::default()
            };
            props.ext_mut().occurs_stop_value = Some(bad_sv.into());
            // Use `min_occurs: 0, max_occurs: None` so `is_optional_or_array` activates `occursStopValue` checks.
            let r = sb
                .add_term_with_props(
                    QName::local("arr"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("arr"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 0,
                        max_occurs: None,
                        is_nillable: false,
                        default_value: None,
                    }),
                    props,
                )
                .unwrap();
            // Act & Assert: `build_semantic` aborts in HIR Pass 1 with `SchemaDefinition`.
            sb.set_root(r);
            assert_eq!(
                sb.build_semantic().unwrap_err().kind,
                DFDLErrorKind::SchemaDefinition
            );
        }
        // 1b. P2-5: valid `%ES;` for `xs:string`/`xs:hexBinary` and escaped brace literal `{{stop}` for `xs:string`.
        // Per DFDL §6.3, a leading `{{` escapes a literal `{` rather than opening an expression,
        // and `%ES;` is valid only on string/hexBinary stop-value elements (`is_string_or_hex`).
        for (st, sv) in [
            (DfdlSimpleType::String, "%ES;"),
            (DfdlSimpleType::HexBinary, "%ES;"),
            (DfdlSimpleType::String, "{{stop}"),
        ] {
            // Arrange: attach candidate valid `(simple_type, stop_value)` pair to an unbounded array.
            let mut sb = SchemaBuilder::new();
            let mut props = ResolvedProperties {
                occurs_count_kind: OccursCountKind::StopValue,
                ..Default::default()
            };
            props.ext_mut().occurs_stop_value = Some(sv.into());
            // Register element term `arr` as root of the single-term schema.
            let r = sb
                .add_term_with_props(
                    QName::local("arr"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("arr"),
                        type_ir: CompiledType::Simple(st),
                        min_occurs: 0,
                        max_occurs: None,
                        is_nillable: false,
                        default_value: None,
                    }),
                    props,
                )
                .unwrap();
            // Act & Assert: valid stop-value literals pass both HIR validation and SIR lowering.
            sb.set_root(r);
            assert!(sb.build_semantic().is_ok());
        }

        // 2a. P1-13: `initiatedContent="yes"` rejects missing or zero-length-capable initiators on Sequence members.
        // Covers four failure modes evaluated by `is_empty_only_delim_token` and `validate_initiated_content_child`:
        // absent (`None`), empty string (`""`), empty-string entity (`%ES;`), and an alternative
        // list containing zero-or-more whitespace (`A %WSP*;`).
        for bad_init in [None, Some(""), Some("%ES;"), Some("A %WSP*;")] {
            let mut sb = SchemaBuilder::new();
            // Arrange: represented `xs:string` child element with candidate invalid initiator.
            let el = sb
                .add_term_with_props(
                    QName::local("a"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("a"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        initiator_prop: bad_init.map(DfdlProp::from),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Place `el` inside a `Sequence` configured with `initiated_content: true`.
            let seq = sb
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![el],
                    }),
                    ResolvedProperties {
                        initiated_content: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Wrap `seq` in root complex element `doc` so `build_semantic` can compile and lower it.
            let root = sb
                .add_term(
                    QName::local("doc"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("doc"),
                        type_ir: CompiledType::Complex(seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Act & Assert: Pass 3 SIR semantic validation (`validate_sir_semantic_parts`) rejects
            // the zero-length/missing initiator on the Sequence child with `SchemaDefinition`.
            sb.set_root(root);
            assert_eq!(
                sb.build_semantic().unwrap_err().kind,
                DFDLErrorKind::SchemaDefinition
            );
        }

        // 2b. `GroupRef` with initiator on target + non-represented IVC member inside a `Sequence` succeeds.
        // Unlike `Choice` (`validate_choice_term`), a `Sequence` permits non-represented `inputValueCalc`
        // members alongside initiated siblings, and resolves initiators through `GroupRef` chains.
        {
            let mut sb = SchemaBuilder::new();
            // Arrange: referenced group sequence `gseq` defines non-empty literal initiator `"G:"`.
            let gseq = sb
                .add_term_with_props(
                    QName::local("gseq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![],
                    }),
                    ResolvedProperties {
                        initiator_prop: Some("G:".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            // GroupRef `gref` carries no initiator of its own; `validate_initiated_content_child`
            // follows `TermKind::GroupRef(gseq)` to discover `"G:"` on the target group.
            let gref = sb
                .add_term(QName::local("gref"), TermKind::GroupRef(gseq))
                .unwrap();
            // Sibling `ivc` defines `inputValueCalc` (non-represented computed element), so DFDL
            // exempts it from needing a bitstream initiator inside the `Sequence`.
            let ivc = sb
                .add_term_with_props(
                    QName::local("ivc"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("ivc"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        input_value_calc_prop: Some(DfdlProp::constant("1".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Enclose `[gref, ivc]` in an `initiatedContent="yes"` Sequence and wrap under `doc`.
            let seq = sb
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![gref, ivc],
                    }),
                    ResolvedProperties {
                        initiated_content: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            let root = sb
                .add_term(
                    QName::local("doc"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("doc"),
                        type_ir: CompiledType::Complex(seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Act & Assert: Pass 1 HIR, Pass 2 graph/XPath, and Pass 3 SIR semantic validation all succeed.
            sb.set_root(root);
            assert!(sb.build_semantic().is_ok());

            // 2c. Choice with `initiatedContent="yes"` and branch lacking an initiator -> SDE.
            // Arrange: create uninitiated `xs:string` element `br` directly inside `Choice` `ch`.
            let mut sb_ch = SchemaBuilder::new();
            let br_bad = sb_ch
                .add_term(
                    QName::local("br"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("br"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Enable `initiatedContent="yes"` on the Choice so all direct branches must initiate.
            let ch = sb_ch
                .add_term_with_props(
                    QName::local("ch"),
                    TermKind::Choice(CompiledChoice {
                        branches: alloc::vec![br_bad],
                    }),
                    ResolvedProperties {
                        initiated_content: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Wrap `ch` in root element `doc` so schema compilation reaches Pass 1 HIR validation.
            let root_ch = sb_ch
                .add_term(
                    QName::local("doc"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("doc"),
                        type_ir: CompiledType::Complex(ch),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Act & Assert: HIR choice validation (`validate_choice_term`) rejects missing branch initiator with SchemaDefinition.
            sb_ch.set_root(root_ch);
            assert_eq!(
                sb_ch.build_semantic().unwrap_err().kind,
                DFDLErrorKind::SchemaDefinition
            );
        }
    }
}
