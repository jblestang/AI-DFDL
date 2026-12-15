//! Portable, allocation-free-on-healthy-path fixed-binary streaming validator (Gate 7A).
//!
//! Compiles an explicit [`CapabilityReport`](crate::schema::semantic::CapabilityReport)-checked
//! validation plan ([`ValidatorPlan`]) from Semantic IR metadata and executes checked
//! fixed-binary structural, representation (`dfdlx:repType`), choice-dispatch, and XSD
//! logical validation checks directly over `&[u8]` without allocating an infoset tree.

pub mod engine;
pub mod plan;

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests;

pub use engine::{
    PortableValidator, ProcessingFailure, ProcessingFailureKind, ValidationOutcome, ValidatorConfig,
};
pub use plan::{
    ChoiceBranchOps, ChoiceTagSource, ScalarCheckOp, ScalarConst, ScalarRange, ValidatorOp,
    ValidatorPlan, WireKind,
};
