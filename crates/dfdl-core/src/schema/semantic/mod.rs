//! Semantic Intermediate Representation (SIR) layer sitting between [`CompiledSchema`](crate::schema::ir::CompiledSchema)
//! and execution backends (`ParserEngine`, `UnparserEngine`, `dfdl-jit`).
//!
//! Computes backend-agnostic static term analyses ([`TermAnalysis`]), shared physical codec
//! plans ([`PhysicalCodecPlan`]), DFDL §12 framing plans ([`FramingPlan`]), precompiled
//! `xs:choice` dispatch plans ([`ChoicePlan`]), normalized `GroupRef` metadata
//! ([`ResolvedGroupRef`]), and §14.2/§16 sequence & occurrence plans ([`SequencePlan`],
//! [`OccurrencePlan`]) once during schema lowering so all backends share a single source of truth.

pub mod analysis;
pub mod choice;
pub mod codec;
pub mod framing;
pub mod group_ref;
pub mod lowering;
pub mod sequence;
pub mod expr_plan;

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests;

pub use analysis::{BitLengthBounds, EffectFlags, Presence, TermAnalysis};
pub use choice::{
    ChoiceBranchPlan, ChoiceKeyRange, ChoiceParseDispatch, ChoicePlan, ChoiceUnparseMatch,
};
pub use codec::PhysicalCodecPlan;
pub use framing::{ContentBoundary, DelimiterKind, FramingPlan};
pub use group_ref::ResolvedGroupRef;
pub use lowering::SemanticSchema;
pub use sequence::{
    separator_obligation, DefaultSynthesisKind, OccurrencePlan, OccurrenceReprState,
    SeparatorObligation, SequenceMemberPlan, SequencePlan,
};
pub use expr_plan::{
    DependencyDirection, ExprDependencies, PathDependencyKind, ResolvedPathRef, StaticExprType,
    SuspensionPlan, TermExprPlan, VarSlot,
};
