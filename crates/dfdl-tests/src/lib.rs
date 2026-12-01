//! `dfdl-tests`: Conformance and integration test suite for the DFDL engine.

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
