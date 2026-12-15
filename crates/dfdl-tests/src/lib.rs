//! `dfdl-tests`: Conformance and integration test suite for the DFDL engine.
//!
//! Normative reference: [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232), [Apache Daffodil TDML](https://daffodil.apache.org/tdml/).

extern crate alloc;

pub mod tdml;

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
