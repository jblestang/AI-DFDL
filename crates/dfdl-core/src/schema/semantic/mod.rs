//! Semantic Intermediate Representation (SIR) layer sitting between [`CompiledSchema`](crate::schema::ir::CompiledSchema)
//! and execution backends (`ParserEngine`, `UnparserEngine`, `PortableValidator`, `dfdl-jit`).
//!
//! Computes backend-agnostic static term analyses ([`TermAnalysis`]), shared physical codec
//! plans ([`PhysicalCodecPlan`]), DFDL §12 framing plans ([`FramingPlan`]), precompiled
//! `xs:choice` dispatch plans ([`ChoicePlan`]), normalized `GroupRef` metadata
//! ([`ResolvedGroupRef`]), unified expression plans & `ExprId` inventory ([`TermExprPlan`],
//! [`CompiledExprEntry`], [`SuspensionPlan`]), validation/statement plans ([`CompiledValidationPlan`],
//! [`StatementPlan`]), and §14.2/§16 sequence & occurrence plans ([`SequencePlan`],
//! [`OccurrencePlan`]) once during schema lowering (`SemanticSchema`).
//!
//! # Authority Boundary: SIR vs. HIR (`ResolvedProperties`)
//!
//! - **Pure SIR backends:** `PortableValidator` and `dfdl-jit` consume exclusively lowered SIR
//!   structures without consulting HIR [`ResolvedProperties`](crate::schema::ir::ResolvedProperties).
//! - **Authoritative SIR operands in `ParserEngine` / `UnparserEngine`:** `TermAnalysis`
//!   (`constant_content_and_value_bits`, `has_representation`, `requires_representation`,
//!   `has_required_zero_repr_work`), `PhysicalCodecPlan`, `FramingPlan`, `StatementPlan`,
//!   `ChoicePlan` parse/unparse dispatch, `ResolvedGroupRef`, `SequencePlan` / `OccurrencePlan` /
//!   [`separator_obligation`], `CompiledValidationPlan`, `TermExprPlan` direct O(1) `ExprId` &
//!   `VarSlot` handles, and `SuspensionPlan`.
//! - **Cold/detailed DFDL formatting retained on `ResolvedProperties`:** Detailed formatting
//!   sub-configuration consumed only by the general interpreter's specialized paths (text number
//!   patterns, ICU calendar epochs/patterns, escape schemes, `nilValue` delimiter/literal
//!   details, text padding/trimming tuning, and full facet error messages) remains on
//!   `ResolvedProperties` rather than being redundantly mirrored into SIR.

pub mod analysis;
pub mod calendar;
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
pub use calendar::{BcdFieldKind, BcdFieldSlot, BcdNumericLayout, CalendarPlan, CalendarPlanId};
pub use capability::{
    analyze_capability, analyze_choice_branch_capability, BackendProfile, CapabilityDiagnostic,
    CapabilityGuard, CapabilityReport, CapabilityStatus, UnsupportedReason,
};
pub use choice::{
    ChoiceBranchPlan, ChoiceKeyRange, ChoiceParseDispatch, ChoicePlan, ChoiceUnparseMatch,
};
pub use codec::PhysicalCodecPlan;
pub use expr_plan::{
    BoundExprOp, CompiledExprEntry, DependencyDirection, ExprDependencies, ExprId, ExprOrigin,
    PathDependencyKind, ResolvedPathRef, StaticExprType, SuspensionPlan, TermExprPlan, VarSlot,
};
pub use framing::{ContentBoundary, DelimiterKind, EncodingId, FramingPlan};
pub use group_ref::ResolvedGroupRef;
pub use lowering::{
    NamespaceEnvId, RuntimeTunables, SemanticSchema, SemanticTerm, SemanticTermKind,
    StaticDelimiterLiterals,
};
pub use sequence::{
    separator_obligation, DefaultSynthesisKind, FixedBinaryFieldStep,
    FixedBinaryIneligibilityReason, FixedBinaryScalarCodec, FixedBinarySequencePlan,
    OccurrencePlan, OccurrenceReprState, SeparatorContext, SeparatorObligation, SequenceMemberPlan,
    SequencePlan,
};
pub use validation::{
    CompiledValidationPlan, LoweredValidationConstraints, LoweredVarStmt, StatementPlan,
    ValidationCheckKind, ValidationIssue, ValidationSeverity,
};
