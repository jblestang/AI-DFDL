//! Semantic Intermediate Representation (SIR) layer sitting between [`CompiledSchema`](crate::schema::ir::CompiledSchema)
//! and execution backends (`ParserEngine`, `UnparserEngine`, `PortableValidator`, `dfdl-jit`).
//!
//! Computes backend-agnostic static term analyses ([`TermAnalysis`]), shared physical codec
//! plans ([`PhysicalCodecPlan`]), DFDL §12 framing plans ([`FramingPlan`]), interned text/binary/
//! calendar/nil/escape/extended-framing format pools ([`TextFormatPlan`], [`BinaryFormatPlan`],
//! [`CalendarPlan`], [`NilPlan`], [`ExtendedFramingPlan`], [`PropertyIntrospectionPlan`]),
//! precompiled `xs:choice` dispatch plans ([`ChoicePlan`]), normalized `GroupRef` metadata
//! ([`ResolvedGroupRef`]), unified expression plans & `ExprId` inventory ([`TermExprPlan`],
//! [`CompiledExprEntry`], [`SuspensionPlan`]), validation/statement plans
//! ([`CompiledValidationPlan`], [`StatementPlan`]), and §14.2/§16 sequence & occurrence plans
//! ([`SequencePlan`], [`OccurrencePlan`]) once during schema lowering (`SemanticSchema`).
//!
//! # Authority Boundary: SIR vs. HIR (`ResolvedProperties`)
//!
//! - **Pure SIR execution (zero HIR fallback):** `ParserEngine`, `UnparserEngine`,
//!   `PortableValidator`, `dfdl-jit`, and non-test expression evaluation operate exclusively on
//!   lowered [`SemanticSchema`] / [`SemanticTerm`] / SIR pools without retaining or consulting
//!   HIR [`ResolvedProperties`](crate::schema::ir::ResolvedProperties).
//! - **Runtime descriptor/pattern types:** Compiled value descriptors and pattern/delimiter
//!   utilities (`CompiledEscapeScheme`, `PrefixLengthDescriptor`, `CompiledNumberPattern`,
//!   `CompiledCalendarPattern`, `InScopeDelimiter`, `DelimToken`, etc.) are re-exported here so
//!   runtime engines depend only on `crate::schema::types` and `crate::schema::semantic`.

pub mod analysis;
pub mod calendar;
pub mod capability;
pub mod choice;
pub mod codec;
pub mod expr_plan;
pub mod format;
pub mod framing;
pub mod group_ref;
pub mod lowering;
mod property_lookup;
pub mod sequence;
pub mod validation;

pub use crate::schema::common::{
    is_simple_ascii_delimiter, parse_single_delim_tokens, split_delimiter_alternatives,
    validate_zoned_pattern, CalendarPatternToken, CompiledCalendarPattern, CompiledDelimToken,
    CompiledDelimiter, CompiledEscapeScheme, CompiledNumberPattern, CompiledZonedPattern,
    DelimToken, InScopeDelimiter, NumberBodyKind, PatternPadPos, PrefixLengthDescriptor,
};
pub(crate) use crate::schema::common::compute_dual_grouping_sizes;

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
    PathDependencyKind, ResolvedPathRef, RuntimeValue, StaticExprType, SuspensionPlan,
    SuspensionPlanId, TermExprPlan, TermExprPlanId, VarSlot,
};
pub use framing::{
    CompiledStaticDelimiter, ContentBoundary, DelimiterKind, EncodingId, EscapeSchemeId,
    FramingPlan, NilPlan, NilPlanId, StaticDelimId,
};
pub use format::{
    BinaryFormatPlan, BinaryFormatPlanId, ExtendedFramingId, ExtendedFramingPlan,
    PropertyIntrospectionId, PropertyIntrospectionPlan, TextFormatPlan, TextFormatPlanId,
};
pub use group_ref::ResolvedGroupRef;
pub use lowering::{
    NamespaceEnvId, RuntimeTunables, SchemaCapabilities, SemanticLowerer, SemanticSchema,
    SemanticTerm, SemanticTermKind,
};
pub use sequence::{
    separator_obligation, DefaultSynthesisKind, FixedBinaryFieldStep,
    FixedBinaryIneligibilityReason, FixedBinaryScalarCodec, FixedBinarySequencePlan,
    OccurrencePlan, OccurrenceReprState, SeparatorContext, SeparatorObligation, SequenceMemberPlan,
    SequencePlan,
};
pub use validation::{
    CompiledValidationPlan, LoweredAssert, LoweredDiscriminator, LoweredValidationConstraints,
    LoweredVarStmt, StatementFlags, StatementPlan, StatementPlanId, ValidationCheckKind,
    ValidationIssue, ValidationSeverity,
};
