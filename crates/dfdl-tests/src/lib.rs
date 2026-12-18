//! `dfdl-tests`: Conformance and integration test suite for the DFDL engine.
//!
//! This crate provides the TDML (Test Data Markup Language) test runner and
//! executes conformance, regression, and integration tests against `dfdl-core`
//! and `dfdl-schema`.
//!
//! # Architecture
//!
//! - `tdml`: Parses TDML XML test suites, assembles raw document payloads from
//!   text, hex/byte, bit-oriented, and external file parts, runs parser/unparser
//!   test cases, and validates XML infosets and diagnostic outputs.
//! - `tests`: Integration and conformance test modules exercising DFDL schemas,
//!   TDML suites, encodings, framing, expressions, and round-trip unparsing.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Conformance and TDML test framework).
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (TDML specification and test suite schema).

// Explicitly import `alloc` so shared test helpers mirror the core crates' allocation primitives.
extern crate alloc;

/// TDML test suite parser, document assembler, infoset comparator, and test runner.
pub mod tdml;

/// Unit, integration, and TDML conformance tests (compiled only under `cargo test`).
#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    unused_imports
)]
mod tests;
