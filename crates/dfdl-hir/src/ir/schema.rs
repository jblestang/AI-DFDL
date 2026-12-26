//! Compiled High-Level Intermediate Representation (HIR) schema graph structures.
//!
//! # Architecture Role
//!
//! This module defines the immutable HIR graph (`CompiledSchema`, `CompiledTerm`, `TermKind`,
//! `CompiledElement`, `CompiledSequence`, `CompiledChoice`, `CompiledType`, and crate-internal
//! `CompiledSchemaParts`) produced by `SchemaBuilder` after parsing XSD/DFDL schema documents
//! and resolving scoped DFDL format properties. The HIR serves as the validated input to
//! Semantic IR (SIR) lowering via `SemanticLowerer`.
//!
//! # Key Invariants
//!
//! - **Arena Indexing**: `CompiledSchema::terms` stores nodes in a flat vector where each
//!   `NodeId(i)` normally sits at 0-based index `i`, enabling `O(1)` lookup with a linear-scan
//!   fallback for non-dense synthetic test fixtures.
//! - **Pre-Construction Structural Validation**: `CompiledSchema::try_from_builder_parts`
//!   runs `validate_hir_structural_parts` to verify `NodeId` uniqueness, valid root element
//!   linkage, resolved target references, acyclic group references, and nesting depth bounds.
//! - **Property Interning**: Each `CompiledTerm` shares an immutable `Arc<ResolvedProperties>`
//!   so identical resolved property configurations do not duplicate memory across terms.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Component Model)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Variables)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping and Precedence)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Expression and Path Validation)
//! - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Infoset Representation)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Unqualified Path Steps)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)

// Required for `Arc`, `String`, and `Vec` under `#![no_std]`.
extern crate alloc;
use alloc::sync::Arc;
use alloc::vec::Vec;

// Dense 0-based schema graph node identifier shared across HIR and SIR.
use dfdl_sir::common::NodeId;
// Interned, fully scoped DFDL format properties attached to each term.
use super::properties::ResolvedProperties;
// Primitive XSD/DFDL scalar types and typed infoset values for defaults.
use dfdl_infoset::value::{DfdlSimpleType, DfdlValue};
// XML namespace-qualified name representation for elements, groups, and paths.
use dfdl_types::QName;

/// Compiled schema type definition classifying an element as simple or complex.
///
/// Distinguishes leaf scalar elements backed by a `DfdlSimpleType` from structured
/// complex elements whose content is governed by a child sequence or choice model group.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Types)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Elements)
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Complex Types)
#[derive(Debug, Clone, PartialEq)]
pub enum CompiledType {
    /// Simple type carrying a primitive DFDL scalar type (`xs:string`, `xs:int`, `xs:hexBinary`, etc.).
    Simple(DfdlSimpleType),
    /// Complex container type referencing the `NodeId` of its child sequence or choice model group.
    Complex(NodeId),
}

/// Compiled Element Information Item declaration in the HIR graph.
///
/// Captures the structural facets of an `<xs:element>` declaration after XSD type resolution,
/// occurrence-bound normalization, nillable handling, and default-value parsing. Physical
/// encoding and framing properties live separately on the enclosing `CompiledTerm::properties`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Element Declarations)
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default Values)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable Elements)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Occurrence Bounds)
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledElement {
    /// Namespace-qualified name of the element (`QName`).
    pub name: QName,
    /// Compiled type definition (`Simple` scalar or `Complex` child group reference).
    pub type_ir: CompiledType,
    /// Minimum required occurrences (`minOccurs`), 0-based count where `0` denotes an optional element.
    pub min_occurs: usize,
    /// Maximum allowed occurrences (`maxOccurs`), where `Some(n)` caps occurrences at `n` and `None` means `unbounded`.
    pub max_occurs: Option<usize>,
    /// Whether the element allows a nil value (`nillable="true"` in XSD / DFDL §13.15).
    pub is_nillable: bool,
    /// Optional pre-parsed default value (`default="..."`) used when missing or defaulted per DFDL §9.4.2.
    pub default_value: Option<DfdlValue>,
}

/// Compiled `<xs:sequence>` model group representation in the HIR graph.
///
/// Holds ordered member `NodeId`s corresponding to child elements, nested sequences, choices,
/// or group references in schema declaration order.
///
/// # Normative References
///
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompiledSequence {
    /// Ordered list of member term `NodeId` references in 0-based declaration order.
    pub members: Vec<NodeId>,
}

/// Compiled `<xs:choice>` model group representation in the HIR graph.
///
/// Holds the candidate alternative branch `NodeId`s evaluated during choice dispatch or
/// speculative branch parsing in schema declaration order.
///
/// # Normative References
///
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompiledChoice {
    /// List of alternative branch term `NodeId` references in 0-based declaration order.
    pub branches: Vec<NodeId>,
}

/// Discriminant identifying the structural role of a `CompiledTerm` in the HIR graph.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
#[derive(Debug, Clone, PartialEq)]
pub enum TermKind {
    /// Element declaration or element reference term (`CompiledElement`).
    Element(CompiledElement),
    /// Ordered sequence model group term (`CompiledSequence`).
    Sequence(CompiledSequence),
    /// Alternative choice model group term (`CompiledChoice`).
    Choice(CompiledChoice),
    /// Reference to a reusable named `<xs:group>` definition identified by its target `NodeId`.
    GroupRef(NodeId),
}

/// Executable schema term combining a unique `NodeId`, `QName`, `TermKind`, and interned `ResolvedProperties`.
///
/// Represents a single node in the `CompiledSchema::terms` graph arena. Scoped DFDL format
/// annotations are already merged onto `properties` following DFDL §8.1 scoping rules.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping)
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledTerm {
    /// Unique internal node identifier (`0`-based arena index in normal builder output).
    pub id: NodeId,
    /// Qualified name of the term (element name, group name, or synthetic group identifier).
    pub name: QName,
    /// Structural term kind (`Element`, `Sequence`, `Choice`, or `GroupRef`).
    pub kind: TermKind,
    /// Interned DFDL property set shared via `Arc` across identical resolved property configurations.
    pub properties: Arc<ResolvedProperties>,
}

/// Immutable, structurally validated High-Level IR (HIR) compiled DFDL schema.
///
/// Represents the resolved XSD/DFDL graph (terms, types, resolved properties, variables,
/// execution tunables, and compilation warnings) prior to Semantic IR (SIR) lowering via
/// [`SemanticLowerer`](crate::SemanticLowerer).
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Model)
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Variables)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Unqualified Path Steps)
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledSchema {
    /// Root entry `<xs:element>` `NodeId` where parsing and unparsing begin.
    root_element_id: NodeId,
    /// Immutable graph arena storing compiled terms indexed by `NodeId`.
    terms: Vec<CompiledTerm>,
    /// Table of schema-defined and predefined DFDL variables (`dfdl:defineVariable`, §7).
    variable_map: dfdl_core::expr::variables::VariableMap,
    /// Inverse of the `allowSignedIntegerLength1Bit` tunable. Defaults to `false`, i.e. 1-bit
    /// signed binary integers are allowed (they behave as unsigned); when `true` they are an error.
    disallow_signed_integer_length_1bit: bool,
    /// `maxOccursBounds` tunable: upper bound on array occurrences parsed; `None` means unlimited.
    max_occurs_bounds: Option<usize>,
    /// Policy for resolving unqualified path steps in expressions (§18.4).
    unqualified_path_step_policy: dfdl_types::UnqualifiedPathStepPolicy,
    /// `maxHexBinaryLengthInBytes` tunable: maximum allowed byte length for `xs:hexBinary` values (`None` = unlimited).
    max_hex_binary_length_in_bytes: Option<usize>,
    /// `maxSkipLengthInBytes` tunable: maximum allowed byte length for `leadingSkip` and `trailingSkip` (in bytes).
    max_skip_length_in_bytes: usize,
    /// Inverse of the `allowExpressionResultCoercion` tunable. Defaults to `false`, i.e.
    /// automatic coercion of expression results to target types is allowed.
    disallow_expression_result_coercion: bool,
    /// Opt-in Daffodil/ICU compatibility tunable truncating `xs:dateTime` fractional seconds to millis.
    truncate_datetime_to_millis: bool,
    /// When `true`, rejects proprietary `dfdlx:*` / `daf:*` extension functions at runtime (`AUD-H05`).
    disallow_extensions: bool,
    /// When `true`, promotes `inputValueCalc` missing-node / out-of-range infoset errors to
    /// fatal `SchemaDefinition` errors to match Apache Daffodil RSDE behavior (`Compat` policy).
    /// When `false` (`StrictDfdl10`), those remain backtrackable `Parse` errors per GFD.240 §23.5.3.
    compat_ivc_infoset_rsde: bool,
    /// Schema Definition Warnings (SDW) accumulated during HIR construction.
    warnings: Vec<alloc::string::String>,
    /// Optional source file path or model identifier associated with this compiled schema.
    source_name: Option<alloc::string::String>,
}

/// Crate-internal bundle of raw fields used by [`SchemaBuilder`](crate::builder::SchemaBuilder)
/// when finalizing an immutable [`CompiledSchema`] or dismantling one for SIR lowering.
pub(crate) struct CompiledSchemaParts {
    /// Root entry element `NodeId` in `terms`.
    pub root_element_id: NodeId,
    /// Flat arena of all compiled `CompiledTerm` nodes.
    pub terms: Vec<CompiledTerm>,
    /// Schema variable definitions and initial default expressions (§7).
    pub variable_map: dfdl_core::expr::variables::VariableMap,
    /// When `true`, rejects 1-bit signed binary integers as Schema Definition Errors.
    pub disallow_signed_integer_length_1bit: bool,
    /// Optional upper bound on parsed array occurrences (`maxOccursBounds` tunable).
    pub max_occurs_bounds: Option<usize>,
    /// Namespace resolution policy for unqualified XPath path steps (§18.4).
    pub unqualified_path_step_policy: dfdl_types::UnqualifiedPathStepPolicy,
    /// Optional maximum byte length allowed for `xs:hexBinary` payloads.
    pub max_hex_binary_length_in_bytes: Option<usize>,
    /// Maximum byte length permitted for `leadingSkip` and `trailingSkip` properties.
    pub max_skip_length_in_bytes: usize,
    /// When `true`, disallows implicit coercion of DFDL expression result types.
    pub disallow_expression_result_coercion: bool,
    /// When `true`, truncates parsed `xs:dateTime` fractional seconds to millisecond precision.
    pub truncate_datetime_to_millis: bool,
    /// When `true`, rejects proprietary `dfdlx:*` / `daf:*` extension functions at runtime (`AUD-H05`).
    pub disallow_extensions: bool,
    /// When `true`, promotes `inputValueCalc` missing-node / out-of-range infoset errors to RSDE (`R2-M04`).
    pub compat_ivc_infoset_rsde: bool,
    /// Accumulated Schema Definition Warnings emitted during schema construction.
    pub warnings: Vec<alloc::string::String>,
    /// Optional source file name or diagnostic identifier for this schema.
    pub source_name: Option<alloc::string::String>,
}

impl CompiledSchema {
    /// Validates HIR structural parts and constructs an immutable HIR [`CompiledSchema`] without
    /// eagerly lowering Semantic IR.
    ///
    /// Delegates structural verification (term count bounds, `NodeId` uniqueness, valid root
    /// reference, missing targets, group-reference cycles, and depth limits) to
    /// `validate_hir_structural_parts` before sealing the graph.
    ///
    /// # Arguments
    ///
    /// - `parts`: Raw `CompiledSchemaParts` assembled by `SchemaBuilder`.
    ///
    /// # Returns
    ///
    /// `Ok(CompiledSchema)` when all structural HIR invariants hold.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` (`SchemaDefinition` or `InternalInvariant`) if
    /// `validate_hir_structural_parts` detects a dangling reference, duplicate `NodeId`, cycle,
    /// or limit violation.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
    pub(crate) fn try_from_builder_parts(
        parts: CompiledSchemaParts,
    ) -> dfdl_types::error::DFDLResult<Self> {
        // Enforce all structural HIR invariants prior to sealing the immutable schema.
        super::validation::validate_hir_structural_parts(&parts)?;
        // Move validated parts directly into the immutable `CompiledSchema`.
        Ok(Self {
            root_element_id: parts.root_element_id,
            terms: parts.terms,
            variable_map: parts.variable_map,
            disallow_signed_integer_length_1bit: parts.disallow_signed_integer_length_1bit,
            max_occurs_bounds: parts.max_occurs_bounds,
            unqualified_path_step_policy: parts.unqualified_path_step_policy,
            max_hex_binary_length_in_bytes: parts.max_hex_binary_length_in_bytes,
            max_skip_length_in_bytes: parts.max_skip_length_in_bytes,
            disallow_expression_result_coercion: parts.disallow_expression_result_coercion,
            truncate_datetime_to_millis: parts.truncate_datetime_to_millis,
            disallow_extensions: parts.disallow_extensions,
            compat_ivc_infoset_rsde: parts.compat_ivc_infoset_rsde,
            warnings: parts.warnings,
            source_name: parts.source_name,
        })
    }

    /// Consumes this HIR schema into its raw [`CompiledSchemaParts`] for explicit lowering.
    ///
    /// Transfers ownership of the term arena, variable map, tunables, and warnings without
    /// cloning so SIR lowering can move data directly.
    ///
    /// # Returns
    ///
    /// The decomposed `CompiledSchemaParts` containing all fields of this schema.
    pub(crate) fn into_parts(self) -> CompiledSchemaParts {
        // Unpack all fields by move to avoid cloning large term/variable structures.
        CompiledSchemaParts {
            root_element_id: self.root_element_id,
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
        }
    }

    /// Test-only constructor allowing unit tests inside `dfdl-core` to build synthetic HIR schemas
    /// (including intentionally malformed negative fixtures such as dangling root IDs or cyclic refs)
    /// without failing construction.
    ///
    /// # Arguments
    ///
    /// - `root_element_id`: Entry `NodeId` (may intentionally point outside `terms` in negative tests).
    /// - `terms`: Synthetic `CompiledTerm` vector forming the test graph.
    /// - `variable_map`: Variable declarations active for the test schema.
    ///
    /// # Returns
    ///
    /// A `CompiledSchema` populated with default tunable values and empty warnings/source name.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    #[must_use]
    pub fn new_for_test(
        root_element_id: NodeId,
        terms: Vec<CompiledTerm>,
        variable_map: dfdl_core::expr::variables::VariableMap,
    ) -> Self {
        // Bypass `validate_hir_structural_parts` and populate default Daffodil-aligned tunables.
        Self {
            root_element_id,
            terms,
            variable_map,
            disallow_signed_integer_length_1bit: false,
            max_occurs_bounds: None,
            unqualified_path_step_policy: Default::default(),
            max_hex_binary_length_in_bytes: None,
            max_skip_length_in_bytes: dfdl_types::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            disallow_expression_result_coercion: false,
            truncate_datetime_to_millis: false,
            disallow_extensions: false,
            compat_ivc_infoset_rsde: false,
            warnings: Vec::new(),
            source_name: None,
        }
    }

    /// Returns the root entry element [`NodeId`].
    ///
    /// # Returns
    ///
    /// The `NodeId` of the document root `<xs:element>` in `terms`.
    #[inline]
    #[must_use]
    pub const fn root_element_id(&self) -> NodeId {
        self.root_element_id
    }

    /// Returns the immutable slice of all compiled terms in the schema graph arena.
    ///
    /// # Returns
    ///
    /// Slice `&[CompiledTerm]` ordered as emitted during schema compilation.
    #[inline]
    #[must_use]
    pub fn terms(&self) -> &[CompiledTerm] {
        &self.terms
    }

    /// Returns the read-only schema-level [`VariableMap`](dfdl_core::expr::variables::VariableMap) (§7).
    ///
    /// # Returns
    ///
    /// Immutable reference to the compiled `VariableMap`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
    #[inline]
    #[must_use]
    pub fn variable_map(&self) -> &dfdl_core::expr::variables::VariableMap {
        &self.variable_map
    }

    /// Returns Schema Definition Warnings emitted during schema compilation.
    ///
    /// # Returns
    ///
    /// Slice of warning message strings accumulated during HIR construction.
    #[inline]
    #[must_use]
    pub fn warnings(&self) -> &[alloc::string::String] {
        &self.warnings
    }

    /// Returns the optional source file or model identifier associated with this schema.
    ///
    /// # Returns
    ///
    /// `Some(&str)` if a source name was provided to the builder, or `None` otherwise.
    #[inline]
    #[must_use]
    pub fn source_name(&self) -> Option<&str> {
        self.source_name.as_deref()
    }

    /// Returns `true` when 1-bit signed binary integers are disallowed (`allowSignedIntegerLength1Bit=false`).
    ///
    /// # Returns
    ///
    /// `true` if 1-bit signed binary integers must raise a Schema Definition Error, `false` if permitted.
    #[inline]
    #[must_use]
    pub const fn disallow_signed_integer_length_1bit(&self) -> bool {
        self.disallow_signed_integer_length_1bit
    }

    /// Returns the configured `maxOccursBounds` tunable (`None` means unlimited).
    ///
    /// # Returns
    ///
    /// `Some(max_occurrences)` capping parsed array element counts, or `None` when unbounded.
    #[inline]
    #[must_use]
    pub const fn max_occurs_bounds(&self) -> Option<usize> {
        self.max_occurs_bounds
    }

    /// Returns the policy for resolving unqualified path steps in expressions (§18.4).
    ///
    /// # Returns
    ///
    /// The `UnqualifiedPathStepPolicy` configured for expression path matching.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    #[inline]
    #[must_use]
    pub const fn unqualified_path_step_policy(&self) -> dfdl_types::UnqualifiedPathStepPolicy {
        self.unqualified_path_step_policy
    }

    /// Returns the configured `maxHexBinaryLengthInBytes` tunable (`None` means unlimited).
    ///
    /// # Returns
    ///
    /// `Some(max_bytes)` giving the byte limit for `xs:hexBinary` items, or `None` when unbounded.
    #[inline]
    #[must_use]
    pub const fn max_hex_binary_length_in_bytes(&self) -> Option<usize> {
        self.max_hex_binary_length_in_bytes
    }

    /// Returns the configured `maxSkipLengthInBytes` tunable.
    ///
    /// # Returns
    ///
    /// Maximum allowed `leadingSkip` or `trailingSkip` length in bytes.
    #[inline]
    #[must_use]
    pub const fn max_skip_length_in_bytes(&self) -> usize {
        self.max_skip_length_in_bytes
    }

    /// Returns `true` when automatic expression result coercion is disallowed.
    ///
    /// # Returns
    ///
    /// `true` if `allowExpressionResultCoercion` is disabled, `false` when implicit coercion is allowed.
    #[inline]
    #[must_use]
    pub const fn disallow_expression_result_coercion(&self) -> bool {
        self.disallow_expression_result_coercion
    }

    /// Returns `true` when `xs:dateTime` fractional seconds are truncated to milliseconds.
    #[inline]
    #[must_use]
    pub const fn truncate_datetime_to_millis(&self) -> bool {
        self.truncate_datetime_to_millis
    }

    /// Returns `true` when proprietary `dfdlx:*` / `daf:*` extensions are disallowed (`AUD-H05`).
    #[inline]
    #[must_use]
    pub const fn disallow_extensions(&self) -> bool {
        self.disallow_extensions
    }

    /// Returns `true` when `inputValueCalc` missing-node / OOB infoset errors are promoted to RSDE (`R2-M04`).
    #[inline]
    #[must_use]
    pub const fn compat_ivc_infoset_rsde(&self) -> bool {
        self.compat_ivc_infoset_rsde
    }

    /// Consumes this schema and returns it with diagnostic warnings filtered by `keep`.
    ///
    /// Filtering warnings affects only diagnostic metadata and preserves all structural HIR invariants.
    ///
    /// # Arguments
    ///
    /// - `keep`: Predicate invoked with each warning string; warnings returning `false` are dropped.
    ///
    /// # Returns
    ///
    /// The updated `CompiledSchema` retaining only matching warnings.
    #[must_use]
    pub fn with_filtered_warnings(mut self, mut keep: impl FnMut(&str) -> bool) -> Self {
        // Retain only warnings accepted by the caller-supplied predicate.
        self.warnings.retain(|w| keep(w.as_str()));
        self
    }

    /// Consumes the schema and yields its collected compilation warnings.
    ///
    /// # Returns
    ///
    /// Owned `Vec<String>` of Schema Definition Warnings accumulated during compilation.
    #[must_use]
    #[doc(hidden)]
    pub fn into_warnings(self) -> Vec<alloc::string::String> {
        self.warnings
    }

    /// Resolves a term by `NodeId` from the schema graph arena.
    ///
    /// Uses `id.0` as an `O(1)` 0-based index hint into `self.terms` and verifies `term.id == id`,
    /// falling back to a linear scan for non-dense or reordered synthetic term lists.
    ///
    /// # Arguments
    ///
    /// - `id`: Target `NodeId` to look up.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledTerm)` if a term with `term.id == id` exists in `self.terms`, or `None` otherwise.
    #[inline]
    #[must_use]
    pub fn get_term(&self, id: NodeId) -> Option<&CompiledTerm> {
        // Fast path: builder-assigned NodeIds match their 0-based vector index.
        let idx = id.0 as usize;
        if let Some(term) = self.terms.get(idx) {
            if term.id == id {
                return Some(term);
            }
        }
        // Fallback linear scan for reordered or sparse test fixtures.
        self.terms.iter().find(|t| t.id == id)
    }

    /// Returns the root `CompiledTerm` of the schema graph.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledTerm)` for `self.root_element_id`, or `None` only on malformed test-only
    /// schemas constructed with a dangling `root_element_id`.
    #[must_use]
    pub fn root_term(&self) -> Option<&CompiledTerm> {
        self.get_term(self.root_element_id)
    }

    /// Finds the first compiled term whose local name matches `name`.
    ///
    /// Strips any `"prefix:"` qualifier from `name` before comparing against each term's
    /// `QName::local_name` in arena declaration order.
    ///
    /// # Arguments
    ///
    /// - `name`: Unprefixed local name or `"prefix:local"` string to search for.
    ///
    /// # Returns
    ///
    /// `Some(NodeId)` of the first matching term in `self.terms`, or `None` if no term matches.
    #[must_use]
    pub fn find_term_by_name(&self, name: &str) -> Option<NodeId> {
        // Strip any namespace prefix so callers can pass either `"local"` or `"pfx:local"`.
        let clean = name.split(':').next_back().unwrap_or(name);
        self.terms
            .iter()
            .find(|t| t.name.local_name == clean)
            .map(|t| t.id)
    }

    /// Finds a compiled element term by traversing an `InfosetPath` from the schema root.
    ///
    /// Walks `path.steps()` starting at `root_term()`, consuming an optional leading step that
    /// matches the root element's local name. Handles `.` (`is_self`) and `..` (`is_parent`) axis
    /// steps via an element stack, and resolves child element steps transparently through sequence,
    /// choice, and group-reference model groups via `collect_direct_child_element_ids` under the
    /// schema's `UnqualifiedPathStepPolicy`.
    ///
    /// # Arguments
    ///
    /// - `path`: Parsed `InfosetPath` specifying the relative or absolute steps from the schema root.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledTerm)` for the resolved target element (or `root_term()` when `path.steps()`
    /// is empty). Returns `None` if the root term is missing, a `..` step pops above the root,
    /// or any child step matches no element (picking the first match when multiple exist).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Unqualified Path Steps)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Path Navigation)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[must_use]
    pub fn find_term_by_path(
        &self,
        path: &dfdl_core::expr::path::InfosetPath,
    ) -> Option<&CompiledTerm> {
        let steps = path.steps();
        // Empty path resolves directly to the schema root element.
        if steps.is_empty() {
            return self.root_term();
        }
        let root = self.root_term()?;
        // Normalize root local name in case a prefix lingered in `local_name`.
        let clean_root = root
            .name
            .local_name
            .split(':')
            .next_back()
            .unwrap_or(&root.name.local_name);

        // Skip an initial step if it explicitly names the root element itself.
        let mut idx = 0;
        if let Some(first) = steps.first() {
            let clean_first = first.local_name();
            if clean_first == clean_root {
                idx = 1;
            }
        }

        // Maintain the ancestor chain so `..` (`is_parent`) steps can pop back up.
        let mut stack: Vec<&CompiledTerm> = alloc::vec![root];
        while idx < steps.len() {
            let step = steps.get(idx)?;
            // Self-axis step `.` leaves the current element unchanged.
            if step.is_self() {
                idx = idx.saturating_add(1);
                continue;
            }
            // Parent-axis step `..` pops one ancestor, failing if already at the root.
            if step.is_parent() {
                if stack.len() <= 1 {
                    return None;
                }
                stack.pop();
                idx = idx.saturating_add(1);
                continue;
            }

            // Collect direct child elements matching `step` across nested model groups.
            let curr_term = *stack.last()?;
            let mut match_ids: Vec<NodeId> = Vec::new();
            let mut visited: Vec<NodeId> = Vec::new();
            super::path_match::collect_direct_child_element_ids(
                &super::path_match::ChildElementQuery {
                    terms: self.terms(),
                    step,
                    in_scope_namespaces: &[],
                    policy: self.unqualified_path_step_policy(),
                },
                curr_term.id,
                true,
                &mut visited,
                &mut match_ids,
            );
            // Select the first matching child element in declaration order and descend.
            let found_id = match_ids.first().copied()?;
            let found = self.get_term(found_id)?;
            stack.push(found);
            idx = idx.saturating_add(1);
        }

        // Top of the stack holds the final resolved element term.
        stack.last().copied()
    }
}
