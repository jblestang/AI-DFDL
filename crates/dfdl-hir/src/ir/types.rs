//! Pure High-Level Intermediate Representation (HIR) node and graph-parts types.
//!
//! Leaf module extracted from `ir::schema` so `ir::path_match` and `ir::validation` can share
//! core HIR node definitions without depending back on `CompiledSchema` methods (breaking the
//! `ir::path_match <-> ir::schema <-> ir::validation` SCC cycle).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Component Model)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Variables)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Occurrence Bounds)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)

// Required for `Arc`, `String`, and `Vec` under `#![no_std]`.
extern crate alloc;
use alloc::sync::Arc;
use alloc::vec::Vec;

// Interned, fully scoped DFDL format properties attached to each term.
use super::properties::ResolvedProperties;
// Primitive XSD/DFDL scalar types and typed infoset values for defaults.
use dfdl_infoset::value::{DfdlSimpleType, DfdlValue};
// Dense 0-based schema graph node identifier shared across HIR and SIR.
use dfdl_sir::common::NodeId;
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

/// Crate-internal bundle of raw fields used by [`SchemaBuilder`](crate::builder::SchemaBuilder)
/// when finalizing an immutable [`CompiledSchema`](super::schema::CompiledSchema) or dismantling
/// one for SIR lowering.
pub(crate) struct CompiledSchemaParts {
    /// Root entry element `NodeId` in `terms`.
    pub root_element_id: NodeId,
    /// Flat arena of all compiled `CompiledTerm` nodes.
    pub terms: Vec<CompiledTerm>,
    /// Schema variable definitions and initial default expressions (§7).
    pub variable_map: dfdl_core::expr::variables::VariableMap,
    /// Schema-level runtime execution tunables shared with `SemanticSchema`.
    pub tunables: dfdl_sir::semantic::RuntimeTunables,
    /// Accumulated Schema Definition Warnings emitted during schema construction.
    pub warnings: Vec<alloc::string::String>,
    /// Optional source file name or diagnostic identifier for this schema.
    pub source_name: Option<alloc::string::String>,
}
