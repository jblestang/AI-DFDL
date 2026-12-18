//! Integration and conformance test modules for `dfdl-tests`.
//!
//! Organizes the crate's `#[cfg(test)]` test suite into thematic submodules
//! spanning foundational unit/kernel checks, normative OGF DFDL 1.0 clause tests,
//! Apache Daffodil TDML conformance suites, and real-world `DFDLSchemas` corpora.
//!
//! # Module Layout
//!
//! - `conformance_clusters`: Targeted Apache Daffodil TDML cluster and
//!   regression tests covering Categories 1–5, expressions, groups, and lengths.
//! - `dfdl_schemas`: External real-world `DFDLSchemas` TDML suites (binary
//!   protocols, image formats, CSV, syslog) and arbitrary-precision integer tests.
//! - `ogf_dfdl10_conformance`: Self-contained OGF DFDL 1.0 normative clause
//!   tests independent of Apache Daffodil TDML fixtures.
//! - `sections_a_to_r`: Workspace foundation, XML reader, bitstream, infoset,
//!   schema compiler, and parser/unparser kernel tests (`§§A–R`).
//! - `tdml_core`: Core TDML runner tests and full official Apache Daffodil TDML
//!   suite executions.
//! - `tdml_features`: Feature-focused TDML conformance regressions (framing,
//!   delimiters, bit/byte order, and external variables).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Conformance).
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (TDML test framework).

/// Grouped conformance cluster and regression tests across categories 1–5.
mod conformance_clusters;
/// Real-world `DFDLSchemas` TDML suites and >64-bit integer conformance tests.
mod dfdl_schemas;
/// Independent OGF DFDL 1.0 normative specification clause tests.
mod ogf_dfdl10_conformance;
/// Foundational workspace, bitstream, XML, compiler, and kernel test sections (`§§A–R`).
mod sections_a_to_r;
/// Core TDML runner validation and official Apache Daffodil TDML test suites.
mod tdml_core;
/// Feature-focused TDML tests for framing, delimiters, bit packing, and variables.
mod tdml_features;
