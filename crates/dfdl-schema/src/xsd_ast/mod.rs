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
use alloc::string::String;
use alloc::vec::Vec;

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

mod arena;
mod index;
mod merge;

pub use self::arena::{TermId, XsdArena};
use self::index::NameIndex;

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
