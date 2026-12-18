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

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{
    CompiledElement, CompiledSchema, CompiledTerm, LengthKind, NodeId, ResolvedProperties, TermKind,
};
use crate::types::QName;
use crate::util::try_push;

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
    pub variable_map: crate::expr::variables::VariableMap,
    /// Policy controlling how unqualified path steps in DFDL expressions are resolved.
    ///
    /// See [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221).
    pub unqualified_path_step_policy: crate::types::UnqualifiedPathStepPolicy,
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
            variable_map: crate::expr::variables::VariableMap::new(),
            unqualified_path_step_policy: Default::default(),
            max_hex_binary_length_in_bytes: None,
            max_skip_length_in_bytes: crate::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            disallow_signed_integer_length_1bit: false,
            max_occurs_bounds: None,
            disallow_expression_result_coercion: false,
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
        var_type: crate::infoset::value::DfdlSimpleType,
        default_value: Option<crate::infoset::value::DfdlValue>,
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
        var_type: crate::infoset::value::DfdlSimpleType,
        default_value: Option<crate::infoset::value::DfdlValue>,
        direction: crate::expr::variables::VariableDirection,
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
        var_type: crate::infoset::value::DfdlSimpleType,
        default_value: Option<crate::infoset::value::DfdlValue>,
        direction: crate::expr::variables::VariableDirection,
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
        mut properties: crate::schema::ir::ResolvedProperties,
    ) -> DFDLResult<NodeId> {
        // Stage 1: Normalize `encoding` / `encoding_prop` and cache encoding bit widths.
        // When callers construct ResolvedProperties with an expression string in `encoding`
        // (e.g. `"{ ../enc }"`), `encoding_prop` may still be a `Constant`; promote it to an
        // `Expression` property while retaining `EncodingKind::parse_name` for constant cases.
        if properties.encoding_prop.is_constant()
            && !crate::expr::PropertySyntax::parse(properties.encoding.as_str()).is_literal()
        {
            // Parse the `{ ... }` expression body and rewrap the EncodingKind converter.
            properties.encoding_prop = crate::schema::ir::DfdlProp::parse_with(
                properties.encoding.as_str(),
                |s| crate::encoding::EncodingKind::parse_name(s).map_err(Into::into),
            )?;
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
            (Some(len), Some(crate::schema::ir::DfdlProp::Constant(prop_len)))
                if len != *prop_len =>
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal HIR invariant error: conflicting constant length and length_prop",
                ));
            }
            // Caller only set `length_prop = Constant(n)`: mirror into `length` for fast access.
            (None, Some(crate::schema::ir::DfdlProp::Constant(prop_len))) => {
                properties.length = Some(*prop_len);
            }
            // Caller only set scalar `length = Some(n)`: synthesize `length_prop = Constant(n)`.
            (Some(len), None) => {
                properties.length_prop = Some(crate::schema::ir::DfdlProp::constant(len));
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
            if let Some(crate::schema::ir::DfdlProp::Constant(ref c)) = calc_slot {
                // Only promote strings wrapped in `{ ... }`; invalid ASTs fall through cleanly
                // so downstream SIR/expression checks can report context-specific errors.
                if let Some(inner) = crate::expr::PropertySyntax::parse_expression_body(c)? {
                    if let Ok(ast) = crate::expr::parse_expr(inner) {
                        *calc_slot = Some(crate::schema::ir::DfdlProp::expression(c.clone(), ast));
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
        fn is_pure_constant_ast(node: &crate::expr::ast::ExprAst) -> bool {
            match node {
                // Scalar XPath/DFDL literals (numbers, strings, booleans) are always constant.
                crate::expr::ast::ExprAst::Literal(_) => true,
                // Variable references and infoset paths depend on runtime parse/unparse state.
                crate::expr::ast::ExprAst::Variable(_)
                | crate::expr::ast::ExprAst::Path(_) => false,
                // Unary operators (+, -, fn:not) preserve purity of their operand.
                crate::expr::ast::ExprAst::Unary { expr, .. } => is_pure_constant_ast(expr),
                // Binary arithmetic, comparison, and boolean operators are pure iff both sides are pure.
                crate::expr::ast::ExprAst::Binary { left, right, .. } => {
                    is_pure_constant_ast(left) && is_pure_constant_ast(right)
                }
                // Conditional branches are pure iff condition and both arms are constant.
                crate::expr::ast::ExprAst::IfThenElse {
                    cond,
                    then_expr,
                    else_expr,
                } => {
                    is_pure_constant_ast(cond)
                        && is_pure_constant_ast(then_expr)
                        && is_pure_constant_ast(else_expr)
                }
                crate::expr::ast::ExprAst::FnCall { name, args } => {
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
            if let crate::schema::ir::CompiledType::Simple(st) = elem.type_ir {
                if let Some(crate::schema::ir::DfdlProp::Expression(ref prop_expr)) =
                    properties.input_value_calc_prop
                {
                    let ast = &prop_expr.ast;

                    // Restrict eager constant-folding to numeric types with context-free ASTs.
                    // String/date IVC coercions or path-referencing expressions are evaluated later.
                    if st.is_numeric() && is_pure_constant_ast(ast) {
                        // Evaluate against an empty root context (no infoset, no variables).
                        let root_path = crate::types::InfosetPath::root();
                        let mut ctx = crate::expr::ExprContext::new(None, &root_path, &[]);
                        match crate::expr::eval_expr(ast, &mut ctx) {
                            Ok(raw_val) => {
                                // Validate integer/float range and xs:positiveInteger (> 0) bounds.
                                // Pass `min_exclusive == Some("0")` so `xs:positiveInteger` rejects `0`.
                                if let Err(err) = crate::kernel::shared::coercion::coerce_and_validate_ivc_value_with_positive(
                                    &raw_val,
                                    &st,
                                    properties.facets.min_exclusive.as_deref() == Some("0"),
                                ) {
                                    // Escalate static numeric range violations immediately as SDEs;
                                    // non-range coercion nuances remain deferred to runtime.
                                    if err.code == Some(crate::error::DFDLErrorCode::ValueOutOfRange) {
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
                                        crate::error::DFDLErrorCode::ConversionFailed
                                            | crate::error::DFDLErrorCode::ValueOutOfRange
                                            | crate::error::DFDLErrorCode::IntegerDivByZero
                                            | crate::error::DFDLErrorCode::MaxHexDigitsExceeded
                                    )
                                ) {
                                    let msg = alloc::format!(
                                        "Schema Definition Error: on element '{}': {}",
                                        name.local_name, err.message
                                    );
                                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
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
                match crate::expr::PropertySyntax::parse(raw) {
                    // `{ ... }` expression body -> parse into ExprAst.
                    crate::expr::PropertySyntax::Expression(body) => {
                        *ast_opt = Some(crate::expr::parse_expr(body)?);
                    }
                    // Missing closing `}` -> report syntax error immediately.
                    crate::expr::PropertySyntax::UnterminatedExpression(u) => {
                        return Err(crate::expr::PropertySyntax::unterminated_error(u));
                    }
                    // Plain literal values require no expression AST compilation.
                    crate::expr::PropertySyntax::Literal(_) => {}
                }
            }
            // Pre-evaluate constant setVariable expressions to catch invalid static casts
            // (e.g. `xs:long('abc')` or numeric conversions that fail deterministically).
            if let Some(ref ast) = *ast_opt {
                if is_pure_constant_ast(ast) {
                    let root_path = crate::types::InfosetPath::root();
                    let mut ctx = crate::expr::ExprContext::new(None, &root_path, &[]);
                    if let Err(err) = crate::expr::eval_expr(ast, &mut ctx) {
                        if err.code == Some(crate::error::DFDLErrorCode::ConversionFailed) {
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
                    match crate::expr::PropertySyntax::parse(raw) {
                        // Braced expression `{ ... }` -> parse into ExprAst.
                        crate::expr::PropertySyntax::Expression(body) => {
                            *ast_opt = Some(crate::expr::parse_expr(body)?);
                        }
                        // Unclosed `{ ...` -> immediate SDE.
                        crate::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(crate::expr::PropertySyntax::unterminated_error(u));
                        }
                        // Plain literal default value -> no AST required.
                        crate::expr::PropertySyntax::Literal(_) => {}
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
                        let re = crate::pattern::DfdlRegex::new(lp).map_err(|e| {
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
                    crate::pattern::DfdlRegex::new_xsd_pattern(pat)
                        .ok()
                        .map(Arc::new);
            }
        }
        // Precompile any additional inherited/restricted `xs:pattern` facet regexes.
        for (pat, compiled) in properties.facets.extra_patterns.iter_mut() {
            if compiled.is_none() {
                // Match primary pattern semantics: defer invalid XSD patterns to runtime checks.
                *compiled = crate::pattern::DfdlRegex::new_xsd_pattern(pat)
                    .ok()
                    .map(Arc::new);
            }
        }
        // Stage 10: Precompile `dfdl:assert` patterns or XPath test expressions depending on `testKind`.
        for assert_item in &mut properties.asserts {
            match assert_item.test_kind {
                crate::schema::ir::TestKind::Pattern => {
                    // Compile assert regex eagerly so invalid patterns fail at schema compile time.
                    if assert_item.compiled_regex.is_none() {
                        let re = crate::pattern::DfdlRegex::new(&assert_item.test_expr).map_err(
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
                crate::schema::ir::TestKind::Expression => {
                    // Strip `{ ... }` delimiters and parse the XPath test expression AST.
                    // Note: unbraced or literal expressions return `None` here and are handled downstream.
                    if assert_item.test_ast.is_none() {
                        if let Some(inner) =
                            crate::expr::PropertySyntax::parse_expression_body(&assert_item.test_expr)?
                        {
                            assert_item.test_ast = Some(crate::expr::parse_expr(inner)?);
                        }
                    }
                }
            }
        }
        // Stage 11: Precompile `dfdl:discriminator` pattern regex or XPath expression AST.
        if let Some(ref disc) = properties.discriminator {
            if !disc.is_empty() {
                match properties.discriminator_test_kind {
                    crate::schema::ir::TestKind::Pattern => {
                        // Box compiled regex to keep `ResolvedProperties` stack footprint small.
                        if properties.discriminator_regex.is_none() {
                            let re = crate::pattern::DfdlRegex::new(disc).map_err(|e| {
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
                    crate::schema::ir::TestKind::Expression => {
                        // Skip whitespace-only discriminator strings when building the AST.
                        if properties.discriminator_ast.is_none() && !disc.trim().is_empty() {
                            if let Some(inner) =
                                crate::expr::PropertySyntax::parse_expression_body(disc)?
                            {
                                properties.discriminator_ast =
                                    Some(alloc::boxed::Box::new(crate::expr::parse_expr(inner)?));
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
                    match crate::expr::PropertySyntax::parse(trimmed) {
                        // Valid `{ ... }` expression -> compile and box AST.
                        crate::expr::PropertySyntax::Expression(inner) => {
                            properties.choice_dispatch_key_ast =
                                Some(alloc::boxed::Box::new(crate::expr::parse_expr(inner)?));
                        }
                        // Unclosed `{ ...` -> report unterminated DFDL expression syntax error.
                        crate::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(crate::expr::PropertySyntax::unterminated_error(u));
                        }
                        // DFDL §15.1 forbids plain string literals for dfdl:choiceDispatchKey.
                        crate::expr::PropertySyntax::Literal(_) => {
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
                    if matches!(e.type_ir, crate::schema::ir::CompiledType::Complex(_))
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
    pub fn get_term_props(&self, id: NodeId) -> Option<&crate::schema::ir::ResolvedProperties> {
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
    /// `source_name` into [`CompiledSchemaParts`](crate::schema::ir::schema::CompiledSchemaParts).
    ///
    /// Pass order:
    /// 1. Resolve [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) implicit
    ///    alignments across non-complex and complex terms.
    /// 2. Validate HIR structural integrity (`validate_hir_structural_parts`).
    /// 3. Lower bounded [`SemanticSchema`](crate::schema::semantic::SemanticSchema) (SIR).
    /// 4. Verify SIR structural, type, `ExprId`, and optimization invariants (`SemanticSchema::verify_invariants`).
    /// 5. Validate SIR semantic constraints (`validate_sir_semantic_parts`).
    ///
    /// Production schema compilation should prefer [`Self::build_with_path_validation`], which
    /// additionally runs [`CompiledSchema::validate_query_style_paths`] after SIR lowering.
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
                            if matches!(e.type_ir, crate::schema::ir::CompiledType::Complex(_))
                    )
                {
                    let implicit_bits =
                        compute_term_implicit_alignment_bits(&term.kind, &term.properties);
                    // Convert implicit bit alignment into the term's configured alignmentUnits.
                    let expected_align = match term.properties.alignment_units {
                        crate::schema::ir::AlignmentUnits::Bits => implicit_bits,
                        crate::schema::ir::AlignmentUnits::Bytes => {
                            implicit_bits.div_ceil(8).max(1)
                        }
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
                let crate::schema::ir::CompiledType::Complex(mg_id) = elem.type_ir else {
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
        CompiledSchema::try_from_builder_parts(crate::schema::ir::schema::CompiledSchemaParts {
            root_element_id,
            terms: self.terms,
            variable_map: self.variable_map,
            disallow_signed_integer_length_1bit: self.disallow_signed_integer_length_1bit,
            max_occurs_bounds: self.max_occurs_bounds,
            unqualified_path_step_policy: self.unqualified_path_step_policy,
            max_hex_binary_length_in_bytes: self.max_hex_binary_length_in_bytes,
            max_skip_length_in_bytes: self.max_skip_length_in_bytes,
            disallow_expression_result_coercion: self.disallow_expression_result_coercion,
            warnings: self.warnings,
            source_name: self.source_name,
        })
    }

    /// Builds the HIR [`CompiledSchema`] and explicitly lowers it into an executable
    /// [`SemanticSchema`](crate::schema::semantic::SemanticSchema).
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
    pub fn build_semantic(self) -> DFDLResult<crate::schema::semantic::SemanticSchema> {
        let hir = self.build()?;
        crate::schema::semantic::SemanticLowerer::lower(hir)
    }

    /// Builds the HIR [`CompiledSchema`], lowers it into [`SemanticSchema`](crate::schema::semantic::SemanticSchema),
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
    ) -> Result<crate::schema::semantic::SemanticSchema, (DFDLError, Vec<alloc::string::String>)> {
        // Snapshot pre-build warnings in case `self.build()` fails before lowering starts.
        let pre_warnings = self.warnings.clone();
        let hir = self.build().map_err(|err| (err, pre_warnings))?;
        crate::schema::semantic::SemanticLowerer::lower_with_path_validation(hir)
    }
}

/// Computes DFDL Table 14 implicit alignment in bits for a [`crate::schema::ir::CompiledType`].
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
    compiled_type: &crate::schema::ir::CompiledType,
    props: &crate::schema::ir::ResolvedProperties,
) -> usize {
    use crate::infoset::DfdlSimpleType;
    use crate::schema::ir::{BinaryCalendarRep, BinaryNumberRep, CompiledType, Representation};

    // Mandatory text alignment (MTA) in bits for the resolved character encoding.
    // Lazy helper so non-text binary paths skip encoding mandatory alignment lookups.
    let mta_bits = || crate::encoding::encoding_mandatory_alignment_bits(props.encoding);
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
    compiled_type: &crate::schema::ir::CompiledType,
    props: &crate::schema::ir::ResolvedProperties,
) -> usize {
    // First determine raw bit-level implicit alignment (e.g., 1, 8, 16, 32, or 64 bits).
    let bits = compute_type_implicit_alignment_bits(compiled_type, props);
    match props.alignment_units {
        // Keep exact bit count when schema specifies `alignmentUnits="bits"`.
        crate::schema::ir::AlignmentUnits::Bits => bits,
        // Convert bit alignment to whole bytes, rounding partial bytes (e.g. 1 bit) up to 1 byte.
        crate::schema::ir::AlignmentUnits::Bytes => bits.div_ceil(8).max(1),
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
fn apply_implicit_alignment_bits(
    props: &mut crate::schema::ir::ResolvedProperties,
    implicit_bits: usize,
) {
    // Record exact bit-level implicit alignment in ExtendedProperties for downstream planners.
    props.ext_mut().implicit_alignment_bits = implicit_bits;
    // Update `props.alignment` in the configured alignmentUnits, clamping byte alignment to >= 1.
    props.alignment = match props.alignment_units {
        crate::schema::ir::AlignmentUnits::Bits => implicit_bits,
        crate::schema::ir::AlignmentUnits::Bytes => implicit_bits.div_ceil(8).max(1),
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
    props: &crate::schema::ir::ResolvedProperties,
) -> usize {
    match kind {
        // Model groups and references have no intrinsic scalar byte/word alignment requirement (`1` bit).
        TermKind::Sequence(_) | TermKind::Choice(_) | TermKind::GroupRef(_) => 1,
        // Elements derive implicit alignment from their simple/complex type and representation.
        TermKind::Element(elem) => compute_type_implicit_alignment_bits(&elem.type_ir, props),
    }
}

/// Returns `true` if a single delimiter token can match the empty string.
///
/// Specifically, accepts an empty string or a concatenation consisting exclusively of
/// DFDL `%ES;` (empty string) and `%WSP*;` (zero-or-more whitespace) character entities.
/// Compound tokens like `%ES;foo` or `%WSP+;%ES;` return `false` because they always require at
/// least one character (`foo` or whitespace) to match on the stream.
///
/// # Arguments
///
/// - `tok`: Whitespace-delimited token from a DFDL delimiter list (`dfdl:initiator`, etc.).
///
/// # Returns
///
/// `true` if `tok` can match zero characters on the input stream; `false` if it always
/// requires at least one character/byte.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL Character Entities)
fn is_empty_only_delim_token(tok: &str) -> bool {
    let mut rest = tok;
    // Empty slice trivially matches 0 characters.
    if rest.is_empty() {
        return true;
    }
    // Greedily strip repeated `%ES;` or `%WSP*;` entities; any remaining non-empty character or
    // non-nullable entity (e.g. `%WSP+;`, `%SP;`) proves the token always consumes >= 1 character.
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("%ES;") {
            rest = r;
        } else if let Some(r) = rest.strip_prefix("%WSP*;") {
            rest = r;
        } else {
            // Remaining suffix requires at least one literal character or mandatory whitespace.
            return false;
        }
    }
    true
}

/// Validates a child term of a Sequence or Choice that specifies `dfdl:initiatedContent="yes"`.
///
/// Follows `GroupRef` chains up to `MAX_COMPILE_GRAPH_DEPTH` to find the effective `dfdl:initiator`
/// and target term. Under DFDL `initiatedContent="yes"`:
/// - Members that have `dfdl:inputValueCalc` (no physical representation) are skipped.
/// - Otherwise, the child (or its resolved `GroupRef` target) must specify a non-empty
///   `dfdl:initiator` that cannot match zero-length data (e.g., no `%ES;` or `%WSP*;` tokens).
/// - Nillable target elements must not use `nilValueDelimiterPolicy="none"` or `"terminator"`,
///   because the initiator is required to distinguish initiated branches/members.
///
/// # Arguments
///
/// - `view`: Read-only HIR term lookup view.
/// - `child_id`: `NodeId` of the Sequence member or Choice branch.
/// - `parent_kind`: Diagnostic label (`"Sequence"` or `"Choice"`).
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if the initiator is missing, matches empty/zero-length
/// data, or conflicts with `nilValueDelimiterPolicy`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`initiatedContent`)
/// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`nilValueDelimiterPolicy`)
fn validate_initiated_content_child(
    view: &HirValidationView<'_>,
    child_id: NodeId,
    parent_kind: &str,
) -> DFDLResult<()> {
    // Elements with `dfdl:inputValueCalc` on the direct child have no physical representation.
    // Record this before walking `GroupRef`s so a child element's own IVC short-circuits cleanly;
    // note that `Choice` checks (`validate_choice_term`) already rejected direct IVC branches earlier.
    let direct_ivc = view
        .get_term(child_id)
        .is_some_and(|t| t.properties.input_value_calc_prop.is_some());
    // Traversal state while dereferencing optional `GroupRef` chains:
    // - `cur_id` advances along `TermKind::GroupRef(inner_id)`.
    // - `resolved_init` captures the highest-precedence non-empty initiator along the chain
    //   (retaining an empty constant only as a placeholder so a missing vs empty diagnostic differs).
    // - `child_name` latches on the outermost node for error messages.
    // - `target_term_opt` holds the final concrete `Element`, `Sequence`, or `Choice` target.
    let mut cur_id = child_id;
    let mut resolved_init: Option<&crate::schema::ir::DfdlProp<alloc::string::String>> = None;
    let mut child_name: &str = "member";
    let mut target_term_opt: Option<&CompiledTerm> = None;
    // Walk through `GroupRef` indirections to locate the effective initiator and target term,
    // bounding iterations by `MAX_COMPILE_GRAPH_DEPTH` in case an invalid cycle exists.
    for _ in 0..crate::limits::MAX_COMPILE_GRAPH_DEPTH {
        let Some(t) = view.get_term(cur_id) else {
            // Stop gracefully if a `GroupRef` points to a missing term (caught by Pass 1 structural check).
            break;
        };
        // Capture the outermost child term's local name on the first visited node for clearer diagnostics.
        if child_name == "member" {
            child_name = t.name.local_name.as_str();
        }
        target_term_opt = Some(t);
        if let Some(ref ip) = t.properties.initiator_prop {
            let empty_const = ip.as_constant().is_some_and(|s| s.trim().is_empty());
            // Keep an empty constant only as a fallback if no non-empty initiator is found deeper
            // in the referenced group definition.
            if !empty_const || resolved_init.is_none() {
                resolved_init = Some(ip);
            }
            // Stop at the nearest non-empty initiator in the `GroupRef` chain, respecting DFDL
            // scoping order where a ref overrides a target's initiator unless blank.
            if !empty_const {
                break;
            }
        }
        // Only follow `GroupRef` indirections; `Element`, `Sequence`, and `Choice` terminate the chain.
        match &t.kind {
            TermKind::GroupRef(inner_id) => {
                cur_id = *inner_id;
            }
            _ => break,
        }
    }
    // Skip initiated-content checks for non-represented `inputValueCalc` terms (either on the outer
    // child reference or on the resolved target element).
    if direct_ivc || target_term_opt.is_some_and(|t| t.properties.input_value_calc_prop.is_some()) {
        return Ok(());
    }
    // Ensure a non-empty initiator exists and cannot match empty/zero-length input.
    match resolved_init {
        // Missing `dfdl:initiator` altogether violates `initiatedContent="yes"`.
        None => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: {parent_kind} child '{child_name}' must define a non-empty dfdl:initiator when dfdl:initiatedContent=\"yes\""
                ),
            ));
        }
        // Constant initiator list: reject empty strings or any whitespace-separated alternative
        // composed solely of `%ES;` and/or `%WSP*;` tokens (`is_empty_only_delim_token`).
        Some(crate::schema::ir::DfdlProp::Constant(lit)) => {
            if lit.trim().is_empty() || lit.split_whitespace().any(is_empty_only_delim_token) {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: {parent_kind} child '{child_name}' dfdl:initiator '{lit}' is not defined or cannot match empty string / zero-length data under dfdl:initiatedContent=\"yes\""
                    ),
                ));
            }
        }
        // Conservatively reject expression initiators whose raw text statically contains `%ES;` or `%WSP*;`
        // (runtime expression results that evaluate to empty fail separately during parsing).
        Some(crate::schema::ir::DfdlProp::Expression(expr)) => {
            if expr.raw.contains("%ES;") || expr.raw.contains("%WSP*;") {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: initiatedContent is 'yes' but {parent_kind} child '{child_name}' dfdl:initiator '{}' can match zero-length data",
                        expr.raw
                    ),
                ));
            }
        }
    }
    // For nillable target elements, `nilValueDelimiterPolicy` must include the initiator
    // (`"initiator"` or `"both"`), never `"none"` or `"terminator"`, because a nil occurrence must
    // still be introduced by its distinguishing initiator under `initiatedContent="yes"`.
    if let Some(target_term) = target_term_opt {
        if let TermKind::Element(ref el) = target_term.kind {
            if el.is_nillable
                && matches!(
                    target_term.properties.nil_value_delimiter_policy,
                    crate::schema::ir::NilValueDelimiterPolicy::None
                        | crate::schema::ir::NilValueDelimiterPolicy::Terminator
                )
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: nilValueDelimiterPolicy cannot be 'none' or 'terminator' on nillable element '{}' when enclosing group has initiatedContent='yes'",
                        el.name.local_name
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Read-only HIR slice view used by structural HIR and post-lowering SIR validation.
///
/// Decouples graph traversal and validation helpers from whether the underlying data lives in
/// `CompiledSchemaParts` (before construction) or a finalized `CompiledSchema` (after lowering).
struct HirValidationView<'a> {
    /// Distinguished root element `NodeId` of the schema.
    root_element_id: NodeId,
    /// Borrowed slice of all `CompiledTerm` nodes in the schema graph.
    terms: &'a [CompiledTerm],
}

impl<'a> HirValidationView<'a> {
    /// Looks up a term by `NodeId` in O(1) when IDs match slice indices, falling back to linear search.
    ///
    /// `SchemaBuilder::alloc_id` assigns dense `0`-based `NodeId`s matching `terms` indices, so the
    /// fast-path `self.terms.get(id.0 as usize)` hits in O(1) for virtually all valid schemas, while
    /// the `term.id == id` guard and linear fallback preserve correctness for synthetic/reordered graphs.
    ///
    /// # Arguments
    ///
    /// - `id`: Target `NodeId` to resolve within `self.terms`.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledTerm)` if a term with matching `id` exists, or `None` for dangling IDs.
    #[inline]
    fn get_term(&self, id: NodeId) -> Option<&'a CompiledTerm> {
        let idx = id.0 as usize;
        // Fast path: index directly when `NodeId` equals its slot position in `self.terms`.
        if let Some(term) = self.terms.get(idx) {
            if term.id == id {
                return Some(term);
            }
        }
        // Fallback path for deserialized or reordered term slices whose IDs are sparse.
        self.terms.iter().find(|t| t.id == id)
    }

    /// Returns the borrowed slice of all terms in the schema graph.
    ///
    /// # Returns
    ///
    /// Immutable slice ordered as registered (typically ascending `NodeId`).
    #[inline]
    const fn terms(&self) -> &'a [CompiledTerm] {
        self.terms
    }
}

/// Validates pure structural HIR invariants (term bounds, unique IDs, root, missing references,
/// cycles, depth limits, and non-SIR local property checks) BEFORE SIR lowering.
///
/// # Postconditions for Downstream Lowering
///
/// Passing this check guarantees to `SemanticLowerer` that:
/// - Term count fits within `MAX_COMPILE_SCHEMA_TERMS`.
/// - Every `NodeId` in `parts.terms` is unique.
/// - `parts.root_element_id` resolves to an existing `TermKind::Element`.
/// - Every `Complex(id)`, `Sequence` member, `Choice` branch, and `GroupRef` target exists.
/// - The graph reachable from `root_element_id` is a DAG of depth `<= MAX_COMPILE_GRAPH_DEPTH`.
///
/// # Arguments
///
/// - `parts`: Raw `CompiledSchemaParts` assembled by `SchemaBuilder::build`.
///
/// # Errors
///
/// Returns `ImplementationLimit`, `InternalInvariant`, or `SchemaDefinition` errors if the HIR
/// graph violates any structural or local property rule.
pub(crate) fn validate_hir_structural_parts(
    parts: &crate::schema::ir::schema::CompiledSchemaParts,
) -> DFDLResult<()> {
    // Construct a borrowed slice view so structural checks avoid cloning any term vectors.
    let view = HirValidationView {
        root_element_id: parts.root_element_id,
        terms: &parts.terms,
    };
    validate_hir_view(&view)
}

/// Validates post-lowering Semantic IR constraints (skip bounds, text alignment multiples,
/// `textNumberRep="zoned"` float restrictions, and initiated-content representation) using the
/// already-lowered `SemanticSchema` without rebuilding SIR plans.
///
/// # Architectural Rationale
///
/// Unlike local HIR checks in `validate_hir_view`, these constraints require resolved SIR plans:
/// - `leadingSkip` / `trailingSkip` bit totals live in `FramingPlan` after unit conversion.
/// - Effective representation (`Text` vs. `Binary` vs. `RepType`) and `TextNumber` plan details
///   are finalized in `PhysicalCodecPlan`.
/// - `Sequence` `initiatedContent="yes"` checks only apply to members with `has_representation == true`
///   in `TermAnalysis` (non-represented `inputValueCalc` or empty-framing members are skipped),
///   whereas `Choice` `initiatedContent="yes"` is validated in HIR because direct `inputValueCalc`
///   branches are disallowed regardless.
///
/// # Arguments
///
/// - `hir`: Validated High-Level IR `CompiledSchema` containing tunables and raw terms.
/// - `semantic`: Lowered `SemanticSchema` holding `FramingPlan`, `PhysicalCodecPlan`, and `TermAnalysis`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::InternalInvariant` if a `FramingPlan` slot is missing, or
/// `DFDLErrorKind::SchemaDefinition` if any tunable limit or semantic constraint is violated.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Tunable Limits)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Skip & Alignment Multiples)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textNumberRep="zoned"`)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`initiatedContent`)
pub(crate) fn validate_sir_semantic_parts(
    hir: &CompiledSchema,
    semantic: &crate::schema::semantic::SemanticSchema,
) -> DFDLResult<()> {
    // Wrap the finalized `CompiledSchema` slices in the same `HirValidationView` abstraction
    // so `GroupRef` traversal in `validate_initiated_content_child` reuses one shared code path.
    let view = HirValidationView {
        root_element_id: hir.root_element_id(),
        terms: hir.terms(),
    };
    // Sweep every term in the lowered HIR table alongside its computed SIR `FramingPlan`,
    // `PhysicalCodecPlan`, and `TermAnalysis` slots to enforce post-lowering semantic invariants.
    for term in view.terms() {
        // Every term in a lowered SemanticSchema must have a corresponding FramingPlan entry;
        // a missing slot indicates a lowering compiler bug rather than a user schema error.
        let framing = semantic.framing_plan(term.id).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Internal SIR invariant error: missing FramingPlan slot",
            )
        })?;
        // Enforce the `maxSkipLengthInBytes` tunable on resolved leading/trailing skips
        // (converting bit counts up to whole bytes via `div_ceil(8)`).
        // Notice `dfdl:leadingSkip` and `dfdl:trailingSkip` may have been authored in bits or bytes;
        // `framing_plan` already canonicalized them into bit counts before this check.
        let lead_bytes = framing.leading_skip_bits.div_ceil(8);
        let trail_bytes = framing.trailing_skip_bits.div_ceil(8);
        if lead_bytes > hir.max_skip_length_in_bytes()
            || trail_bytes > hir.max_skip_length_in_bytes()
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Tunable Limit Exceeded Error: leadingSkip or trailingSkip exceeds max_skip_length_in_bytes",
            ));
        }

        match &term.kind {
            TermKind::Element(elem) => {
                // Alignment-multiple and zoned-decimal checks apply strictly to simple-type elements;
                // complex elements use container framing whose child alignment is checked independently.
                if matches!(elem.type_ir, crate::schema::ir::CompiledType::Simple(_)) {
                    let codec_opt = semantic.codec_plan(term.id);
                    // Consult the lowered `PhysicalCodecPlan` instead of raw properties because
                    // complex property precedence or `repType` inheritance may determine effective text vs binary.
                    let is_eff_text = codec_opt.is_some_and(|c| {
                        c.effective_representation() == crate::schema::ir::Representation::Text
                    });
                    // Enforce mandatory text alignment (MTA) divisibility when ALL of the following hold:
                    // 1. Effective codec representation is Text.
                    // 2. Alignment was explicitly specified (not `alignment="implicit"`).
                    // 3. Element is physically represented (no `dfdl:inputValueCalc`).
                    // 4. Element does not delegate its physical layout to a `dfdlx:repType`.
                    // 5. Framing alignment uses Automatic kind and explicit `Bits` units (since `Bytes`
                    //    units of >= 1 byte are checked/scaled cleanly or exempt when `encoding` is UTF-8/ASCII).
                    if is_eff_text
                        && !term.properties.is_alignment_implicit()
                        && term.properties.input_value_calc_prop.is_none()
                        && !matches!(
                            codec_opt,
                            Some(crate::schema::semantic::PhysicalCodecPlan::RepType { .. })
                        )
                        && term.properties.rep_type().is_none()
                        && framing.alignment_kind == crate::schema::ir::AlignmentKind::Automatic
                        && term.properties.alignment_units == crate::schema::ir::AlignmentUnits::Bits
                    {
                        let mta = crate::encoding::encoding_mandatory_alignment_bits(
                            &term.properties.encoding,
                        );
                        // E.g. UTF-16 (MTA=16 bits) cannot have an explicit alignment of 8 bits,
                        // whereas 16 or 32 bits satisfies divisibility (`framing.alignment_bits % mta == 0`).
                        if !framing.alignment_bits.is_multiple_of(mta) {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: The given alignment ({} bits) must be a multiple of the encoding specified alignment ({} bits)",
                                    framing.alignment_bits, mta
                                ),
                            ));
                        }
                    }
                    // Zoned decimal (`textNumberRep="zoned"`) stores trailing/overpunched sign nibbles
                    // in fixed-point decimal representation and is forbidden on IEEE floats/doubles.
                    // Skip non-represented IVC elements that never invoke a text number codec.
                    if term.properties.input_value_calc_prop.is_none() {
                        if let Some(crate::schema::semantic::PhysicalCodecPlan::TextNumber {
                            simple_type:
                                st @ (crate::infoset::DfdlSimpleType::Float
                                | crate::infoset::DfdlSimpleType::Double),
                            rep: crate::schema::ir::TextNumberRep::Zoned,
                            ..
                        }) = codec_opt
                        {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: textNumberRep=\"zoned\" is not allowed for {:?}",
                                    st
                                ),
                            ));
                        }
                    }
                }
            }
            TermKind::Sequence(seq) => {
                // Under `initiatedContent="yes"`, validate every sequence member that has representation.
                // Checked in SIR (rather than HIR) because determining `has_representation` for nested
                // empty/IVC-only sequences requires resolved `TermAnalysis` dataflow computed during lowering.
                if term.properties.initiated_content {
                    for member_id in &seq.members {
                        // Members with `has_representation == false` (e.g. `inputValueCalc` or empty
                        // hidden groups) do not consume initiator delimiters in DFDL §14.2.1.
                        if semantic
                            .term_analysis(*member_id)
                            .is_some_and(|a| a.has_representation)
                        {
                            validate_initiated_content_child(&view, *member_id, "Sequence")?;
                        }
                    }
                }
            }
            // Choice initiatedContent was already validated in HIR (`validate_choice_term`);
            // GroupRefs carry no independent semantic constraints here.
            TermKind::Choice(_) | TermKind::GroupRef(_) => {}
        }
    }
    Ok(())
}

/// Validates the structural integrity and local term constraints of an HIR graph view.
///
/// Checks are ordered to establish safe preconditions before deeper recursion:
/// 1. Term count bounded by `MAX_COMPILE_SCHEMA_TERMS`.
/// 2. Strict `NodeId` uniqueness across all terms.
/// 3. Distinguished `root_element_id` exists and refers to a `TermKind::Element`.
/// 4. Every `Complex(id)`, `Sequence` member, `Choice` branch, and `GroupRef` target exists.
/// 5. Reachable graph from `root_element_id` has no reference cycles and respects `MAX_COMPILE_GRAPH_DEPTH`.
/// 6. Per-term local element and choice property constraints pass.
///
/// # Arguments
///
/// - `view`: Read-only slice view over the HIR terms and root ID.
///
/// # Errors
///
/// Returns `ImplementationLimit`, `InternalInvariant`, or `SchemaDefinition` errors on violation.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Schema Definition Errors)
fn validate_hir_view(view: &HirValidationView<'_>) -> DFDLResult<()> {
    // Reject schemas exceeding the implementation term-count ceiling before allocating a BTreeSet;
    // this prevents O(N log N) allocations on pathologically large synthetic inputs.
    if view.terms().len() > crate::limits::MAX_COMPILE_SCHEMA_TERMS {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema term count exceeds MAX_COMPILE_SCHEMA_TERMS",
        ));
    }
    // Verify every `NodeId` in the term table is unique using an alloc-friendly `BTreeSet`;
    // `get_term` uses linear or indexed resolution assuming 1:1 `NodeId`-to-term identity.
    let mut seen_ids = alloc::collections::BTreeSet::new();
    for term in view.terms() {
        if !seen_ids.insert(term.id.0) {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Internal HIR invariant error: duplicate NodeId in schema graph",
            ));
        }
    }
    // Ensure the distinguished root exists and is an `Element` (not a `Sequence`, `Choice`, or `GroupRef`),
    // matching XML Infoset / DFDL §5 root document element rules.
    let Some(root_term) = view.get_term(view.root_element_id) else {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema root_element_id refers to missing term in IR graph",
        ));
    };
    if !matches!(root_term.kind, TermKind::Element(_)) {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Schema root term must be an Element",
        ));
    }

    // Validate reference existence and detect cycles/depth bounds BEFORE descending into
    // recursive property checks or SIR lowering, guaranteeing termination of all subsequent passes.
    // Verify reference integrity for every outgoing edge in the schema graph across all terms
    // (including unreferenced global elements or groups).
    for term in view.terms() {
        match &term.kind {
            TermKind::Element(elem) => {
                // Complex elements must reference an existing Sequence, Choice, or GroupRef NodeId.
                if let crate::schema::ir::CompiledType::Complex(complex_id) = elem.type_ir {
                    if view.get_term(complex_id).is_none() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "ComplexType target NodeId reference does not exist in schema graph",
                        ));
                    }
                }
            }
            TermKind::Sequence(seq) => {
                // Every sequence member NodeId must exist in `view.terms`.
                // Note: member order is significant in DFDL syntax, though existence is checked uniformly.
                for &member_id in &seq.members {
                    if view.get_term(member_id).is_none() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            "Sequence member NodeId reference does not exist in schema graph",
                        ));
                    }
                }
            }
            TermKind::Choice(choice) => {
                // Every choice branch NodeId must exist in `view.terms` before key/initiator checks.
                for &branch_id in &choice.branches {
                    if view.get_term(branch_id).is_none() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            "Choice branch NodeId reference does not exist in schema graph",
                        ));
                    }
                }
            }
            TermKind::GroupRef(target_id) => {
                // Referenced group definition NodeId must exist in `view.terms`.
                // Notice that structural target-kind checks (Sequence vs Choice) happen during lowering.
                if view.get_term(*target_id).is_none() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        "GroupRef target NodeId reference does not exist in schema graph",
                    ));
                }
            }
        }
    }

    // Run cycle and depth detection starting at the root element before per-term validation
    // so downstream recursive checks (like `check_pattern_complex_descendants`) never hit cycles.
    // Using a separate `visited` active stack and `completed` DAG cache preserves `O(V + E)` bounds.
    let mut visited = Vec::new();
    let mut completed = alloc::collections::BTreeSet::new();
    detect_reference_cycles(view, view.root_element_id, 0, &mut visited, &mut completed)?;

    // Validate local semantic constraints on EVERY term in the schema table (including
    // unreferenced reusable components) so invalid definitions fail compilation eagerly.
    // Sequences and GroupRefs are validated structurally above and semantically in SIR
    // (`validate_sir_semantic_parts`), where `has_representation` and framing flags are materialized.
    for term in view.terms() {
        match term.kind {
            // Element terms verify cardinality, IVC/OVC rules, occursCountKind, pattern, and delimiters.
            TermKind::Element(ref elem) => validate_element_term(view, term, elem)?,
            // Sequences and GroupRefs carry no local HIR-only SDE rules beyond NodeId integrity.
            TermKind::Sequence(_) | TermKind::GroupRef(_) => {}
            // Choice terms verify explicit length, dispatchKey/branchKey collision, and initiatedContent.
            TermKind::Choice(ref choice) => validate_choice_term(view, term, choice)?,
        }
    }

    Ok(())
}

/// Validates local DFDL and XSD constraints on a single `CompiledElement` term.
///
/// # Arguments
///
/// - `view`: Read-only HIR term lookup view for resolving complex-type targets.
/// - `term`: Parent `CompiledTerm` wrapper providing resolved DFDL properties.
/// - `elem`: `CompiledElement` payload specifying name, type, cardinality, and nillability.
///
/// # Rationale
///
/// - `dfdl:inputValueCalc` and `dfdl:outputValueCalc` cannot coexist because an element cannot
///   simultaneously bypass physical parsing (synthesizing a value on input) and derive a
///   physical value from infoset children on output.
/// - Complex elements cannot carry `dfdl:inputValueCalc` because their content is an infoset
///   subtree produced by child components rather than a scalar XPath expression result.
///
/// # Validation Order
///
/// 1. XSD cardinality (`minOccurs <= maxOccurs`, treating `maxOccurs = None` as `unbounded`).
/// 2. Mutual exclusion of `dfdl:inputValueCalc` and `dfdl:outputValueCalc`.
/// 3. Prohibition of `dfdl:inputValueCalc` on complex elements.
/// 4. Occurrence-count (`occursCountKind`), pattern-length, delimiter, and nil constraints.
///
/// # Edge Cases
///
/// - Elements with `min_occurs == 0` and `max_occurs == Some(0)` (prohibited empty elements) pass
///   `minOccurs <= maxOccurs` (`0 <= 0`) and skip framing only at runtime/SIR.
/// - Elements carrying `dfdl:outputValueCalc` remain physically represented during parsing
///   unless `minOccurs == 0` suppresses output, so delimiter and pattern checks still apply to them.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if any local element constraint is violated.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`minOccurs`/`maxOccurs`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc`/`outputValueCalc`)
fn validate_element_term(
    view: &HirValidationView<'_>,
    term: &CompiledTerm,
    elem: &CompiledElement,
) -> DFDLResult<()> {
    // Check XSD cardinality bounds (`None` represents `maxOccurs="unbounded"`).
    if elem.min_occurs > elem.max_occurs.unwrap_or(usize::MAX) {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "minOccurs cannot be greater than maxOccurs",
        ));
    }
    // DFDL §17 forbids combining inputValueCalc and outputValueCalc on the same element, because
    // parsed-only derived elements cannot define a reverse serialization formula.
    if term.properties.input_value_calc_prop.is_some()
        && term.properties.output_value_calc_prop.is_some()
    {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Cannot have both dfdl:inputValueCalc and dfdl:outputValueCalc on the same element",
        ));
    }
    // Complex elements construct their infoset children from a model group, never from a single
    // scalar `dfdl:inputValueCalc` XPath expression result.
    if term.properties.input_value_calc_prop.is_some()
        && matches!(elem.type_ir, crate::schema::ir::CompiledType::Complex(_))
    {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:inputValueCalc cannot be used on complex elements",
        ));
    }

    // Dispatch remaining element-level HIR validation passes in order:
    // 1. Array/optional `occursCountKind` and `occursStopValue` rules.
    // 2. `lengthKind="pattern"` representation/encoding rules (`DFDL-12-088R`).
    // 3. Delimiter empty-string and nillable delimiter-policy rules.
    validate_element_occurs_count(term, elem)?;
    validate_element_pattern_and_type(view, term, elem)?;
    validate_element_delimiters_and_nil(term, elem)
}

/// Validates `dfdl:occursCountKind` requirements on optional or array elements.
///
/// Per DFDL §16.1, scalar elements (`minOccurs == 1 && maxOccurs == Some(1)`) do not trigger
/// array `occursCountKind` errors even if they inherit a default `occursCountKind` from a
/// parent format annotation.
///
/// # Arguments
///
/// - `term`: `CompiledTerm` carrying `occurs_count_kind`, `occurs_count_prop`, and `ext`.
/// - `elem`: `CompiledElement` carrying `min_occurs`, `max_occurs`, and `type_ir`.
///
/// # Rules Checked for Optional/Array Elements
///
/// - `Fixed`: requires `minOccurs == maxOccurs` (and bounded).
/// - `Expression`: requires `dfdl:occursCount` to be specified.
/// - `StopValue`: delegates to `validate_occurs_stop_value`.
/// - `Implicit` / `Parsed`: no extra local HIR checks required.
///
/// # Edge Cases
///
/// - `occursCountKind="parsed"` relies purely on delimiter/length failure backtracking at runtime
///   and imposes no local HIR preconditions beyond structural framing checked in SIR.
/// - `occursCountKind="implicit"` derives exact count from XSD bounds `(minOccurs, maxOccurs)`.
/// - A scalar `(1, Some(1))` element inheriting `occursCountKind="expression"` or `"fixed"`
///   from `<dfdl:format>` is explicitly permitted by DFDL §16.1 without raising an SDE.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` on invalid `occursCountKind` configuration.
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
fn validate_element_occurs_count(
    term: &CompiledTerm,
    elem: &CompiledElement,
) -> DFDLResult<()> {
    // Only elements with variable or zero-based cardinality are treated as optional/arrays:
    // - `max_occurs.is_none()` => unbounded (`maxOccurs="unbounded"`)
    // - `max_occurs > Some(1)` => bounded array (`maxOccurs >= 2`)
    // - `min_occurs == 0`      => optional (`0..1` or `0..N`)
    // Scalar `(1, Some(1))` elements exit early so inherited `occursCountKind` never fails.
    let is_optional_or_array =
        elem.max_occurs.is_none() || elem.max_occurs > Some(1) || elem.min_occurs == 0;
    if !is_optional_or_array {
        return Ok(());
    }
    match term.properties.occurs_count_kind {
        // Fixed occurrence count requires bounded, equal `minOccurs` and `maxOccurs`
        // (comparing `Some(min_occurs)` ensures `max_occurs == None` unbounded is also rejected).
        crate::schema::ir::OccursCountKind::Fixed => {
            if elem.max_occurs != Some(elem.min_occurs) {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:occursCountKind=\"fixed\" requires minOccurs == maxOccurs",
                ));
            }
        }
        // Expression occurrence count requires an explicit `dfdl:occursCount` expression/constant.
        crate::schema::ir::OccursCountKind::Expression => {
            if term.properties.occurs_count_prop.is_none() {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:occursCountKind=\"expression\" requires dfdl:occursCount",
                ));
            }
        }
        // Stop-value arrays validate `dfdl:occursStopValue` syntax and typed tokens against `elem.type_ir`.
        crate::schema::ir::OccursCountKind::StopValue => {
            validate_occurs_stop_value(term, elem)?;
        }
        // `OccursCountKind::Implicit` and `OccursCountKind::Parsed` require no extra HIR checks here.
        _ => {}
    }
    Ok(())
}

/// Validates `dfdl:occursStopValue` when `dfdl:occursCountKind="stopValue"` is active.
///
/// # Arguments
///
/// - `term`: `CompiledTerm` providing `occurs_stop_value()` and XSD numeric facets.
/// - `elem`: `CompiledElement` whose `type_ir` determines valid stop-value tokens.
///
/// # Rules Enforced
///
/// - Element must be of simple type (complex elements have no single scalar stop-value token).
/// - `dfdl:occursStopValue` must be present and non-empty.
/// - `dfdl:occursStopValue` must be a static DFDL literal list, not a `{...}` expression
///   ([DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) restricts `occursStopValue`
///   to a whitespace-separated list of DFDL string literals).
/// - For non-`xs:string` simple types, `%ES;` is only valid on `xs:hexBinary` (zero-byte stop
///   value), and every whitespace-separated token (after DFDL entity decoding) must parse into
///   the element's simple type (respecting `minExclusive="0"` for `xs:positiveInteger`).
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `occursStopValue` is missing, empty, an
/// expression, unterminated `{...}`, or contains tokens invalid for the element's simple type.
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursStopValue`)
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Character Entities)
fn validate_occurs_stop_value(
    term: &CompiledTerm,
    elem: &CompiledElement,
) -> DFDLResult<()> {
    // DFDL §16.1 restricts stopValue to simple-typed array elements.
    if matches!(elem.type_ir, crate::schema::ir::CompiledType::Complex(_)) {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:occursCountKind=\"stopValue\" cannot be used on complex elements",
        ));
    }
    // dfdl:occursStopValue must be defined whenever occursCountKind="stopValue".
    let Some(sv_raw) = term.properties.occurs_stop_value() else {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:occursCountKind=\"stopValue\" requires dfdl:occursStopValue",
        ));
    };
    // Reject empty or whitespace-only stop value lists.
    if sv_raw.split_whitespace().next().is_none() {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:occursStopValue cannot be empty",
        ));
    }
    // Parse property syntax: reject `{...}` expressions and validate literal tokens against simple type.
    // Note: escaped strings starting with `{{` (like `{{stop}`) parse as `PropertySyntax::Literal`
    // after unescaping the leading brace per DFDL §6.3, rather than `Expression`.
    match crate::expr::PropertySyntax::parse(sv_raw.trim()) {
        // Unclosed `{` expression delimiter fails immediately with an expression syntax diagnostic.
        crate::expr::PropertySyntax::UnterminatedExpression(u) => {
            Err(crate::expr::PropertySyntax::unterminated_error(u))
        }
        // Dynamic XPath `{...}` expressions are disallowed on `dfdl:occursStopValue` by DFDL §16.1.
        crate::expr::PropertySyntax::Expression(_) => Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:occursStopValue cannot be a DFDL expression",
        )),
        // Static literal token list: validate every whitespace-delimited alternative against `elem.type_ir`.
        crate::expr::PropertySyntax::Literal(lit) => {
            if let crate::schema::ir::CompiledType::Simple(st) = elem.type_ir {
                // Any literal token (including `%ES;`, `%SP;`, etc.) is valid for `xs:string`;
                // non-string types must reject `%ES;` (except `xs:hexBinary`) and type-check each token.
                if st != crate::infoset::DfdlSimpleType::String {
                    for tok in lit.split_whitespace() {
                        // `%ES;` (empty string) is valid for `xs:string` and `xs:hexBinary` (0 bytes) only.
                        if tok == "%ES;" {
                            if st == crate::infoset::DfdlSimpleType::HexBinary {
                                continue;
                            }
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: dfdl:occursStopValue token '%ES;' is only permitted on xs:string or xs:hexBinary, not {:?}",
                                    st
                                ),
                            ));
                        }
                        // Decode DFDL character entities (e.g. `%SP;`, `%NUL;`) before parsing into `st`.
                        // Checking `facets.min_exclusive == Some("0")` handles derived `xs:positiveInteger` (`> 0`).
                        let decoded = crate::expr::properties::decode_dfdl_character_entities(tok);
                        if crate::kernel::shared::coercion::parse_typed_literal_token_with_positive(
                            &decoded,
                            st,
                            term.properties.facets.min_exclusive.as_deref() == Some("0"),
                        )
                        .is_none()
                        {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: dfdl:occursStopValue '{}' is not valid for element type {:?}",
                                    tok,
                                    st
                                ),
                            ));
                        }
                    }
                }
            }
            Ok(())
        }
    }
}

/// Validates `dfdl:lengthKind="pattern"` representation/encoding compatibility and complex-type target existence.
///
/// Per DFDL-12-088R ([DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155)),
/// regex pattern matching scans decoded characters from the bitstream. Consequently, elements
/// with `lengthKind="pattern"` (and no `inputValueCalc`) must use `representation="text"`,
/// with the sole exception of `xs:hexBinary` in `ISO-8859-1` encoding (where bytes `0x00..=0xFF`
/// map bijectively 1:1 to Unicode code points `U+0000..=U+00FF`). Complex elements with
/// `lengthKind="pattern"` must satisfy this rule across all physically represented descendants
/// via `check_pattern_complex_descendants`.
///
/// # Arguments
///
/// - `view`: Read-only HIR term lookup view.
/// - `term`: `CompiledTerm` holding `length_kind`, `representation`, `encoding`, and `encoding_prop`.
/// - `elem`: `CompiledElement` whose simple or complex type is checked.
///
/// # Edge Cases
///
/// When `encoding` is a dynamic DFDL expression (`encoding_prop.is_expression()`), static
/// `xs:hexBinary` encoding validation is deferred to runtime, while complex target existence
/// and child checks still execute. Elements with `dfdl:inputValueCalc` consume no bitstream data
/// and are exempt from DFDL-12-088R.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if representation/encoding violates DFDL-12-088R or
/// if a complex-type `NodeId` reference is missing.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
fn validate_element_pattern_and_type(
    view: &HirValidationView<'_>,
    term: &CompiledTerm,
    elem: &CompiledElement,
) -> DFDLResult<()> {
    // When encoding is static and lengthKind="pattern" is physically represented, verify DFDL-12-088R.
    if term.properties.length_kind == LengthKind::Pattern
        && term.properties.input_value_calc_prop.is_none()
        && !term.properties.encoding_prop.is_expression()
    {
        match elem.type_ir {
            crate::schema::ir::CompiledType::Simple(st) => {
                // `xs:hexBinary` requires ISO-8859-1 encoding for an injective 1:1 byte-to-character
                // mapping (`0x00..=0xFF` <-> `U+0000..=U+00FF`) during pattern regex execution.
                let is_iso8859_hex = st == crate::infoset::value::DfdlSimpleType::HexBinary
                    && matches!(
                        term.properties.encoding,
                        crate::encoding::EncodingKind::Iso8859_1
                    );
                // Static non-ISO-8859-1 encoding on `xs:hexBinary` violates DFDL-12-088R.
                let bad_hex =
                    st == crate::infoset::value::DfdlSimpleType::HexBinary && !is_iso8859_hex;
                // All non-`xs:string`, non-`xs:hexBinary` simple types must use `representation="text"`
                // so regex characters align with decoded textual representation.
                let bad_bin = st != crate::infoset::value::DfdlSimpleType::HexBinary
                    && st != crate::infoset::value::DfdlSimpleType::String
                    && term.properties.representation != crate::schema::ir::Representation::Text;
                if bad_hex || bad_bin {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:lengthKind='pattern' requires ISO-8859-1 encoding for xs:hexBinary or representation='text' (DFDL-12-088R), but element '{}' has invalid representation/encoding",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
            crate::schema::ir::CompiledType::Complex(complex_id) => {
                // Verify the complex type's model group `NodeId` exists before traversing its subtree.
                if view.get_term(complex_id).is_none() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "ComplexType target NodeId reference does not exist in schema graph",
                    ));
                }
                // Traverse all descendants of the complex type to ensure no incompatible binary children.
                // Notice: Pass 1 checks existence before Pass 2 cycle detection, so `visited_descendants`
                // guards this local traversal against re-entering any cycle independently.
                let mut visited_descendants = Vec::new();
                check_pattern_complex_descendants(view, complex_id, &mut visited_descendants)?;
            }
        }
    } else if let crate::schema::ir::CompiledType::Complex(complex_id) = elem.type_ir {
        // Still verify complex target existence and descendant rules when `encoding` is an expression
        // (or when `lengthKind != Pattern`, where only target `NodeId` existence needs checking).
        if view.get_term(complex_id).is_none() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "ComplexType target NodeId reference does not exist in schema graph",
            ));
        }
        // Dynamic-encoding pattern complex elements still forbid statically binary child elements.
        if term.properties.length_kind == LengthKind::Pattern {
            let mut visited_descendants = Vec::new();
            check_pattern_complex_descendants(view, complex_id, &mut visited_descendants)?;
        }
    }
    Ok(())
}

/// Validates delimiter and nil-value policies on a `CompiledElement`.
///
/// # Arguments
///
/// - `term`: `CompiledTerm` holding delimiter, lengthKind, nilKind, and delimiter-policy properties.
/// - `elem`: `CompiledElement` specifying `type_ir` and `is_nillable`.
///
/// # Rules Enforced & Rationale
///
/// - **Delimited terminators**: Under `lengthKind="delimited"` (without `inputValueCalc`), a
///   constant `dfdl:terminator` must not contain `%ES;` or `%WSP*;` tokens that can match an
///   empty string, which would make delimiter scanning terminate immediately at 0 bytes.
/// - **Non-represented IVC elements**: Elements with `inputValueCalc` perform no physical framing,
///   so nil and empty-value delimiter policies do not apply and exit early.
/// - **Complex nillable elements**: Complex elements have no simple lexical nil token, so only
///   `nilKind="literalValue"` with `nilValue="%ES;"` is permitted.
/// - **Empty-value delimiter policy**: On simple elements, `emptyValueDelimiterPolicy="initiator"`
///   or `"terminator"` requires that delimiter to be non-empty (or an expression).
/// - **Nil-value delimiter policy**: On nillable elements, `nilValueDelimiterPolicy="initiator"`
///   or `"terminator"` requires that delimiter to be non-empty (or an expression).
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if any delimiter or nil-value policy precondition fails.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`lengthKind="delimited"`)
/// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`nilKind`, `nilValue`, `nilValueDelimiterPolicy`)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`emptyValueDelimiterPolicy`)
fn validate_element_delimiters_and_nil(
    term: &CompiledTerm,
    elem: &CompiledElement,
) -> DFDLResult<()> {
    // Delimited length cannot rely on a terminator capable of matching zero characters;
    // expression terminators cannot be statically proven empty and are validated at runtime.
    if term.properties.length_kind == LengthKind::Delimited
        && term.properties.input_value_calc_prop.is_none()
    {
        if let Some(crate::schema::ir::DfdlProp::Constant(t)) =
            term.properties.terminator_prop.as_ref()
        {
            // Non-empty terminator strings split on whitespace (DFDL delimiter list) must not
            // contain any alternative that matches an empty string (`%ES;` or `%WSP*;`).
            if !t.is_empty()
                && t.split_whitespace()
                    .any(crate::kernel::shared::delimiters::delim_token_matches_empty)
            {
                // Differentiate standalone `%ES;` (empty string) from `%WSP*;` (zero-or-more whitespace)
                // in diagnostic messages per DFDL §12.3.2 so schema authors pinpoint the offending entity.
                if t.split_whitespace().any(|tok| tok == "%ES;") {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:terminator cannot contain %ES; when dfdl:lengthKind=\"delimited\" (ES entity cannot appear on its own)",
                    ));
                }
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:terminator cannot match empty string when dfdl:lengthKind=\"delimited\" (%WSP*; can match empty string)",
                ));
            }
        }
    }
    // Elements with `dfdl:inputValueCalc` have no physical representation, so nil and empty-value
    // delimiter policies do not apply and must be skipped.
    if term.properties.input_value_calc_prop.is_some() {
        return Ok(());
    }
    // Complex nillable elements only support `nilKind="literalValue"` with `nilValue="%ES;"` per DFDL §13.14.
    if elem.is_nillable && matches!(elem.type_ir, crate::schema::ir::CompiledType::Complex(_)) {
        if term.properties.nil_kind != crate::schema::ir::NilKind::LiteralValue {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Complex nillable element '{}' only supports nilKind='literalValue'",
                    elem.name.local_name
                ),
            ));
        }
        // Reject non-`%ES;` literal `nilValue`s on complex elements because complex content has no simple lexical representation.
        if let Some(nv) = term.properties.nil_value_str() {
            if nv.trim() != "%ES;" {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Complex nillable element '{}' only supports nilValue='%ES;', found '{}'",
                        elem.name.local_name, nv
                    ),
                ));
            }
        }
    }
    // Helper checking that a delimiter property is either a runtime expression or a non-empty constant.
    // Expression delimiters cannot be proven empty statically, so they satisfy the static HIR check.
    let has_non_empty_delim = |p: Option<&crate::schema::ir::DfdlProp<alloc::string::String>>| {
        p.is_some_and(|d| d.is_expression() || d.as_constant().is_some_and(|s| !s.is_empty()))
    };
    // Empty-value delimiter policy applies to simple elements and requires the named delimiter
    // (initiator or terminator) to be defined and non-empty per DFDL §13.15.
    if matches!(elem.type_ir, crate::schema::ir::CompiledType::Simple(_)) {
        match term.properties.empty_value_delimiter_policy {
            // EmptyValueDelimiterPolicy::Initiator requires a non-empty dfdl:initiator.
            crate::schema::ir::EmptyValueDelimiterPolicy::Initiator
                if !has_non_empty_delim(term.properties.initiator_prop.as_ref()) =>
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Element '{}' has dfdl:emptyValueDelimiterPolicy='initiator' with empty or missing dfdl:initiator",
                        elem.name.local_name
                    ),
                ));
            }
            // EmptyValueDelimiterPolicy::Terminator requires a non-empty dfdl:terminator.
            crate::schema::ir::EmptyValueDelimiterPolicy::Terminator
                if !has_non_empty_delim(term.properties.terminator_prop.as_ref()) =>
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Element '{}' has dfdl:emptyValueDelimiterPolicy='terminator' with empty or missing dfdl:terminator",
                        elem.name.local_name
                    ),
                ));
            }
            // Policies `None` and `Both` (or satisfied initiator/terminator) pass local HIR check.
            _ => {}
        }
    }
    // Nil-value delimiter policy similarly requires its referenced delimiter on nillable elements.
    if elem.is_nillable {
        match term.properties.nil_value_delimiter_policy {
            // NilValueDelimiterPolicy::Initiator requires a non-empty dfdl:initiator.
            crate::schema::ir::NilValueDelimiterPolicy::Initiator
                if !has_non_empty_delim(term.properties.initiator_prop.as_ref()) =>
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Nillable element '{}' has dfdl:nilValueDelimiterPolicy='initiator' with empty or missing dfdl:initiator",
                        elem.name.local_name
                    ),
                ));
            }
            // NilValueDelimiterPolicy::Terminator requires a non-empty dfdl:terminator.
            crate::schema::ir::NilValueDelimiterPolicy::Terminator
                if !has_non_empty_delim(term.properties.terminator_prop.as_ref()) =>
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Nillable element '{}' has dfdl:nilValueDelimiterPolicy='terminator' with empty or missing dfdl:terminator",
                        elem.name.local_name
                    ),
                ));
            }
            // Policies `None`, `Both`, or satisfied initiator/terminator pass.
            _ => {}
        }
    }
    Ok(())
}



/// Validates DFDL constraints on a `CompiledChoice` model group and all its branches.
///
/// # Arguments
///
/// - `view`: Read-only HIR term lookup view for resolving branch terms and `GroupRef` chains.
/// - `term`: Parent `CompiledTerm` holding choice-level properties (`choiceLengthKind`,
///   `choiceDispatchKey`, `initiatedContent`).
/// - `choice`: `CompiledChoice` listing branch `NodeId`s in schema order.
///
/// # Dispatch Modes & Rules Enforced
///
/// DFDL §15 supports deterministic key dispatch (`choiceDispatchKey`), initiator-based branch
/// selection (`initiatedContent="yes"`), or speculative backtracking, with the following constraints:
/// - `choiceLengthKind="explicit"` requires `dfdl:choiceLength`.
/// - Non-empty `dfdl:choiceDispatchKey` must be a valid DFDL `{...}` expression.
/// - `dfdl:choiceDispatchKey` and `dfdl:initiatedContent="yes"` are mutually exclusive.
/// - Under `initiatedContent="yes"`, direct `inputValueCalc` element branches are forbidden and
///   each branch must pass `validate_initiated_content_child`.
/// - Under `choiceDispatchKey`, every branch must define `choiceBranchKey` or
///   `choiceBranchKeyRanges`, with no duplicate keys or overlapping integer ranges across branches.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` on missing length, malformed dispatch key,
/// missing branch keys, colliding keys/ranges, or invalid `initiatedContent` branches.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Properties)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`initiatedContent`)
fn validate_choice_term(
    view: &HirValidationView<'_>,
    term: &CompiledTerm,
    choice: &crate::schema::ir::CompiledChoice,
) -> DFDLResult<()> {
    // Explicit choice length requires an explicit integer length value.
    if term.properties.choice_length_kind == LengthKind::Explicit
        && term.properties.choice_length.is_none()
    {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:choiceLengthKind=\"explicit\" requires dfdl:choiceLength",
        ));
    }
    // Validate that a non-empty choiceDispatchKey uses DFDL expression syntax `{...}`.
    if let Some(ref raw_cdk) = term.properties.choice_dispatch_key {
        let trimmed = raw_cdk.trim();
        if !trimmed.is_empty() {
            match crate::expr::PropertySyntax::parse(trimmed) {
                // Valid `{ ... }` expression syntax; AST was compiled in add_term_with_props.
                crate::expr::PropertySyntax::Expression(_) => {}
                // Unclosed `{` fails with standard expression syntax diagnostic.
                crate::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(crate::expr::PropertySyntax::unterminated_error(u));
                }
                // Static literal string is forbidden for choiceDispatchKey per DFDL §15.1.
                crate::expr::PropertySyntax::Literal(_) => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:choiceDispatchKey must be a DFDL expression '{...}'",
                    ));
                }
            }
        }
    }
    // Direct dispatch and initiatedContent are mutually exclusive branch selection mechanisms.
    // Check both raw string and precompiled AST in case a caller populated `choice_dispatch_key_ast` directly.
    let has_dispatch_key = term
        .properties
        .choice_dispatch_key
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || term.properties.choice_dispatch_key_ast.is_some();
    if has_dispatch_key && term.properties.initiated_content {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:choiceDispatchKey cannot be used with dfdl:initiatedContent=\"yes\"",
        ));
    }

    // Track discrete keys and closed integer intervals across all branches to detect collisions.
    let mut seen_keys = alloc::collections::BTreeSet::new();
    let mut seen_ranges = Vec::new();
    // Check each branch for initiatedContent, dispatch key coverage, and key/range uniqueness.
    for branch_id in &choice.branches {
        // Look up the branch term in HIR; every referenced branch NodeId must already exist.
        let Some(branch_term) = view.get_term(*branch_id) else {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Choice branch NodeId reference does not exist in schema graph",
            ));
        };
        // Unlike Sequence members, a direct Choice branch cannot be an inputValueCalc element
        // when initiatedContent="yes" because it cannot consume an initiator from the data stream.
        if term.properties.initiated_content
            && matches!(branch_term.kind, TermKind::Element(_))
            && branch_term.properties.input_value_calc_prop.is_some()
        {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:inputValueCalc element cannot be a direct branch of a choice with dfdl:initiatedContent=\"yes\"",
            ));
        }
        // Validate non-empty initiator and nillable delimiter policy on every branch.
        if term.properties.initiated_content {
            validate_initiated_content_child(view, *branch_id, "Choice")?;
        }
        // Extract optional dispatch-matching metadata (`choiceBranchKey` / `choiceBranchKeyRanges`).
        // Note: DFDL §15.1 permits a branch to supply both discrete keys and closed integer ranges
        // simultaneously, provided no key or interval overlaps within or across branches.
        let bk = branch_term.properties.choice_branch_key.as_deref();
        let br = branch_term.properties.choice_branch_key_ranges.as_deref();
        // Direct-dispatched choices require at least one key or range on every branch so dispatch
        // is total across all modeled alternatives rather than silently falling through.
        if has_dispatch_key && bk.is_none() && br.is_none() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Choice branch must specify dfdl:choiceBranchKey or dfdl:choiceBranchKeyRanges when dfdl:choiceDispatchKey is set",
            ));
        }
        // Even if `choiceDispatchKey` is absent locally (e.g., partial annotation), validate any
        // declared branch keys and ranges so syntax errors and duplicates are always diagnosed early.
        if let Some(key_str) = bk {
            validate_choice_branch_keys(key_str, &mut seen_keys, &seen_ranges)?;
        }
        if let Some(range_str) = br {
            validate_choice_branch_ranges(range_str, &seen_keys, &mut seen_ranges)?;
        }
    }
    Ok(())
}

/// Validates and records whitespace-separated `dfdl:choiceBranchKey` tokens for a choice branch.
///
/// Decodes DFDL character entities on each token, rejects empty lists or tokens that decode to
/// an empty string, checks integer-valued keys against previously registered
/// `choiceBranchKeyRanges` (`r_min..=r_max`), and rejects duplicate keys in `seen_keys`.
///
/// # Why `i128` Is Used
///
/// `dfdl:choiceDispatchKey` and `choiceBranchKeyRanges` can compare both signed 64-bit (`xs:long`)
/// and unsigned 64-bit (`xs:unsignedLong`) values; `i128` covers both ranges without overflow.
///
/// # Arguments
///
/// - `key_str`: Raw whitespace-separated `dfdl:choiceBranchKey` string from the branch term.
/// - `seen_keys`: Accumulator of decoded discrete branch keys seen across preceding branches.
/// - `seen_ranges`: Closed `(min, max)` integer intervals registered by preceding branches.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `key_str` is empty, decodes to empty, collides
/// with an existing range, or duplicates a previously seen branch key.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`choiceBranchKey`)
fn validate_choice_branch_keys(
    key_str: &str,
    seen_keys: &mut alloc::collections::BTreeSet<alloc::string::String>,
    seen_ranges: &[(i128, i128)],
) -> DFDLResult<()> {
    let mut any_tok = false;
    // Process each whitespace-delimited branch key alternative for this branch.
    // DFDL §15.1.2 defines `choiceBranchKey` as a space-separated `List of DFDLStringLiteral`,
    // allowing spaces inside a key only via `%SP;` entity escapes.
    for tok in key_str.split_whitespace() {
        any_tok = true;
        // Expand DFDL character entities (e.g. %SP;, %NL;, %ES;) before key comparison.
        let decoded = crate::expr::properties::decode_dfdl_character_entities(tok);
        // Reject `%ES;` or any entity expansion producing a zero-length dispatch key, which DFDL forbids.
        if decoded.is_empty() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:choiceBranchKey token cannot decode to empty string",
            ));
        }
        // If the decoded key parses as an exact base-10 integer (`i128`), ensure it does not fall
        // inside any previously registered closed `[r_min, r_max]` `choiceBranchKeyRanges` interval.
        // Non-numeric string keys cannot match integer ranges and bypass this interval scan.
        if let Ok(k_num) = decoded.parse::<i128>() {
            if seen_ranges
                .iter()
                .any(|&(r_min, r_max)| k_num >= r_min && k_num <= r_max)
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:choiceBranchKey conflicts with dfdl:choiceBranchKeyRanges",
                ));
            }
        }
        // Reject duplicate discrete keys within the same branch or across sibling branches.
        // `BTreeSet::insert` returns `false` if an equal decoded string was already registered,
        // keeping dispatch deterministic without HashMap overhead in `no_std`.
        if !seen_keys.insert(decoded) {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Duplicate dfdl:choiceBranchKey across choice branches",
            ));
        }
    }
    // Reject empty or whitespace-only choiceBranchKey attributes (must supply >= 1 key token).
    if !any_tok {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:choiceBranchKey cannot be empty or whitespace-only",
        ));
    }
    Ok(())
}

/// Validates and records whitespace-separated `(min, max)` integer pairs in `dfdl:choiceBranchKeyRanges`.
///
/// Requires a non-empty even-length sequence of `i128` bounds where `r_min <= r_max`, and checks
/// that each closed interval does not collide with any integer key in `seen_keys` or overlap any
/// interval already recorded in `seen_ranges`. Using `i128` accommodates both `xs:long` and
/// `xs:unsignedLong` dispatch bounds uniformly.
///
/// # Arguments
///
/// - `range_str`: Raw whitespace-separated integer bound pairs (`min1 max1 min2 max2 ...`).
/// - `seen_keys`: Discrete branch keys already registered across preceding branches.
/// - `seen_ranges`: Accumulator of validated closed `(min, max)` intervals.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if token count is empty/odd, bounds fail `i128`
/// parsing, `r_min > r_max`, or an interval overlaps any seen key or interval.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (`choiceBranchKeyRanges`)
fn validate_choice_branch_ranges(
    range_str: &str,
    seen_keys: &alloc::collections::BTreeSet<alloc::string::String>,
    seen_ranges: &mut Vec<(i128, i128)>,
) -> DFDLResult<()> {
    let toks: Vec<&str> = range_str.split_whitespace().collect();
    // Range lists must be non-empty and contain an even number of tokens (`min max` pairs).
    if toks.is_empty() || !toks.len().is_multiple_of(2) {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:choiceBranchKeyRanges must contain pairs of integers",
        ));
    }
    // Parse each `(min, max)` bound pair as signed 128-bit integers and check interval ordering.
    // `as_chunks::<2>().0` is guaranteed exact because odd lengths were rejected above.
    for &[r_min_s, r_max_s] in toks.as_chunks::<2>().0 {
        // Parse lower bound of the closed integer interval.
        let r_min = r_min_s.parse::<i128>().map_err(|_| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:choiceBranchKeyRanges bounds must be integers",
            )
        })?;
        // Parse upper bound of the closed integer interval.
        let r_max = r_max_s.parse::<i128>().map_err(|_| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:choiceBranchKeyRanges bounds must be integers",
            )
        })?;
        // Closed interval [r_min, r_max] is invalid if lower bound exceeds upper bound.
        // Single-point ranges where `r_min == r_max` remain legal per DFDL §15.1.3.
        if r_min > r_max {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:choiceBranchKeyRanges lower bound exceeds upper bound",
            ));
        }
        // Reject overlaps against discrete numeric keys (`k in [r_min, r_max]`) and
        // previously validated closed intervals (`[r_min, r_max] ∩ [o_min, o_max] != empty`).
        // Two closed integer intervals intersect iff `max(r_min, o_min) <= min(r_max, o_max)`,
        // equivalently `r_min <= o_max && o_min <= r_max`, including self-overlap across pairs
        // declared on the same branch because validated pairs are appended immediately below.
        if seen_keys
            .iter()
            .filter_map(|s| s.parse::<i128>().ok())
            .any(|k| k >= r_min && k <= r_max)
            || seen_ranges
                .iter()
                .any(|&(o_min, o_max)| r_min <= o_max && o_min <= r_max)
        {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Overlapping dfdl:choiceBranchKeyRanges across choice branches",
            ));
        }
        // Record the disjoint closed interval for subsequent pairs and branches.
        seen_ranges.push((r_min, r_max));
    }
    Ok(())
}

/// Performs a bounded depth-first search from `current_id` to detect cycles and enforce depth limits.
///
/// # Algorithm & Complexity
///
/// Implements classic two-set DFS cycle detection (`visited` = gray active recursion stack;
/// `completed` = black finished subgraphs):
/// - Encountering a node in `completed` returns immediately in `O(log V)`, allowing diamond-shaped
///   DAG sharing (multiple elements referencing the same global group or complex type) without
///   exponential re-traversal.
/// - Encountering a node in `visited` detects a true back-edge cycle (`SchemaDefinition`).
/// - Depth is checked both against `MAX_COMPILE_GRAPH_DEPTH` (`ImplementationLimit`) and against
///   `view.terms().len()` as a defensive pigeonhole bound.
/// - Complexity is `O((V + E) log V)` time and `O(D)` stack/ancestor space (`D <= MAX_COMPILE_GRAPH_DEPTH`).
///
/// # Arguments
///
/// - `view`: Read-only HIR lookup view.
/// - `current_id`: Current `NodeId` being visited.
/// - `depth`: `0`-based recursion depth from `root_element_id`.
/// - `visited`: Active ancestor stack for cycle detection.
/// - `completed`: Set of fully explored, cycle-free `NodeId`s.
///
/// # Errors
///
/// Returns `SchemaDefinition` on recursive cycles or path length exceeding term count, or
/// `ImplementationLimit` if `depth > MAX_COMPILE_GRAPH_DEPTH`.
fn detect_reference_cycles(
    view: &HirValidationView<'_>,
    current_id: NodeId,
    depth: usize,
    visited: &mut Vec<NodeId>,
    completed: &mut alloc::collections::BTreeSet<NodeId>,
) -> DFDLResult<()> {
    // Subgraph already verified cycle-free from another parent path (diamond DAG sharing).
    if completed.contains(&current_id) {
        return Ok(());
    }
    // Back-edge on the active DFS stack indicates a recursive schema cycle (unsupported by DFDL).
    if visited.contains(&current_id) {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Recursive cycle detected in schema graph references",
        ));
    }
    // Guard against unbounded host stack recursion on deeply nested schemas.
    if depth > crate::limits::MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH",
        ));
    }
    // Pigeonhole invariant: a simple acyclic path cannot exceed the total number of declared terms.
    if visited.len() > view.terms().len() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema graph traversal depth exceeded term count",
        ));
    }

    // Push current node onto the active ancestor stack using fallible `try_push` (`no_std` OOM guard).
    try_push(visited, current_id)?;
    // Saturating increment prevents integer wrap even if MAX_COMPILE_GRAPH_DEPTH is tuned high.
    let next_depth = depth.saturating_add(1);

    // Walk child references recursively to detect back-edges and excessive nesting depth.
    // Dangling targets are ignored here because Pass 1 already verified structural NodeId existence.
    if let Some(term) = view.get_term(current_id) {
        match term.kind {
            // Sequences expand into each member term in declaration order.
            TermKind::Sequence(ref seq) => {
                for &child_id in &seq.members {
                    detect_reference_cycles(view, child_id, next_depth, visited, completed)?;
                }
            }
            // Choices expand into each alternative branch term.
            TermKind::Choice(ref choice) => {
                for &branch_id in &choice.branches {
                    detect_reference_cycles(view, branch_id, next_depth, visited, completed)?;
                }
            }
            // Group references follow their single target model group.
            TermKind::GroupRef(target_id) => {
                detect_reference_cycles(view, target_id, next_depth, visited, completed)?;
            }
            // Complex elements descend into their backing model group; simple elements are leaves.
            TermKind::Element(ref elem) => {
                if let crate::schema::ir::CompiledType::Complex(complex_id) = elem.type_ir {
                    detect_reference_cycles(view, complex_id, next_depth, visited, completed)?;
                }
            }
        }
    }

    // Pop from active path and mark node completed so shared DAG paths skip re-traversal.
    visited.pop();
    completed.insert(current_id);
    Ok(())
}

/// Recursively verifies that all non-`inputValueCalc` simple descendants of a complex element
/// using `dfdl:lengthKind="pattern"` have compatible text representation or ISO-8859-1 `xs:hexBinary`.
///
/// # Edge Cases
///
/// - `inputValueCalc` elements have no physical bitstream representation and are skipped (neither
///   they nor their simple value violate DFDL-12-088R).
/// - If `visited` already contains `current_id`, the traversal returns `Ok(())` without looping,
///   deferring any true recursive-cycle error reporting to Pass 2 (`detect_reference_cycles`).
/// - Dynamic `dfdl:encoding` expressions cannot be statically checked as ISO-8859-1 and are
///   allowed here so runtime encoding validation handles them when parsing `xs:hexBinary`.
///
/// # Arguments
///
/// - `view`: Read-only HIR lookup view.
/// - `current_id`: Current descendant `NodeId` (model group, `GroupRef`, or nested element) under inspection.
/// - `visited`: Active traversal path used to guard against re-entering cycles if called independently.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` (`DFDL-12-088R`) if any physically represented
/// descendant simple element uses binary representation (other than ISO-8859-1 `xs:hexBinary`)
/// or non-ISO-8859-1 `xs:hexBinary`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`, DFDL-12-088R)
fn check_pattern_complex_descendants(
    view: &HirValidationView<'_>,
    current_id: NodeId,
    visited: &mut Vec<NodeId>,
) -> DFDLResult<()> {
    // Avoid infinite recursion if a cycle exists along the current traversal path; Pass 2
    // (`detect_reference_cycles`) is responsible for diagnosing cycles with the canonical error.
    if visited.contains(&current_id) {
        return Ok(());
    }
    // Push current descendant onto active path with fallible allocation check before recursing.
    try_push(visited, current_id)?;
    // Dangling child NodeIds are diagnosed when validating the owning model group directly.
    if let Some(term) = view.get_term(current_id) {
        match term.kind {
            TermKind::Element(ref elem) => {
                // Only physically represented elements constrain pattern-length character decoding.
                if term.properties.input_value_calc_prop.is_none() {
                    match elem.type_ir {
                        crate::schema::ir::CompiledType::Simple(st) => {
                            // ISO-8859-1 provides an unambiguous 1:1 byte-to-char mapping for xs:hexBinary.
                            let is_iso8859_hex = st
                                == crate::infoset::value::DfdlSimpleType::HexBinary
                                && matches!(
                                    term.properties.encoding,
                                    crate::encoding::EncodingKind::Iso8859_1
                                );
                            // Static non-ISO-8859-1 hexBinary descendants violate DFDL-12-088R.
                            let bad_hex = st == crate::infoset::value::DfdlSimpleType::HexBinary
                                && !term.properties.encoding_prop.is_expression()
                                && !is_iso8859_hex;
                            // Non-string/non-hexBinary simple descendants must have representation="text".
                            let bad_bin = st != crate::infoset::value::DfdlSimpleType::HexBinary
                                && st != crate::infoset::value::DfdlSimpleType::String
                                && term.properties.representation
                                    != crate::schema::ir::Representation::Text;
                            if bad_hex || bad_bin {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Elements of complex type with dfdl:lengthKind='pattern' must have child content with representation 'text' (or ISO-8859-1 xs:hexBinary) (DFDL-12-088R), but element '{}' has incompatible representation/encoding",
                                    elem.name.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                        crate::schema::ir::CompiledType::Complex(child_complex_id) => {
                            // Recurse into nested complex-type model groups.
                            check_pattern_complex_descendants(view, child_complex_id, visited)?;
                        }
                    }
                }
            }
            TermKind::Sequence(ref seq) => {
                // Check every sequence member under the pattern-length complex ancestor in order.
                for &child_id in &seq.members {
                    check_pattern_complex_descendants(view, child_id, visited)?;
                }
            }
            TermKind::Choice(ref choice) => {
                // Check every alternative choice branch under the pattern-length complex ancestor.
                for &branch_id in &choice.branches {
                    check_pattern_complex_descendants(view, branch_id, visited)?;
                }
            }
            TermKind::GroupRef(target_id) => {
                // Follow group references transparently so reusable groups are validated under the pattern ancestor.
                check_pattern_complex_descendants(view, target_id, visited)?;
            }
        }
    }
    // Pop current node before returning so sibling DAG paths referencing the same subgraph can re-check it.
    visited.pop();
    Ok(())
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
    use crate::infoset::value::DfdlSimpleType;
    use crate::schema::ir::{CompiledElement, CompiledSequence, CompiledType};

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
        use crate::schema::ir::{CompiledChoice, Representation, ResolvedProperties};

        // 1. Arrange: declare a string variable with a default and a ParseOnly integer variable.
        // Verifies both `define_variable` (default External direction) and
        // `define_variable_with_direction` (explicit ParseOnly), plus `get_term` / `get_term_props`.
        let mut b = SchemaBuilder::new();
        b.define_variable(
            QName::local("v1"),
            DfdlSimpleType::String,
            Some(crate::infoset::value::DfdlValue::String("val".into())),
        );
        // ParseOnly variable without default value (must be initialized via setVariable before read).
        b.define_variable_with_direction(
            QName::local("v2"),
            DfdlSimpleType::Int,
            None,
            crate::expr::variables::VariableDirection::ParseOnly,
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
        let e1_id = b.add_term_with_props(
            QName::local("e1"),
            TermKind::Element(elem_valid),
            ResolvedProperties::default(),
        ).unwrap();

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
        let bad_id = b_min_max.add_term(QName::local("badOccurs"), TermKind::Element(elem_invalid)).unwrap();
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
        let c_id = b_choice.add_term(QName::local("choice"), TermKind::Choice(choice)).unwrap();
        b_choice.set_root(c_id);
        assert!(b_choice.build().is_err());

        // 3b. Test non-existent group ref target (`NodeId(777)`).
        // Pass 1 validates every `TermKind::GroupRef(target_id)` against the HIR term table.
        // Arrange: create a GroupRef pointing to an unallocated target `NodeId`.
        let mut b_grp = SchemaBuilder::new();
        // Act & Assert: dangling GroupRef target fails HIR validation.
        let g_id = b_grp.add_term(QName::local("grp"), TermKind::GroupRef(NodeId(777))).unwrap();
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
        let bin_id = b_pat.add_term_with_props(QName::local("binChild"), TermKind::Element(bin_elem), bin_props).unwrap();

        // Wrap the binary element inside a Sequence model group.
        let seq_pat = CompiledSequence {
            members: alloc::vec![bin_id],
        };
        let seq_id = b_pat.add_term(QName::local("patSeq"), TermKind::Sequence(seq_pat)).unwrap();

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
        let pat_root_id = b_pat.add_term_with_props(QName::local("patRoot"), TermKind::Element(pat_elem), pat_props).unwrap();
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
        let s1_id = b_cycle.add_term(QName::local("s1"), TermKind::Sequence(CompiledSequence { members: alloc::vec![NodeId(1)] })).unwrap();
        let _s2_id = b_cycle.add_term(QName::local("s2"), TermKind::Sequence(CompiledSequence { members: alloc::vec![s1_id] })).unwrap();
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
            length_prop: Some(crate::schema::ir::DfdlProp::constant(4)),
            occurs_count_prop: Some(crate::schema::ir::DfdlProp::constant(2)),
            // Raw `{ 1 + 2 }` in Constant slot is promoted to a parsed Expression AST in Stage 3.
            input_value_calc_prop: Some(crate::schema::ir::DfdlProp::constant("{ 1 + 2 }".into())),
            // Expression discriminator (`fn:true()`) compiled to boxed `discriminator_ast` in Stage 11.
            discriminator: Some("{ fn:true() }".into()),
            discriminator_test_kind: crate::schema::ir::TestKind::Expression,
            // Expression choiceDispatchKey (`'A'`) compiled to boxed `choice_dispatch_key_ast` in Stage 12.
            choice_dispatch_key: Some("{ 'A' }".into()),
            // Pattern assert (`[0-9]+`) compiled to `compiled_regex` in Stage 10.
            asserts: alloc::vec![crate::schema::ir::CompiledAssert {
                test_expr: "[0-9]+".into(),
                test_ast: None,
                compiled_regex: None,
                test_kind: crate::schema::ir::TestKind::Pattern,
                failure_type: crate::schema::ir::FailureType::ProcessingError,
                message: None,
            }],
            // Primary XSD `xs:pattern` facet (`[a-z]+`) compiled to `compiled_pattern` in Stage 9.
            facets: crate::schema::ir::SimpleTypeFacets {
                pattern: Some("[a-z]+".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        // Sibling element exercises `output_value_calc_prop` `{ ../a }` promotion in Stage 4 independently.
        let p_pre_ovc = ResolvedProperties {
            output_value_calc_prop: Some(crate::schema::ir::DfdlProp::constant("{ ../a }".into())),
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
                TermKind::Sequence(CompiledSequence { members: alloc::vec![ep, ep_ovc] }),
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
        assert!(tp.input_value_calc_prop.as_ref().is_some_and(|p| p.is_expression()));
        assert!(tp_ovc.output_value_calc_prop.as_ref().is_some_and(|p| p.is_expression()));
        // Discriminator, choiceDispatchKey, pattern assert, and xs:pattern facet are precompiled.
        assert!(tp.discriminator_ast.is_some());
        assert!(tp.choice_dispatch_key_ast.is_some());
        assert!(tp.asserts.first().is_some_and(|a| a.compiled_regex.is_some()));
        assert!(tp.facets.compiled_pattern.is_some());

        // 9a. Wave C2: invalid regex in `lengthPattern` propagates SDE either at `add_term_with_props` or `build`.
        // Ensures malformed pattern lengths cannot silently postpone syntax failures until runtime parsing.
        // Arrange: unclosed character class `[unclosed` in `dfdl:lengthPattern`.
        let mut b_bad_pat = SchemaBuilder::new();
        let mut bad_pat_props = ResolvedProperties {
            length_kind: crate::schema::ir::LengthKind::Pattern,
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
                TermKind::Sequence(CompiledSequence { members: alloc::vec![] }),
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
                    type_ir: CompiledType::Complex(crate::schema::ir::NodeId(999)),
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
                TermKind::Sequence(CompiledSequence { members: alloc::vec![] }),
            )
            .unwrap();
        // Add `GroupRef(c1)` pointing back to sequence `c1`.
        let c2 = b_cyc.add_term(QName::local("c2"), TermKind::GroupRef(c1)).unwrap();
        // Close the cycle by mutating sequence `c1`'s members to reference group reference `c2`.
        b_cyc.terms[0].kind = TermKind::Sequence(CompiledSequence { members: alloc::vec![c2] });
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
        use crate::infoset::{DfdlSimpleType, DfdlValue};
        use crate::schema::ir::{
            CompiledChoice, CompiledElement, CompiledSequence, CompiledType, OccursCountKind,
            SimpleTypeFacets,
        };

        // Helper closure to construct, root, and run HIR+cycle+XPath validation (`build()`)
        // on a standalone element with configurable properties, type IR, and `(minOccurs, maxOccurs)`.
        let build_elem = |props: ResolvedProperties,
                          ty: CompiledType,
                          min: usize,
                          max: Option<usize>| {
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
        assert!(f_facets.validate_value_detailed(&DfdlValue::Float(0.1_f32)).is_ok());
        assert!(f_facets.validate_value_detailed(&DfdlValue::Float(0.7_f32)).is_ok());
        // Out-of-range 0.8_f32 fails, and its diagnostic message formats in `f32` precision.
        let f_err = f_facets.validate_value_detailed(&DfdlValue::Float(0.8_f32)).unwrap_err();
        // Verify error message formats f32 `0.8` cleanly rather than widening to `0.8000000119...`.
        assert!(!f_err.message.as_str().contains("0.800000"), "{}", f_err.message);
        // Arrange & Assert: +/-INF inclusive bounds accept infinities; maxExclusive="INF" rejects +INF
        // per XML Schema Part 2 §3.2.4 float lexical infinity rules.
        let inf_facets = SimpleTypeFacets {
            min_inclusive: Some("-INF".into()),
            max_inclusive: Some("INF".into()),
            ..Default::default()
        };
        assert!(inf_facets.validate_value_detailed(&DfdlValue::Float(f32::INFINITY)).is_ok());
        assert!(inf_facets.validate_value_detailed(&DfdlValue::Float(f32::NEG_INFINITY)).is_ok());
        let inf_err = SimpleTypeFacets {
            max_exclusive: Some("INF".into()),
            ..Default::default()
        }
        .validate_value_detailed(&DfdlValue::Float(f32::INFINITY))
        .unwrap_err();
        // Verify XSD infinity renders as "INF" rather than float-formatted "INF.0".
        assert!(!inf_err.message.as_str().contains("INF.0"), "{}", inf_err.message);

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
                TermKind::Choice(CompiledChoice { branches: alloc::vec![e1] }),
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
        assert_eq!(b_exp.build().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);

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
                TermKind::Choice(CompiledChoice { branches: alloc::vec![br] }),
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
                    TermKind::Choice(CompiledChoice { branches: alloc::vec![b1, b2] }),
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
            ResolvedProperties { occurs_count_kind: OccursCountKind::Fixed, ..Default::default() },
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
        assert!(
            build_elem(sv_props, CompiledType::Simple(DfdlSimpleType::Int), 0, None).is_err()
        );

        // P2-3a: Simultaneous `inputValueCalc` and `outputValueCalc` on the same element -> SDE.
        // Per DFDL §17, an element cannot simultaneously derive its infoset value during parse
        // and synthesize its unparse value from an expression; `validate_element_term` rejects it.
        assert!(build_elem(
            ResolvedProperties {
                input_value_calc_prop: Some(crate::schema::ir::DfdlProp::constant("1".into())),
                output_value_calc_prop: Some(crate::schema::ir::DfdlProp::constant("2".into())),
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
            .add_term(QName::local("s"), TermKind::Sequence(CompiledSequence { members: alloc::vec![] }))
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
                    input_value_calc_prop: Some(crate::schema::ir::DfdlProp::constant("1".into())),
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
                    input_value_calc_prop: Some(crate::schema::ir::DfdlProp::constant("1".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        // Attach the IVC element directly to `ch.branches` so `validate_choice_term` inspects it.
        let ch_ic = b_ic
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice { branches: alloc::vec![ivc_br] }),
                ResolvedProperties { initiated_content: true, ..Default::default() },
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
        use crate::infoset::DfdlSimpleType;
        use crate::schema::ir::{
            CompiledChoice, CompiledElement, CompiledSequence, CompiledType, DfdlProp,
            OccursCountKind,
        };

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
            assert_eq!(sb.build_semantic().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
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
            assert_eq!(sb.build_semantic().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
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
            let gref = sb.add_term(QName::local("gref"), TermKind::GroupRef(gseq)).unwrap();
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
            assert_eq!(sb_ch.build_semantic().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
        }
    }
}
