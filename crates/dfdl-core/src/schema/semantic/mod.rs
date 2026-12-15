//! Semantic Intermediate Representation (SIR) layer sitting between [`CompiledSchema`](crate::schema::ir::CompiledSchema)
//! and execution backends (`ParserEngine`, `UnparserEngine`, `dfdl-jit`).
//!
//! Computes backend-agnostic static term analyses ([`TermAnalysis`]), shared physical codec
//! plans ([`PhysicalCodecPlan`]), DFDL §12 framing plans ([`FramingPlan`]), precompiled
//! `xs:choice` dispatch plans ([`ChoicePlan`]), normalized `GroupRef` metadata
//! ([`ResolvedGroupRef`]), and §14.2/§16 sequence & occurrence plans ([`SequencePlan`],
//! [`OccurrencePlan`]) once during schema lowering so all backends share a single source of truth.

pub mod analysis;
pub mod capability;
pub mod choice;
pub mod codec;
pub mod expr_plan;
pub mod framing;
pub mod group_ref;
pub mod lowering;
pub mod sequence;
pub mod validation;

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests;

pub use analysis::{BitLengthBounds, EffectFlags, Presence, Requirement, TermAnalysis};
pub use capability::{
    analyze_capability, analyze_choice_branch_capability, BackendProfile, CapabilityDiagnostic,
    CapabilityGuard, CapabilityReport, CapabilityStatus, UnsupportedReason,
};
pub use choice::{
    ChoiceBranchPlan, ChoiceKeyRange, ChoiceParseDispatch, ChoicePlan, ChoiceUnparseMatch,
};
pub use codec::PhysicalCodecPlan;
pub use expr_plan::{
    CompiledExprEntry, DependencyDirection, ExprDependencies, ExprId, ExprOrigin,
    PathDependencyKind, ResolvedPathRef, StaticExprType, SuspensionPlan, TermExprPlan, VarSlot,
};
pub use framing::{ContentBoundary, DelimiterKind, FramingPlan};
pub use group_ref::ResolvedGroupRef;
pub use lowering::{SemanticSchema, SemanticTerm, SemanticTermKind};
pub use sequence::{
    separator_obligation, DefaultSynthesisKind, OccurrencePlan, OccurrenceReprState,
    SeparatorContext, SeparatorObligation, SequenceMemberPlan, SequencePlan,
};
pub use validation::{
    CompiledValidationPlan, LoweredValidationConstraints, StatementPlan, ValidationCheckKind,
    ValidationIssue, ValidationSeverity,
};
