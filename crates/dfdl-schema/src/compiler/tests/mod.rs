//! Unit and integration test harness for the `dfdl-schema` compiler pipeline.
//!
//! # Architecture Role
//!
//! This module organizes the compiler test suite under `crate::compiler` and
//! exposes a shared prelude of compiler internals (`elements`, `lower`,
//! `schema_doc`), `alloc` string utilities, expression types (`VariableMap`,
//! `PropertyStore`), infoset value types (`DfdlSimpleType`, `DfdlValue`), and
//! schema IR types (`dfdl_hir::ir::*`) to every test submodule via
//! `super::*`.
//!
//! # Suite Organization
//!
//! Tests are partitioned by compilation concern and conformance wave:
//! - Foundational parsing, type resolution, and property scoping (`basics_and_types`).
//! - Element rules, occurrence counting, variables, and SDE diagnostics (`elements_and_validation`).
//! - XSD facets, `schemaLocation` resolution, chameleon includes, and `dfdlx:repType` (`facets_and_chameleon`).
//! - HIR lowering, discriminators, and bit-packed runtime verification (`lowering_and_discriminators`).
//! - Wave S1–S4 specification conformance suites (`wave_s1_conformance` through `wave_s4_conformance`).
//!
//! # Key Invariants
//!
//! - Every submodule imports only its explicit test dependencies plus this
//!   module's `pub(super)` re-exports, keeping compiler-internal APIs scoped to
//!   the test tree without widening crate visibility.
//! - Invalid DFDL/XSD constructs are expected to fail deterministically with
//!   `DFDLErrorKind::SchemaDefinition` rather than panicking during parsing or lowering.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema and XML Schema 1.0 subset)
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Syntax of DFDL annotations)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL properties, scoping, and Schema Definition Errors)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Format annotations and scoping)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (XSD structures)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (XSD simple types and facets)

// Re-export parent compiler entry points (`SchemaCompiler`, tunables, helpers) for all submodules.
pub(super) use super::*;
// Re-export element, simpleType, complexType, and facet helpers for direct unit tests.
pub(super) use super::elements::*;
// Re-export HIR lowering helpers and internal lowering validation routines.
pub(super) use super::lower::*;
// Re-export streaming schema document parsing and `schemaLocation` resolution helpers.
pub(super) use super::schema_doc::*;
// Re-export `alloc::string::String` for `no_std` + `alloc` test schema construction and formatting.
pub(super) use alloc::string::String;
// Re-export expression variable storage for evaluating default values and variable bindings.
pub(super) use dfdl_core::expr::variables::VariableMap;
// Re-export `PropertyStore` for testing resolved DFDL property lookups across scopes.
pub(super) use dfdl_hir::properties::PropertyStore;
// Re-export infoset primitive types (`DfdlSimpleType`, `DfdlValue`) for default/expression assertions.
pub(super) use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
// Re-export compiled HIR/IR term, element, sequence, and choice types inspected by lowering tests.
pub(super) use dfdl_hir::ir::*;

/// Foundational schema parsing, XSD subset validation, expression defaults, and representation property tests.
mod basics_and_types;
/// Element validation, escape schemes, `occursCountKind`, hidden groups, choices, and variable scoping tests.
mod elements_and_validation;
/// XSD simple-type facet checks, RFC 3986 `schemaLocation` normalization, annotations, and `dfdlx:repType` tests.
mod facets_and_chameleon;
/// Chameleon includes, HIR/IR lowering coverage, scoping isolation, and bit-packed discriminator tests.
mod lowering_and_discriminators;
/// Wave 2 audit regression tests (`AUD-04` and `AUD-08`).
mod wave2_conformance;
/// Wave S1 conformance tests: excluded XSD constructs, `fixed`/complex defaults, QNames, and annotation boundaries.
mod wave_s1_conformance;
/// Wave S2 conformance tests: imports/chameleon includes, recursion/cycles, format non-leakage, and variable distinctness.
mod wave_s2_conformance;
/// Wave S3 conformance tests: expression/variable cycles, prefix lengths, inherited applicability, and facet/subset rules.
mod wave_s3_conformance;
/// Wave S4 conformance tests: structural/`xs:NCName` checks, `CachingResolver` keying, delimiter rules, and deduplication.
mod wave_s4_conformance;
