//! XSD Intermediate AST representations for DFDL schema compilation.
//!
//! This module defines the syntactic intermediate representation produced by the
//! XML Schema / DFDL annotation parser before lowering into the compiled semantic
//! schema and IR graph. It captures parsed `<xs:element>` declarations, simple
//! and complex type definitions, `<xs:sequence>` and `<xs:choice>` model groups,
//! `<dfdl:defineFormat>`, `<dfdl:defineEscapeScheme>`, `<dfdl:defineVariable>`,
//! and `<dfdl:setVariable>` annotations.
//!
//! # Architecture & Key Invariants
//!
//! - **`no_std` + `alloc` design**: relies exclusively on `alloc` containers
//!   (`Vec`, `String`, `BTreeMap`) so schema ASTs can be built and inspected in
//!   embedded or freestanding targets.
//! - **Arena storage (`XsdArena` / `TermId`)**: provides compact 32-bit indexed
//!   storage for `XsdTerm` nodes to reduce pointer size and heap fragmentation
//!   during lowering.
//! - **Secondary name indexing (`XsdSchema`)**: maintains lazy local-name
//!   indices over the public declaration vectors. If callers push directly to
//!   the public `Vec` fields without calling `push_*` or `rebuild_indices`,
//!   lookups automatically fall back to linear scans when lengths diverge.
//! - **Document-scoped `<dfdl:format>` isolation**: `XsdSchema::doc_formats`
//!   and `PropertyMeta::doc_key` ensure that included/imported schema documents
//!   without a top-level `<dfdl:format>` never inherit another document's defaults.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple Types)
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Complex Types and Model Groups)
//! - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070) (DFDL Format Annotations)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL Schema Document Structure)
//! - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094) (Property Scoping and Defaults)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)

extern crate alloc;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::QName;
use dfdl_hir::properties::PropertyStore;

/// Classification of an XSD element or type declaration's underlying structure.
///
/// Represents both resolved built-in/derived simple types and complex type
/// structures (either inline anonymous model groups or references to named
/// `<xs:complexType>` definitions).
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XsdType {
    /// Primitive or derived DFDL simple type (e.g., `xs:int`, `xs:string`, `xs:decimal`).
    ///
    /// Maps directly to a `DfdlSimpleType` value domain during lowering.
    Simple(DfdlSimpleType),
    /// Anonymous inline `<xs:complexType>` containing an `<xs:sequence>` model group.
    InlineSequence(XsdSequence),
    /// Anonymous inline `<xs:complexType>` containing an `<xs:choice>` model group.
    InlineChoice(XsdChoice),
    /// Reference to a globally declared `<xs:complexType name="...">` identified by `QName`.
    ///
    /// Resolved against `XsdSchema::named_complex_types` during schema lowering.
    Complex(QName),
    /// Complex type declaration that contains no `<xs:sequence>`, `<xs:choice>`, or `<xs:group>` child.
    ///
    /// Retained in the AST so schema validation can report the structural error
    /// (invalid per DFDL-14-007R / [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)).
    EmptyComplex,
}

/// Parsed `<xs:element>` declaration in the XSD AST.
///
/// Captures occurrence bounds, nillability, literal default/fixed values, type
/// classification, and any local DFDL annotations attached directly to the
/// element or its `<xs:annotation>/<xs:appinfo>` child.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable Elements)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Optional Elements)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XsdElement {
    /// Qualified name of the element (local name, optional prefix, and resolved namespace URI).
    pub name: QName,
    /// Structural type of the element (simple type, inline model group, or named complex type reference).
    pub elem_type: XsdType,
    /// Raw `type="..."` attribute string preserved when declared as a named simple or complex type.
    ///
    /// Used during lowering to resolve user-defined named simple types in `XsdSchema::named_simple_types`.
    pub type_name: Option<String>,
    /// Minimum number of element occurrences (`0` for optional, `1` default per XSD).
    pub min_occurs: usize,
    /// Maximum number of element occurrences (`None` represents `maxOccurs="unbounded"`).
    pub max_occurs: Option<usize>,
    /// Whether the element allows nil values (`nillable="true"` per [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)).
    pub is_nillable: bool,
    /// Optional XSD `default="..."` lexical value string applied when an element is empty or missing.
    pub default_value: Option<String>,
    /// Optional XSD `fixed="..."` lexical value string constraining the element's content.
    pub fixed_value: Option<String>,
    /// Local DFDL property annotations and parser metadata (`PropertyMeta`) attached to this element.
    pub properties: PropertyStore,
}

/// Parsed `<xs:sequence>` model group node.
///
/// Represents an ordered list of child terms (elements, nested sequences,
/// choices, or group references) together with DFDL sequence framing properties
/// such as `sequenceKind`, `separator`, and `initiatedContent`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XsdSequence {
    /// Ordered child terms contained within this sequence group.
    pub members: Vec<XsdTerm>,
    /// Local DFDL property annotation store and source metadata for the `<xs:sequence>`.
    pub properties: PropertyStore,
}

/// Parsed `<xs:choice>` model group node.
///
/// Represents a mutually exclusive set of alternative branch terms together with
/// DFDL choice framing properties such as `choiceLengthKind`, `choiceDispatchKey`,
/// and `initiatedContent`.
///
/// # Normative References
///
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XsdChoice {
    /// Alternative branch terms evaluated in schema declaration order.
    pub options: Vec<XsdTerm>,
    /// Local DFDL property annotation store and source metadata for the `<xs:choice>`.
    pub properties: PropertyStore,
}

/// Individual particle or term inside an `<xs:sequence>` or `<xs:choice>` model group.
///
/// # Normative References
///
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum XsdTerm {
    /// Concrete `<xs:element>` particle (or element `ref="..."` placeholder).
    Element(XsdElement),
    /// Nested `<xs:sequence>` model group particle.
    Sequence(XsdSequence),
    /// Nested `<xs:choice>` model group particle.
    Choice(XsdChoice),
    /// Named model group reference (`<xs:group ref="...">`) with its target `QName` and local DFDL annotations.
    GroupRef(QName, PropertyStore),
}

/// Strongly-typed 32-bit identifier referencing an `XsdTerm` stored in an `XsdArena`.
///
/// Using a compact 0-based `u32` index reduces memory footprint on 64-bit
/// architectures compared to direct pointers or `Box` allocations, while
/// guaranteeing deterministic ordering and trivial copyability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TermId(pub u32);

impl core::fmt::Display for TermId {
    /// Formats the term identifier as `Term#<index>` for diagnostics and debugging.
    ///
    /// # Arguments
    ///
    /// - `f`: Destination formatter receiving the textual representation.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` on success, or propagates a `core::fmt::Error` if writing fails.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Prefix with `Term#` so arena handles are unambiguous in logs and error messages.
        write!(f, "Term#{}", self.0)
    }
}

/// Linear contiguous arena storage for XSD terms (`RUST-SCH-03`).
///
/// Stores `XsdTerm` instances in a flat contiguous vector indexed by 0-based
/// `TermId` handles, mitigating heap fragmentation and cache-miss overhead
/// during schema lowering.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XsdArena {
    /// Contiguous backing storage buffer for all allocated `XsdTerm` nodes.
    terms: Vec<XsdTerm>,
}

impl XsdArena {
    /// Creates an empty arena with zero initial capacity.
    ///
    /// # Returns
    ///
    /// Returns a newly initialized empty `XsdArena`.
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self { terms: Vec::new() }
    }

    /// Creates an empty arena with pre-allocated storage for at least `capacity` terms.
    ///
    /// # Arguments
    ///
    /// - `capacity`: Number of `XsdTerm` slots to reserve without reallocating.
    ///
    /// # Returns
    ///
    /// Returns an empty `XsdArena` whose backing vector has the requested capacity.
    #[inline]
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            terms: Vec::with_capacity(capacity),
        }
    }

    /// Allocates an `XsdTerm` in the arena and returns its 0-based `TermId`.
    ///
    /// Assumes the total number of allocated terms fits within `u32::MAX`
    /// (`4_294_967_295` entries); realistic schemas contain orders of magnitude fewer.
    ///
    /// # Arguments
    ///
    /// - `term`: The `XsdTerm` node to append to the arena.
    ///
    /// # Returns
    ///
    /// Returns the newly assigned `TermId` corresponding to the inserted index.
    pub fn alloc(&mut self, term: XsdTerm) -> TermId {
        // Assign the next sequential 0-based index before pushing into the backing buffer.
        let idx = self.terms.len() as u32;
        self.terms.push(term);
        TermId(idx)
    }

    /// Returns a shared reference to the term associated with `id`.
    ///
    /// # Arguments
    ///
    /// - `id`: 0-based `TermId` handle previously returned by `XsdArena::alloc`.
    ///
    /// # Returns
    ///
    /// Returns `Some(&XsdTerm)` if `id` is within bounds, or `None` if out of range.
    #[inline]
    #[must_use]
    pub fn get(&self, id: TermId) -> Option<&XsdTerm> {
        self.terms.get(id.0 as usize)
    }

    /// Returns a mutable reference to the term associated with `id`.
    ///
    /// # Arguments
    ///
    /// - `id`: 0-based `TermId` handle previously returned by `XsdArena::alloc`.
    ///
    /// # Returns
    ///
    /// Returns `Some(&mut XsdTerm)` if `id` is within bounds, or `None` if out of range.
    #[inline]
    #[must_use]
    pub fn get_mut(&mut self, id: TermId) -> Option<&mut XsdTerm> {
        self.terms.get_mut(id.0 as usize)
    }

    /// Returns the total number of `XsdTerm` entries currently stored in the arena.
    ///
    /// # Returns
    ///
    /// Returns the 0-based count of allocated terms (valid `TermId` range is `0..len()`).
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.terms.len()
    }

    /// Returns `true` if the arena contains no allocated terms.
    ///
    /// # Returns
    ///
    /// Returns `true` when `len() == 0`, otherwise `false`.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Returns an iterator yielding `(TermId, &XsdTerm)` pairs in allocation order.
    ///
    /// # Returns
    ///
    /// An iterator over all stored terms paired with their 0-based `TermId`.
    pub fn iter(&self) -> impl Iterator<Item = (TermId, &XsdTerm)> {
        // Reconstruct each TermId directly from its enumeration position in `terms`.
        self.terms
            .iter()
            .enumerate()
            .map(|(idx, term)| (TermId(idx as u32), term))
    }
}

/// Parsed `<dfdl:defineVariable>` declaration.
///
/// Defines a schema-wide typed variable, optional default value expression or
/// literal, data-directionality, and whether external callers may supply bindings.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DfdlVariableDef {
    /// Qualified name of the declared DFDL variable.
    pub name: QName,
    /// DFDL simple type constraining values assigned to this variable.
    pub var_type: DfdlSimpleType,
    /// Optional default value literal or DFDL expression string (`defaultValue` attribute or element text).
    pub default_value: Option<String>,
    /// Variable evaluation direction (`parse`, `unparse`, or `both`) per [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088).
    pub direction: dfdl_core::expr::variables::VariableDirection,
    /// Whether external invocation bindings are permitted (`dfdl:defineVariable/@external`, default `false`).
    pub external: bool,
    /// In-scope XML namespace `(prefix, uri)` bindings captured at the declaring element (`AUD-018`).
    pub namespaces: Vec<(String, String)>,
}

/// Parsed `<dfdl:setVariable>` statement annotation.
///
/// Assigns a new value (via literal string or DFDL expression) to a previously
/// declared variable within the scope of an element, group, or sequence/choice.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DfdlSetVariable {
    /// Qualified name of the target variable (`ref` attribute on `<dfdl:setVariable>`).
    pub var_name: QName,
    /// DFDL expression (`{...}`) or literal string used to compute the assigned value.
    pub value_expr: String,
}

/// Named simple type declaration (`<xs:simpleType name="...">`) in an XSD schema.
///
/// Preserves both the direct annotations written on the `<xs:simpleType>` node
/// and the effective property store enriched with file-local `<dfdl:format>`
/// defaults so duplicate-definition checks and property inheritance remain distinct.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XsdNamedSimpleType {
    /// Qualified name of the named simple type.
    pub name: QName,
    /// Underlying resolved XSD base type (typically `XsdType::Simple`).
    pub xsd_type: XsdType,
    /// Direct DFDL properties explicitly specified on `<xs:simpleType>`.
    ///
    /// Preserved separately from `effective_props` so `merge_collecting_conflicts` can compare
    /// syntactic definitions accurately without format-propagation noise.
    pub local_props: PropertyStore,
    /// Effective DFDL properties including inherited `<dfdl:format>` defaults from its defining schema.
    pub effective_props: PropertyStore,
}

/// Index bucket storing one or more 0-based vector positions sharing a local name.
///
/// Optimizes the common unique-name case (`One`) without allocating an inner `Vec`,
/// promoting to `Many` only when multiple declarations across namespaces share the
/// same `local_name`.
#[derive(Debug, Clone)]
enum IndexSlot {
    /// Single declaration index at `0`-based offset in the backing vector.
    One(usize),
    /// Multiple declaration indices colliding on the same `local_name`.
    Many(Vec<usize>),
}

/// Secondary local-name index over a `Vec` in `XsdSchema`.
///
/// Provides `O(log N + k)` lookup via `BTreeMap` by local name while remaining
/// resilient to callers mutating the public `Vec` fields directly: whenever
/// `indexed_len` differs from the slice length, lookups transparently fall back
/// to a linear scan until `push_*` or `rebuild_indices` re-synchronizes it.
#[derive(Debug, Clone, Default)]
struct NameIndex {
    /// Expected length of the backing `Vec` when this index was last updated.
    indexed_len: usize,
    /// Map from declaration `local_name` to 0-based slot index(es) in the backing `Vec`.
    by_local: BTreeMap<String, IndexSlot>,
}

impl PartialEq for NameIndex {
    /// Ignores derived index state during `XsdSchema` equality comparisons.
    ///
    /// Because `NameIndex` is strictly a cache over `XsdSchema`'s public `Vec`
    /// fields, two schemas with identical declarations are equal even if one
    /// has an unbuilt or stale index.
    ///
    /// # Arguments
    ///
    /// - `_other`: Right-hand `NameIndex` operand (unused).
    ///
    /// # Returns
    ///
    /// Always returns `true`.
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for NameIndex {}

impl NameIndex {
    /// Records a declaration's `local_name` at 0-based `idx` in the index.
    ///
    /// # Arguments
    ///
    /// - `local_name`: Unqualified local name key to index.
    /// - `idx`: 0-based index of the entry in the corresponding `XsdSchema` vector.
    fn push(&mut self, local_name: &str, idx: usize) {
        // Track the highest covered length so direct external pushes invalidate the cache.
        self.indexed_len = self.indexed_len.max(idx.saturating_add(1));
        if let Some(slot) = self.by_local.get_mut(local_name) {
            match slot {
                // Promote a single-entry slot to a collision list on the second occurrence.
                IndexSlot::One(prev) => {
                    let prev_idx = *prev;
                    *slot = IndexSlot::Many(alloc::vec![prev_idx, idx]);
                }
                IndexSlot::Many(vec) => vec.push(idx),
            }
        } else {
            self.by_local
                .insert(String::from(local_name), IndexSlot::One(idx));
        }
    }

    /// Clears and rebuilds the entire local-name index from an iterator of names.
    ///
    /// # Arguments
    ///
    /// - `names`: Sequential iterator yielding each element's `local_name` in vector order.
    fn rebuild<'a, I>(&mut self, names: I)
    where
        I: Iterator<Item = &'a str>,
    {
        self.by_local.clear();
        self.indexed_len = 0;
        for (idx, name) in names.enumerate() {
            self.push(name, idx);
        }
    }

    /// Finds the first item matching `local_name` and `pred`, returning its 0-based index and reference.
    ///
    /// Uses the `BTreeMap` index when `self.indexed_len == slice.len()`, and falls back
    /// to an `O(N)` scan over `slice` if the backing vector was modified directly.
    ///
    /// # Arguments
    ///
    /// - `slice`: Backing slice from `XsdSchema` to search.
    /// - `local_name`: Local name key used for indexed lookup.
    /// - `pred`: Predicate verifying exact match (e.g., namespace + local name).
    ///
    /// # Returns
    ///
    /// Returns `Some((index, &T))` for the first matching entry, or `None` if absent.
    fn find_with_idx<'a, T, F>(
        &self,
        slice: &'a [T],
        local_name: &str,
        pred: F,
    ) -> Option<(usize, &'a T)>
    where
        F: Fn(&T) -> bool,
    {
        // Fast path: index length matches the backing slice, so missing key guarantees absence.
        if self.indexed_len == slice.len() {
            let slot = self.by_local.get(local_name)?;
            return match slot {
                IndexSlot::One(idx) => slice
                    .get(*idx)
                    .filter(|item| pred(item))
                    .map(|item| (*idx, item)),
                IndexSlot::Many(indices) => indices.iter().find_map(|&idx| {
                    slice
                        .get(idx)
                        .filter(|item| pred(item))
                        .map(|item| (idx, item))
                }),
            };
        }
        // Slow fallback path when callers pushed directly to the public Vec without syncing.
        slice.iter().enumerate().find(|(_, item)| pred(item))
    }
}

/// Root parsed XSD + DFDL Schema AST container.
///
/// Aggregates all top-level XSD declarations (elements, groups, complex/simple
/// types), DFDL global format/escape-scheme/variable definitions, per-document
/// default formats, and deferred schema validation diagnostics collected across
/// a root schema document and any included or imported sub-schemas.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070)
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
/// - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XsdSchema {
    /// Target namespace URI declared on `<xs:schema targetNamespace="...">`, if present.
    pub target_namespace: Option<String>,
    /// Global `<dfdl:format>` annotation property store inherited by components in this schema.
    pub global_format: PropertyStore,
    /// Top-level `<xs:element>` declarations available as document roots or `ref` targets.
    pub top_level_elements: Vec<XsdElement>,
    /// Named model groups (`<xs:group name="...">`) paired with their sequence body.
    pub named_groups: Vec<(QName, XsdSequence)>,
    /// Table of named complex type declarations (`<xs:complexType name="...">`).
    pub named_complex_types: Vec<(QName, XsdType)>,
    /// Table of named simple type declarations (`<xs:simpleType name="...">`).
    pub named_simple_types: Vec<XsdNamedSimpleType>,
    /// Table of global named format definitions (`<dfdl:defineFormat name="...">`).
    pub defined_formats: Vec<(QName, PropertyStore)>,
    /// Table of declared DFDL escape schemes (`<dfdl:defineEscapeScheme name="...">`).
    pub defined_escape_schemes: Vec<(QName, PropertyStore)>,
    /// Table of declared DFDL variables (`<dfdl:defineVariable name="...">`).
    pub defined_variables: Vec<DfdlVariableDef>,
    /// Namespace prefixes bound to `http://www.w3.org/2001/XMLSchema` in the schema header.
    pub xsd_prefixes: Vec<String>,
    /// Whether local element declarations are namespace-qualified by default (`elementFormDefault="qualified"`).
    pub element_form_default: bool,
    /// Resolved document-level default `<dfdl:format>` stores keyed by `__doc:...` key or target namespace.
    pub doc_formats: Vec<(Option<String>, PropertyStore)>,
    /// Document key (`__doc:...`) of the root XSD document, isolating root `<dfdl:format>` from imports/includes.
    pub root_doc_key: Option<String>,
    /// Deferred XSD schema-document validation errors collected during parsing.
    pub validation_errors: Vec<String>,
    /// Non-fatal schema definition warnings collected during document parsing.
    pub warnings: Vec<String>,
    /// Duplicate definitions collected across merged schemas: `(local_name, error_message, is_format)`.
    ///
    /// The `is_format` boolean distinguishes format/escape-scheme collisions (`true`) from
    /// element/type/group/variable collisions (`false`).
    pub duplicate_defs: Vec<(String, String, bool)>,
    /// Whether a top-level `<dfdl:format>` annotation has been encountered in this schema document.
    pub has_schema_format: bool,
    /// Secondary local-name index backing `named_groups`.
    named_groups_index: NameIndex,
    /// Secondary local-name index backing `named_complex_types`.
    named_complex_types_index: NameIndex,
    /// Secondary local-name index backing `named_simple_types`.
    named_simple_types_index: NameIndex,
    /// Secondary local-name index backing `defined_formats`.
    defined_formats_index: NameIndex,
    /// Secondary local-name index backing `defined_variables`.
    defined_variables_index: NameIndex,
}

impl Default for XsdSchema {
    /// Creates an empty `XsdSchema` pre-populated with standard `"xs"` and `"xsd"` XSD prefixes.
    fn default() -> Self {
        Self {
            target_namespace: None,
            global_format: PropertyStore::new(),
            top_level_elements: Vec::new(),
            named_groups: Vec::new(),
            named_complex_types: Vec::new(),
            named_simple_types: Vec::new(),
            defined_formats: Vec::new(),
            defined_escape_schemes: Vec::new(),
            defined_variables: Vec::new(),
            // Pre-seed conventional XML Schema prefixes for schemas constructed programmatically.
            xsd_prefixes: alloc::vec![String::from("xs"), String::from("xsd")],
            element_form_default: false,
            doc_formats: Vec::new(),
            root_doc_key: None,
            validation_errors: Vec::new(),
            warnings: Vec::new(),
            duplicate_defs: Vec::new(),
            has_schema_format: false,
            named_groups_index: NameIndex::default(),
            named_complex_types_index: NameIndex::default(),
            named_simple_types_index: NameIndex::default(),
            defined_formats_index: NameIndex::default(),
            defined_variables_index: NameIndex::default(),
        }
    }
}

impl XsdSchema {
    /// Looks up the file-local default `<dfdl:format>` for a schema AST node.
    ///
    /// Strictly scopes lookup by `PropertyMeta::doc_key` when present so schema
    /// files without a top-level `<dfdl:format>` never inherit another document's
    /// format defaults, falling back to `PropertyMeta::target_ns` or
    /// `parent_props` metadata only for synthetic untagged AST nodes.
    ///
    /// # Arguments
    ///
    /// - `local_props`: Property store on the AST node being resolved.
    /// - `parent_props`: Enclosing parent node's property store used only when `local_props`
    ///   carries neither `doc_key` nor `target_ns`.
    ///
    /// # Returns
    ///
    /// Returns `Some(&PropertyStore)` for the matching document format if registered, or `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    pub fn doc_format_for(
        &self,
        local_props: &PropertyStore,
        parent_props: &PropertyStore,
    ) -> Option<&PropertyStore> {
        // Priority 1: strict per-file isolation via `doc_key` prevents cross-file format leakage.
        if let Some(doc_key) = local_props.meta().doc_key.as_deref() {
            return self
                .doc_formats
                .iter()
                .find(|(n, _)| n.as_deref() == Some(doc_key))
                .map(|(_, f)| f);
        }
        // Priority 2: target namespace match for nodes tagged with `target_ns` without `doc_key`.
        if let Some(tns) = local_props.meta().target_ns.as_deref() {
            return self
                .doc_formats
                .iter()
                .find(|(n, _)| n.as_deref().unwrap_or("") == tns)
                .map(|(_, f)| f);
        }
        // Priority 3: synthetic/untagged child nodes inherit origin metadata from their parent.
        let fallback_key = parent_props
            .meta()
            .doc_key
            .as_deref()
            .or(parent_props.meta().target_ns.as_deref())?;
        self.doc_formats
            .iter()
            .find(|(n, _)| n.as_deref().unwrap_or("") == fallback_key)
            .map(|(_, f)| f)
    }

    /// Rebuilds all five secondary local-name lookup indices from the current schema vectors.
    ///
    /// Call this after bulk mutations to the public `Vec` fields to restore `O(log N)`
    /// indexed lookups across groups, complex types, simple types, formats, and variables.
    pub fn rebuild_indices(&mut self) {
        self.named_groups_index
            .rebuild(self.named_groups.iter().map(|(q, _)| q.local_name.as_str()));
        self.named_complex_types_index.rebuild(
            self.named_complex_types
                .iter()
                .map(|(q, _)| q.local_name.as_str()),
        );
        self.named_simple_types_index.rebuild(
            self.named_simple_types
                .iter()
                .map(|st| st.name.local_name.as_str()),
        );
        self.defined_formats_index.rebuild(
            self.defined_formats
                .iter()
                .map(|(q, _)| q.local_name.as_str()),
        );
        self.defined_variables_index.rebuild(
            self.defined_variables
                .iter()
                .map(|v| v.name.local_name.as_str()),
        );
    }

    /// Re-synchronizes `named_groups_index` if `named_groups` was mutated directly.
    ///
    /// Ensures `push_named_group` never assigns an out-of-sync slot index after external pushes.
    fn ensure_groups_synced(&mut self) {
        if self.named_groups_index.indexed_len != self.named_groups.len() {
            self.named_groups_index
                .rebuild(self.named_groups.iter().map(|(q, _)| q.local_name.as_str()));
        }
    }

    /// Re-synchronizes `named_complex_types_index` if `named_complex_types` was mutated directly.
    ///
    /// Ensures `push_named_complex_type` never assigns an out-of-sync slot index after external pushes.
    fn ensure_complex_types_synced(&mut self) {
        if self.named_complex_types_index.indexed_len != self.named_complex_types.len() {
            self.named_complex_types_index.rebuild(
                self.named_complex_types
                    .iter()
                    .map(|(q, _)| q.local_name.as_str()),
            );
        }
    }

    /// Re-synchronizes `named_simple_types_index` if `named_simple_types` was mutated directly.
    ///
    /// Ensures `push_named_simple_type` never assigns an out-of-sync slot index after external pushes.
    fn ensure_simple_types_synced(&mut self) {
        if self.named_simple_types_index.indexed_len != self.named_simple_types.len() {
            self.named_simple_types_index.rebuild(
                self.named_simple_types
                    .iter()
                    .map(|st| st.name.local_name.as_str()),
            );
        }
    }

    /// Re-synchronizes `defined_formats_index` if `defined_formats` was mutated directly.
    ///
    /// Ensures `push_defined_format` never assigns an out-of-sync slot index after external pushes.
    fn ensure_formats_synced(&mut self) {
        if self.defined_formats_index.indexed_len != self.defined_formats.len() {
            self.defined_formats_index.rebuild(
                self.defined_formats
                    .iter()
                    .map(|(q, _)| q.local_name.as_str()),
            );
        }
    }

    /// Re-synchronizes `defined_variables_index` if `defined_variables` was mutated directly.
    ///
    /// Ensures `push_defined_variable` never assigns an out-of-sync slot index after external pushes.
    fn ensure_variables_synced(&mut self) {
        if self.defined_variables_index.indexed_len != self.defined_variables.len() {
            self.defined_variables_index.rebuild(
                self.defined_variables
                    .iter()
                    .map(|v| v.name.local_name.as_str()),
            );
        }
    }

    /// Appends a named model group (`<xs:group>`) and updates `named_groups_index`.
    ///
    /// # Arguments
    ///
    /// - `name`: Qualified name of the group declaration.
    /// - `seq`: Sequence body defining the group's child terms and local properties.
    pub fn push_named_group(&mut self, name: QName, seq: XsdSequence) {
        self.ensure_groups_synced();
        // Record the 0-based index before pushing so index and vector positions match.
        let idx = self.named_groups.len();
        self.named_groups_index.push(&name.local_name, idx);
        self.named_groups.push((name, seq));
    }

    /// Appends a named complex type (`<xs:complexType>`) and updates `named_complex_types_index`.
    ///
    /// # Arguments
    ///
    /// - `name`: Qualified name of the complex type declaration.
    /// - `ty`: Parsed `XsdType` body (typically `InlineSequence`, `InlineChoice`, or `EmptyComplex`).
    pub fn push_named_complex_type(&mut self, name: QName, ty: XsdType) {
        self.ensure_complex_types_synced();
        // Record the 0-based index before pushing so index and vector positions match.
        let idx = self.named_complex_types.len();
        self.named_complex_types_index.push(&name.local_name, idx);
        self.named_complex_types.push((name, ty));
    }

    /// Appends a named simple type (`<xs:simpleType>`) and updates `named_simple_types_index`.
    ///
    /// # Arguments
    ///
    /// - `st`: Parsed `XsdNamedSimpleType` definition with local and effective properties.
    pub fn push_named_simple_type(&mut self, st: XsdNamedSimpleType) {
        self.ensure_simple_types_synced();
        // Record the 0-based index before pushing so index and vector positions match.
        let idx = self.named_simple_types.len();
        self.named_simple_types_index.push(&st.name.local_name, idx);
        self.named_simple_types.push(st);
    }

    /// Appends a global named format (`<dfdl:defineFormat>`) and updates `defined_formats_index`.
    ///
    /// # Arguments
    ///
    /// - `name`: Qualified name of the `<dfdl:defineFormat>` declaration.
    /// - `store`: Format properties declared inside the format block.
    pub fn push_defined_format(&mut self, name: QName, store: PropertyStore) {
        self.ensure_formats_synced();
        // Record the 0-based index before pushing so index and vector positions match.
        let idx = self.defined_formats.len();
        self.defined_formats_index.push(&name.local_name, idx);
        self.defined_formats.push((name, store));
    }

    /// Appends a variable definition (`<dfdl:defineVariable>`) and updates `defined_variables_index`.
    ///
    /// # Arguments
    ///
    /// - `var`: Parsed `DfdlVariableDef` entry to register in the schema.
    pub fn push_defined_variable(&mut self, var: DfdlVariableDef) {
        self.ensure_variables_synced();
        // Record the 0-based index before pushing so index and vector positions match.
        let idx = self.defined_variables.len();
        self.defined_variables_index.push(&var.name.local_name, idx);
        self.defined_variables.push(var);
    }

    /// Looks up a named model group by unqualified `local` name.
    ///
    /// # Arguments
    ///
    /// - `local`: Unqualified local name of the `<xs:group>`.
    ///
    /// # Returns
    ///
    /// Returns the first matching `(QName, XsdSequence)` pair, or `None` if not found.
    pub fn find_named_group_by_local(&self, local: &str) -> Option<&(QName, XsdSequence)> {
        self.named_groups_index
            .find_with_idx(&self.named_groups, local, |(q, _)| q.local_name == local)
            .map(|(_, item)| item)
    }

    /// Looks up a named complex type by unqualified `local` name.
    ///
    /// # Arguments
    ///
    /// - `local`: Unqualified local name of the `<xs:complexType>`.
    ///
    /// # Returns
    ///
    /// Returns the first matching `(QName, XsdType)` pair, or `None` if not found.
    pub fn find_named_complex_type_by_local(&self, local: &str) -> Option<&(QName, XsdType)> {
        self.named_complex_types_index
            .find_with_idx(&self.named_complex_types, local, |(q, _)| {
                q.local_name == local
            })
            .map(|(_, item)| item)
    }

    /// Looks up a named complex type matching optional namespace URI `ns` and `local` name.
    ///
    /// When `ns` is `Some(target_ns)`, checks for an exact namespace match first and
    /// falls back only to no-namespace (`None`) chameleon definitions — never to a
    /// type declared in a different explicit namespace. When `ns` is `None`, delegates
    /// to `find_named_complex_type_by_local`.
    ///
    /// # Arguments
    ///
    /// - `ns`: Optional target namespace URI of the reference.
    /// - `local`: Unqualified local name of the `<xs:complexType>`.
    ///
    /// # Returns
    ///
    /// Returns `Some(&(QName, XsdType))` if a compatible definition exists, or `None`.
    pub fn find_named_complex_type(
        &self,
        ns: Option<&str>,
        local: &str,
    ) -> Option<&(QName, XsdType)> {
        if let Some(target_ns) = ns {
            // Prefer exact namespace match before considering no-namespace chameleon includes.
            if let Some((_, found)) = self.named_complex_types_index.find_with_idx(
                &self.named_complex_types,
                local,
                |(q, _)| q.namespace.as_deref() == Some(target_ns) && q.local_name == local,
            ) {
                return Some(found);
            }
            return self
                .named_complex_types_index
                .find_with_idx(&self.named_complex_types, local, |(q, _)| {
                    q.namespace.is_none() && q.local_name == local
                })
                .map(|(_, item)| item);
        }
        self.find_named_complex_type_by_local(local)
    }

    /// Looks up a named simple type by unqualified `local` name.
    ///
    /// # Arguments
    ///
    /// - `local`: Unqualified local name of the `<xs:simpleType>`.
    ///
    /// # Returns
    ///
    /// Returns the first matching `XsdNamedSimpleType`, or `None` if not found.
    pub fn find_named_simple_type_by_local(&self, local: &str) -> Option<&XsdNamedSimpleType> {
        self.named_simple_types_index
            .find_with_idx(&self.named_simple_types, local, |st| {
                st.name.local_name == local
            })
            .map(|(_, item)| item)
    }

    /// Looks up a named simple type matching optional namespace URI `ns` and `local` name.
    ///
    /// When `ns` is `Some(target_ns)`, checks for an exact namespace match first and
    /// falls back only to no-namespace (`None`) chameleon definitions — never to a
    /// type declared in a different explicit namespace. When `ns` is `None`, delegates
    /// to `find_named_simple_type_by_local`.
    ///
    /// # Arguments
    ///
    /// - `ns`: Optional target namespace URI of the reference.
    /// - `local`: Unqualified local name of the `<xs:simpleType>`.
    ///
    /// # Returns
    ///
    /// Returns `Some(&XsdNamedSimpleType)` if a compatible definition exists, or `None`.
    pub fn find_named_simple_type(
        &self,
        ns: Option<&str>,
        local: &str,
    ) -> Option<&XsdNamedSimpleType> {
        if let Some(target_ns) = ns {
            // Prefer exact namespace match before considering no-namespace chameleon includes.
            if let Some((_, found)) =
                self.named_simple_types_index
                    .find_with_idx(&self.named_simple_types, local, |st| {
                        st.name.namespace.as_deref() == Some(target_ns)
                            && st.name.local_name == local
                    })
            {
                return Some(found);
            }
            return self
                .named_simple_types_index
                .find_with_idx(&self.named_simple_types, local, |st| {
                    st.name.namespace.is_none() && st.name.local_name == local
                })
                .map(|(_, item)| item);
        }
        self.find_named_simple_type_by_local(local)
    }

    /// Looks up a named simple type matching a parsed `QName` via `QName::matches`.
    ///
    /// `QName::matches` requires identical `local_name` and treats `None` namespace on
    /// either side as a wildcard match while enforcing equality when both specify a namespace.
    ///
    /// # Arguments
    ///
    /// - `qname`: Parsed `QName` to match against registered simple types.
    ///
    /// # Returns
    ///
    /// Returns `Some(&XsdNamedSimpleType)` for the first matching declaration, or `None`.
    pub fn find_named_simple_type_qname(&self, qname: &QName) -> Option<&XsdNamedSimpleType> {
        self.named_simple_types_index
            .find_with_idx(&self.named_simple_types, &qname.local_name, |st| {
                st.name.matches(qname)
            })
            .map(|(_, item)| item)
    }

    /// Merges another parsed schema into this schema (for `<xs:include>` and `<xs:import>`).
    ///
    /// Delegates to `merge_collecting_conflicts` and fails fast with the first
    /// `SchemaDefinition` error if any duplicate definitions were recorded.
    ///
    /// # Arguments
    ///
    /// - `other`: Secondary parsed `XsdSchema` whose declarations and diagnostics are merged into `self`.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if all definitions merged cleanly, or `Err(DFDLError)` with
    /// `DFDLErrorKind::SchemaDefinition` for the first recorded duplicate conflict.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when `other` (or accumulated state) introduces
    /// conflicting duplicate formats, escape schemes, elements, groups, types, or variables.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    pub fn merge(&mut self, other: Self) -> DFDLResult<()> {
        self.merge_collecting_conflicts(other);
        if let Some((_, msg, _)) = self.duplicate_defs.first() {
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, msg));
        }
        Ok(())
    }

    /// Merges another parsed schema into `self` while accumulating all duplicate-definition conflicts.
    ///
    /// Unlike `merge`, this method never aborts on the first collision; it appends all
    /// conflicting definitions into `self.duplicate_defs` so higher-level callers can
    /// filter or report every schema conflict together. Handles:
    /// - Merging `validation_errors`, `warnings`, `duplicate_defs`, and distinct `doc_formats`.
    /// - Deduplicating identical declarations included multiple times from the same `doc_key`.
    /// - Replacing `<xs:element ref="...">` placeholders when the concrete declaration is merged.
    /// - Propagating `other.global_format` defaults into `other.named_simple_types`' `effective_props`.
    ///
    /// # Arguments
    ///
    /// - `other`: Secondary parsed `XsdSchema` to consume and merge into `self`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    pub fn merge_collecting_conflicts(&mut self, other: Self) {
        // Carry over deferred parse diagnostics and prior conflicts from `other`.
        self.validation_errors.extend(other.validation_errors);
        self.warnings.extend(other.warnings);
        self.duplicate_defs.extend(other.duplicate_defs);

        // Preserve first-seen document-level `<dfdl:format>` per `doc_key`/namespace key.
        for (ns, fmt) in other.doc_formats {
            if !self.doc_formats.iter().any(|(n, _)| n == &ns) {
                self.doc_formats.push((ns, fmt));
            }
        }

        // Synchronize indices before probing for duplicates in case public Vecs were mutated directly.
        self.rebuild_indices();

        // Merge `<dfdl:defineFormat>` definitions; any duplicate QName is a format conflict.
        for (fmt_name, fmt_store) in other.defined_formats {
            if self
                .defined_formats_index
                .find_with_idx(&self.defined_formats, &fmt_name.local_name, |(n, _)| {
                    n == &fmt_name
                })
                .is_some()
            {
                let msg = alloc::format!(
                    "Schema Definition Error: More than one definition for {}",
                    fmt_name.local_name
                );
                self.duplicate_defs
                    .push((fmt_name.local_name.clone(), msg, true));
            } else {
                self.push_defined_format(fmt_name, fmt_store);
            }
        }

        // Merge `<dfdl:defineEscapeScheme>` definitions; duplicate QNames are marked as format conflicts.
        for (es_name, es_store) in other.defined_escape_schemes {
            if self
                .defined_escape_schemes
                .iter()
                .any(|(n, _)| n == &es_name)
            {
                let msg = alloc::format!(
                    "Schema Definition Error: More than one definition for escapeScheme {}",
                    es_name.local_name
                );
                self.duplicate_defs
                    .push((es_name.local_name.clone(), msg, true));
            } else {
                self.defined_escape_schemes.push((es_name, es_store));
            }
        }

        // Helper checking whether two property stores originate from the same parsed XML document
        // (matching `Some(doc_key)`), allowing diamond `<xs:include>` of identical definitions.
        let same_doc = |a: &PropertyStore, b: &PropertyStore| -> bool {
            match (a.meta().doc_key.as_deref(), b.meta().doc_key.as_deref()) {
                (Some(ka), Some(kb)) => ka == kb,
                _ => false,
            }
        };

        // Merge top-level `<xs:element>` declarations, handling `ref` placeholders and same-doc idempotence.
        for elem in other.top_level_elements {
            let is_ref = elem.properties.meta().element_ref.is_some()
                || elem.properties.get_property("ref").is_some();
            if let Some(existing_idx) = self
                .top_level_elements
                .iter()
                .position(|e| e.name == elem.name)
            {
                let existing_elem = self.top_level_elements.get(existing_idx);
                let existing_is_ref = existing_elem
                    .map(|e| {
                        e.properties.meta().element_ref.is_some()
                            || e.properties.get_property("ref").is_some()
                    })
                    .unwrap_or(false);
                // Identical declarations from the exact same `doc_key` represent repeated include paths.
                let is_same_doc_identical = existing_elem
                    .is_some_and(|e| e == &elem && same_doc(&e.properties, &elem.properties));
                // Report conflict only when two concrete (non-ref) distinct declarations collide.
                if !is_ref && !existing_is_ref && !is_same_doc_identical {
                    let msg = alloc::format!(
                        "Schema Definition Error: More than one definition for name: {}",
                        elem.name.local_name
                    );
                    self.duplicate_defs
                        .push((elem.name.local_name.clone(), msg, false));
                }
                // Upgrade an earlier element `ref` placeholder once its concrete declaration arrives.
                if existing_is_ref && !is_ref {
                    if let Some(slot) = self.top_level_elements.get_mut(existing_idx) {
                        *slot = elem;
                    }
                }
            } else {
                self.top_level_elements.push(elem);
            }
        }

        // Merge `<xs:group name="...">` model groups, tolerating identical same-document repeats.
        for (gname, seq) in other.named_groups {
            if let Some((_, existing)) = self.named_groups_index.find_with_idx(
                &self.named_groups,
                &gname.local_name,
                |(n, _)| n == &gname,
            ) {
                if !(existing.1 == seq && same_doc(&existing.1.properties, &seq.properties)) {
                    let msg = alloc::format!(
                        "Schema Definition Error: More than one definition for name: {}",
                        gname.local_name
                    );
                    self.duplicate_defs
                        .push((gname.local_name.clone(), msg, false));
                }
            } else {
                self.push_named_group(gname, seq);
            }
        }

        // Merge `<xs:complexType name="...">` definitions, checking inline model-group equality and `doc_key`.
        for (ctname, ct) in other.named_complex_types {
            if let Some((_, existing)) = self.named_complex_types_index.find_with_idx(
                &self.named_complex_types,
                &ctname.local_name,
                |(n, _)| n == &ctname,
            ) {
                /// Extracts the local `PropertyStore` from inline complex-type variants for `doc_key` comparison.
                ///
                /// # Arguments
                ///
                /// - `t`: Complex-type AST body to inspect.
                ///
                /// # Returns
                ///
                /// Returns `Some(&PropertyStore)` for `InlineSequence` / `InlineChoice`, or `None` otherwise.
                fn props_of(t: &XsdType) -> Option<&PropertyStore> {
                    match t {
                        XsdType::InlineSequence(s) => Some(&s.properties),
                        XsdType::InlineChoice(c) => Some(&c.properties),
                        _ => None,
                    }
                }
                // Only treat identical inline types from the same `doc_key` as idempotent includes.
                let is_same_doc_identical = existing.1 == ct
                    && matches!(
                        (props_of(&existing.1), props_of(&ct)),
                        (Some(pa), Some(pb)) if same_doc(pa, pb)
                    );
                if !is_same_doc_identical {
                    let msg = alloc::format!(
                        "Schema Definition Error: More than one definition for name: {}",
                        ctname.local_name
                    );
                    self.duplicate_defs
                        .push((ctname.local_name.clone(), msg, false));
                }
            } else {
                self.push_named_complex_type(ctname, ct);
            }
        }

        // Merge `<xs:simpleType name="...">` definitions and inherit `other.global_format` into `effective_props`.
        for other_st in other.named_simple_types {
            let mut eff_props = other_st.effective_props;
            // Fill only missing properties from `other.global_format` so explicit simpleType bindings win.
            for binding in other.global_format.bindings() {
                if eff_props.get_property(&binding.key).is_none() {
                    let _ = eff_props.set_property(&binding.key, &binding.value);
                }
            }
            if let Some((_, existing)) = self.named_simple_types_index.find_with_idx(
                &self.named_simple_types,
                &other_st.name.local_name,
                |st| st.name == other_st.name,
            ) {
                // Compare syntactic `local_props` (not `effective_props`) alongside `doc_key` for deduplication.
                if !(existing.xsd_type == other_st.xsd_type
                    && existing.local_props == other_st.local_props
                    && same_doc(&existing.local_props, &other_st.local_props))
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: More than one definition for name: {}",
                        other_st.name.local_name
                    );
                    self.duplicate_defs
                        .push((other_st.name.local_name.clone(), msg, false));
                }
            } else {
                self.push_named_simple_type(XsdNamedSimpleType {
                    name: other_st.name,
                    xsd_type: other_st.xsd_type,
                    local_props: other_st.local_props,
                    effective_props: eff_props,
                });
            }
        }

        // Merge `<dfdl:defineVariable>` declarations; any matching `(namespace, local_name)` is a conflict.
        for var in other.defined_variables {
            if self
                .defined_variables_index
                .find_with_idx(&self.defined_variables, &var.name.local_name, |v| {
                    v.name.namespace == var.name.namespace
                        && v.name.local_name == var.name.local_name
                })
                .is_some()
            {
                let msg = alloc::format!(
                    "Schema Definition Error: More than one definition for variable {}",
                    var.name.local_name
                );
                self.duplicate_defs
                    .push((var.name.local_name.clone(), msg, false));
            } else {
                self.push_defined_variable(var);
            }
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;

    /// Verifies `XsdSchema::merge` succeeds when merging disjoint formats, escape schemes,
    /// variables, and when upgrading an element `ref` placeholder with a concrete declaration.
    #[test]
    fn test_xsd_schema_merge_success() {
        // Arrange: two schemas with disjoint formats, escape scheme, variables, and a ref/concrete pair.
        let mut s1 = XsdSchema::default();
        let mut s2 = XsdSchema::default();

        let mut fmt1 = PropertyStore::new();
        fmt1.set_property("initiator", "[").unwrap();
        s1.defined_formats.push((QName::local("fmt1"), fmt1));

        let mut fmt2 = PropertyStore::new();
        fmt2.set_property("terminator", "]").unwrap();
        s2.defined_formats.push((QName::local("fmt2"), fmt2));

        let mut es = PropertyStore::new();
        es.set_property("escapeCharacter", "/").unwrap();
        s2.defined_escape_schemes.push((QName::local("es1"), es));

        s1.defined_variables.push(DfdlVariableDef {
            name: QName::local("v1"),
            var_type: DfdlSimpleType::String,
            default_value: None,
            direction: dfdl_core::expr::variables::VariableDirection::Both,
            external: false,
            namespaces: Vec::new(),
        });

        s2.defined_variables.push(DfdlVariableDef {
            name: QName::local("v2"),
            var_type: DfdlSimpleType::Int,
            default_value: Some("42".into()),
            direction: dfdl_core::expr::variables::VariableDirection::Both,
            external: false,
            namespaces: Vec::new(),
        });

        // Arrange: `s1` holds an element_ref placeholder that `s2`'s concrete declaration should replace.
        let mut ref_props = PropertyStore::new();
        ref_props.meta_mut().element_ref = Some(String::from("true"));
        s1.top_level_elements.push(XsdElement {
            name: QName::local("refElem"),
            elem_type: XsdType::Simple(DfdlSimpleType::String),
            type_name: None,
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
            fixed_value: None,
            properties: ref_props,
        });

        s2.top_level_elements.push(XsdElement {
            name: QName::local("refElem"),
            elem_type: XsdType::Simple(DfdlSimpleType::Int),
            type_name: None,
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
            fixed_value: None,
            properties: PropertyStore::new(),
        });

        // Act & Assert: merge succeeds and reflects combined definitions plus the upgraded element type.
        assert!(s1.merge(s2).is_ok());
        assert_eq!(s1.defined_formats.len(), 2);
        assert_eq!(s1.defined_escape_schemes.len(), 1);
        let v2 = s1
            .defined_variables
            .iter()
            .find(|v| v.name.local_name == "v2")
            .unwrap();
        assert_eq!(v2.var_type, DfdlSimpleType::Int);
        assert_eq!(v2.default_value.as_deref(), Some("42"));
        let elem = s1
            .top_level_elements
            .iter()
            .find(|e| e.name.local_name == "refElem")
            .unwrap();
        assert_eq!(elem.elem_type, XsdType::Simple(DfdlSimpleType::Int));
    }

    /// Verifies `XsdSchema::merge` conflict detection for duplicate groups, complex types,
    /// simple types, and elements, plus valid `global_format` propagation on non-conflicting merges.
    #[test]
    fn test_xsd_schema_merge_conflicts() {
        // Case 1: duplicate conflicting named group across merged schemas.
        let mut s1 = XsdSchema::default();
        let mut s2 = XsdSchema::default();
        let qn_grp = QName::local("grp");
        s1.named_groups.push((
            qn_grp.clone(),
            XsdSequence {
                members: alloc::vec![XsdTerm::GroupRef(QName::local("m1"), PropertyStore::new())],
                properties: PropertyStore::new(),
            },
        ));
        s2.named_groups.push((
            qn_grp,
            XsdSequence {
                members: alloc::vec![XsdTerm::GroupRef(QName::local("m2"), PropertyStore::new())],
                properties: PropertyStore::new(),
            },
        ));
        assert!(s1.merge(s2).is_err());

        // Case 2: duplicate conflicting named complex type across merged schemas.
        let mut s3 = XsdSchema::default();
        let mut s4 = XsdSchema::default();
        let qn_ct = QName::local("ct");
        s3.named_complex_types
            .push((qn_ct.clone(), XsdType::Simple(DfdlSimpleType::Int)));
        s4.named_complex_types
            .push((qn_ct, XsdType::Simple(DfdlSimpleType::String)));
        assert!(s3.merge(s4).is_err());

        // Case 3: duplicate conflicting named simple type across merged schemas.
        let mut s5 = XsdSchema::default();
        let mut s6 = XsdSchema::default();
        let qn_st = QName::local("st");
        s5.named_simple_types.push(XsdNamedSimpleType {
            name: qn_st.clone(),
            xsd_type: XsdType::Simple(DfdlSimpleType::Int),
            local_props: PropertyStore::new(),
            effective_props: PropertyStore::new(),
        });
        s6.named_simple_types.push(XsdNamedSimpleType {
            name: qn_st,
            xsd_type: XsdType::Simple(DfdlSimpleType::String),
            local_props: PropertyStore::new(),
            effective_props: PropertyStore::new(),
        });
        assert!(s5.merge(s6).is_err());

        // Case 4: duplicate conflicting top-level element across merged schemas.
        let mut s7 = XsdSchema::default();
        let mut s8 = XsdSchema::default();
        let qn_el = QName::local("elem");
        s7.top_level_elements.push(XsdElement {
            name: qn_el.clone(),
            elem_type: XsdType::Simple(DfdlSimpleType::Int),
            type_name: None,
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
            fixed_value: None,
            properties: PropertyStore::new(),
        });
        s8.top_level_elements.push(XsdElement {
            name: qn_el,
            elem_type: XsdType::Simple(DfdlSimpleType::String),
            type_name: None,
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
            fixed_value: None,
            properties: PropertyStore::new(),
        });
        assert!(s7.merge(s8).is_err());

        // Case 5: non-conflicting merge propagates `global_format` defaults into new simple type.
        let mut s_base = XsdSchema::default();
        let mut s_new = XsdSchema::default();
        s_new
            .global_format
            .set_property("byteOrder", "bigEndian")
            .unwrap();
        s_new
            .named_complex_types
            .push((QName::local("newCt"), XsdType::Simple(DfdlSimpleType::Int)));
        s_new.named_simple_types.push(XsdNamedSimpleType {
            name: QName::local("newSt"),
            xsd_type: XsdType::Simple(DfdlSimpleType::String),
            local_props: PropertyStore::new(),
            effective_props: PropertyStore::new(),
        });
        s_new.defined_variables.push(DfdlVariableDef {
            name: QName::local("newVar"),
            var_type: DfdlSimpleType::Int,
            default_value: Some("42".into()),
            direction: dfdl_core::expr::variables::VariableDirection::Both,
            external: false,
            namespaces: Vec::new(),
        });

        assert!(s_base.merge(s_new).is_ok());
        assert_eq!(s_base.named_complex_types.len(), 1);
        assert_eq!(s_base.named_simple_types.len(), 1);
        assert_eq!(
            s_base.named_simple_types[0]
                .effective_props
                .get_property("byteOrder"),
            Some("bigEndian")
        );
        assert_eq!(s_base.defined_variables.len(), 1);
    }

    /// Verifies `XsdArena` linear allocation, `TermId` formatting, bounds-checked lookups,
    /// mutable retrieval, and ordered iteration (`RUST-SCH-03`).
    #[test]
    fn test_xsd_arena_allocation_and_indexing() {
        // Arrange: create an empty pre-sized arena and verify initial empty invariants.
        let mut arena = XsdArena::with_capacity(4);
        assert!(arena.is_empty());
        assert_eq!(arena.len(), 0);

        let elem_term = XsdTerm::Element(XsdElement {
            name: QName::local("root"),
            elem_type: XsdType::Simple(DfdlSimpleType::String),
            type_name: None,
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
            fixed_value: None,
            properties: PropertyStore::new(),
        });
        let seq_term = XsdTerm::Sequence(XsdSequence {
            members: Vec::new(),
            properties: PropertyStore::new(),
        });

        // Act: allocate two distinct term kinds sequentially.
        let id0 = arena.alloc(elem_term);
        let id1 = arena.alloc(seq_term);

        // Assert: sequential 0-based TermIds, exact length, and bounds-safe shared lookups.
        assert_eq!(id0, TermId(0));
        assert_eq!(id1, TermId(1));
        assert_eq!(arena.len(), 2);
        assert!(!arena.is_empty());

        assert!(matches!(arena.get(id0), Some(XsdTerm::Element(_))));
        assert!(matches!(arena.get(id1), Some(XsdTerm::Sequence(_))));
        assert!(arena.get(TermId(99)).is_none());

        assert_eq!(alloc::format!("{}", id0), "Term#0");

        // Assert: mutable lookup succeeds for valid TermId.
        assert!(arena.get_mut(id0).is_some());

        // Assert: iteration yields all terms in allocation order with matching TermIds.
        let terms: Vec<(TermId, &XsdTerm)> = arena.iter().collect();
        assert_eq!(terms.len(), 2);
        assert_eq!(terms[0].0, TermId(0));
        assert_eq!(terms[1].0, TermId(1));
    }

    /// Verifies `XsdSchema::merge_collecting_conflicts` accumulates all collisions across
    /// formats, elements, escape schemes, and variables with accurate `is_format` flags.
    #[test]
    fn test_xsd_schema_merge_collecting_conflicts() {
        // Arrange: colliding `<dfdl:defineFormat>` and `<xs:element>` across two schemas.
        let mut s1 = XsdSchema::default();
        let mut s2 = XsdSchema::default();

        let mut fmt1 = PropertyStore::new();
        fmt1.set_property("separator", "|").unwrap();
        s1.defined_formats
            .push((QName::local("pipes"), fmt1.clone()));
        s2.defined_formats.push((QName::local("pipes"), fmt1));

        s1.top_level_elements.push(XsdElement {
            name: QName::local("vagueElem"),
            elem_type: XsdType::Simple(DfdlSimpleType::Int),
            type_name: None,
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
            fixed_value: None,
            properties: PropertyStore::new(),
        });
        s2.top_level_elements.push(XsdElement {
            name: QName::local("vagueElem"),
            elem_type: XsdType::Simple(DfdlSimpleType::String),
            type_name: None,
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
            fixed_value: None,
            properties: PropertyStore::new(),
        });

        // Act & Assert: both conflicts are collected with `is_format == true` only for the format.
        s1.merge_collecting_conflicts(s2);
        assert_eq!(s1.duplicate_defs.len(), 2);
        assert!(s1
            .duplicate_defs
            .iter()
            .any(|(n, _, is_fmt)| n == "pipes" && *is_fmt));
        assert!(s1
            .duplicate_defs
            .iter()
            .any(|(n, _, is_fmt)| n == "vagueElem" && !*is_fmt));

        // Arrange & Act & Assert: duplicate escapeScheme (`is_format == true`) and variable (`is_format == false`).
        let mut d1 = XsdSchema::default();
        let mut d2 = XsdSchema::default();
        d1.defined_escape_schemes
            .push((QName::local("esDup"), PropertyStore::new()));
        d2.defined_escape_schemes
            .push((QName::local("esDup"), PropertyStore::new()));
        d1.defined_variables.push(DfdlVariableDef {
            name: QName::local("varDup"),
            var_type: DfdlSimpleType::String,
            default_value: None,
            direction: dfdl_core::expr::variables::VariableDirection::Both,
            external: false,
            namespaces: Vec::new(),
        });
        d2.defined_variables.push(DfdlVariableDef {
            name: QName::local("varDup"),
            var_type: DfdlSimpleType::String,
            default_value: None,
            direction: dfdl_core::expr::variables::VariableDirection::Both,
            external: false,
            namespaces: Vec::new(),
        });
        d1.merge_collecting_conflicts(d2);
        assert!(d1
            .duplicate_defs
            .iter()
            .any(|(n, _, is_fmt)| n == "esDup" && *is_fmt));
        assert!(d1
            .duplicate_defs
            .iter()
            .any(|(n, _, is_fmt)| n == "varDup" && !*is_fmt));
    }
}
