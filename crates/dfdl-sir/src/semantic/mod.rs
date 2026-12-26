//! Semantic Intermediate Representation (SIR) layer sitting between `CompiledSchema`
//! and execution backends (`ParserEngine`, `UnparserEngine`, `PortableValidator`, `dfdl-jit`).
//!
//! Computes backend-agnostic static term analyses (`TermAnalysis`), shared physical codec
//! plans (`PhysicalCodecPlan`), DFDL §12 framing plans (`FramingPlan`), interned text/binary/
//! calendar/nil/escape/extended-framing format pools (`TextFormatPlan`, `BinaryFormatPlan`,
//! `CalendarPlan`, `NilPlan`, `ExtendedFramingPlan`, `PropertyIntrospectionPlan`),
//! precompiled `xs:choice` dispatch plans (`ChoicePlan`), normalized `GroupRef` metadata
//! (`ResolvedGroupRef`), unified expression plans & `ExprId` inventory (`TermExprPlan`,
//! `CompiledExprEntry`, `SuspensionPlan`), validation/statement plans
//! (`CompiledValidationPlan`, `StatementPlan`), and §14.2/§16 sequence & occurrence plans
//! (`SequencePlan`, `OccurrencePlan`) once during schema lowering (`SemanticSchema`).
//!
//! # Authority Boundary: SIR vs. HIR (`ResolvedProperties`)
//!
//! - **Pure SIR execution (zero HIR fallback):** `ParserEngine`, `UnparserEngine`,
//!   `PortableValidator`, `dfdl-jit`, and non-test expression evaluation operate exclusively on
//!   lowered `SemanticSchema` / `SemanticTerm` / SIR pools without retaining or consulting
//!   HIR `ResolvedProperties`.
//! - **Runtime descriptor/pattern types:** Compiled value descriptors and pattern/delimiter
//!   utilities (`CompiledEscapeScheme`, `PrefixLengthDescriptor`, `CompiledNumberPattern`,
//!   `CompiledCalendarPattern`, `InScopeDelimiter`, `DelimToken`, etc.) are re-exported here so
//!   runtime engines depend only on `crate::types` and `crate::semantic`.
//!
//! # Key Invariants
//!
//! - **Lowering order & handle binding:** `SemanticLowerer` derives `TermAnalysis`, framing
//!   and format pools, expression/suspension inventories (`ExprId`, `TermExprPlanId`), and
//!   composite group/choice/sequence/validation plans before finalizing `SemanticSchema`, so all
//!   dense `u16`/`u32` pool handles point to immutable, deduplicated entries.
//! - **Bounded compile-time traversal:** Reachability, `GroupRef` transparency, and fixed-point
//!   suspension analyses guard against cyclic schema graphs and cap traversal depth and context
//!   counts, degrading conservatively under the `Requirement` lattice (`NotRequired < Unknown < Required`)
//!   rather than omitting runtime checks.
//! - **Single capability boundary:** `capability::analyze_capability` evaluates lowered SIR
//!   plans against `BackendProfile` contracts so interpreter, validator, and JIT backends share
//!   one authoritative eligibility decision.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components & Simple/Complex Types)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Statements, Variables, Asserts & Discriminators)
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Representation, Absent, Missing & Nil Semantics)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Content, Value Regions, Encoding & Byte/Bit Order)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Alignment, Delimiters & Length Properties)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Type Physical Representations & Escape Schemes)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequences, Separators & Hidden Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices & Branch Dispatch)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays, Occurrence Counts & Default Values)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values: `inputValueCalc` & `outputValueCalc`)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language & Suspensions)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Structures, Model Groups & Constraints)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple Datatypes & Facets)

/// Static per-term representation, bit-length bounds, side-effect, and requirement analyses (`TermAnalysis`, `Presence`, `Requirement`).
pub mod analysis;
// Static direct-arena parse/unparse eligibility check computed once during lowering.
#[doc(hidden)]
pub mod arena_eligibility;
/// Unified linear bytecode IR (`LinearBytecodePlan`) for pure and hybrid `InfosetArena` execution.
pub mod bytecode;
/// Compiled calendar patterns and packed BCD numeric slot layouts (`CalendarPlan`, `BcdNumericLayout`) for DFDL §13.11–§13.13.
pub mod calendar;
/// Backend eligibility and guard classification (`BackendProfile`, `CapabilityReport`, `analyze_capability`) across interpreter, validator, and JIT.
pub mod capability;
/// Precompiled `xs:choice` parse dispatch tables and binary-searchable unparse branch maps (`ChoicePlan`, `ChoiceParseDispatch`).
pub mod choice;
/// Exhaustive physical simple-type codec classification (`PhysicalCodecPlan`) decoupled from raw HIR properties.
pub mod codec;
/// Unified expression inventory, bound fast-path ops, and forward-reference suspension plans (`TermExprPlan`, `SuspensionPlan`, `ExprId`).
pub mod expr_plan;
/// Deduplicated `u16`-indexed pools for text/binary formatting, extended framing, and property introspection (`TextFormatPlan`, `BinaryFormatPlan`).
pub mod format;
/// Bit-normalized DFDL §12 framing, delimiter, alignment, and nil-handling plans (`FramingPlan`, `ContentBoundary`, `NilPlan`).
pub mod framing;
/// Cycle-safe normalization of single- and multi-hop `TermKind::GroupRef` chains (`ResolvedGroupRef`).
pub mod group_ref;
/// HIR-to-SIR schema lowering pass types (`SemanticSchema`, `SemanticTerm`).
pub mod lowering;
/// Pure SIR path-step matching and direct-child traversal shared with HIR validation.
#[doc(hidden)]
pub mod path_match;
/// Shared `#![no_std]` static bit-layout, alignment, and bit-order helpers for AOT backends.
pub mod static_layout;
// SIR-native `dfdl:property()` lookup and dynamic property AST resolution on `SemanticSchema`.
mod property_lookup;
/// DFDL §14.2 separator obligations, DFDL §16 occurrence/default plans, and fixed-binary sequence fast paths (`SequencePlan`, `OccurrencePlan`).
pub mod sequence;
/// Lowered validation constraints, XSD facets, and DFDL statement flags (`CompiledValidationPlan`, `StatementPlan`).
pub mod validation;

// Re-export shared pattern, delimiter, escape-scheme, and prefix-length descriptors from `schema::common`
// so runtime engines depend solely on `schema::types` and `schema::semantic`.
pub use crate::common::{
    is_simple_ascii_delimiter, parse_single_delim_tokens, split_delimiter_alternatives,
    CalendarPatternToken, CompiledCalendarPattern, CompiledDelimToken,
    CompiledDelimiter, CompiledEscapeScheme, CompiledNumberPattern, CompiledZonedPattern,
    DecodedEscapeChars, DelimToken, InScopeDelimiter, NumberBodyKind, PatternPadPos,
    PrefixLengthDescriptor, StaticEscapeChar,
};
// Unit tests covering SIR lowering, analyses, framing, codecs, sequences, choices, and expressions
// live in `dfdl-hir::lowering::tests`.

// Flat public facade re-exporting core SIR plan types, handles, and capability entry points.
pub use analysis::{BitLengthBounds, EffectFlags, Presence, Requirement, TermAnalysis};
pub use bytecode::{
    classify_aligned_simple_term, static_ascii_initiator_bytes, BytecodeLookAheadEntry,
    BytecodeLookAheadSpec, BytecodeLookAheadTable, BytecodeLoopExprSpec,
    BytecodeUnparseChoiceEntry, BytecodeUnparseChoiceTable, DirectFixedRootPlan, FusedAlignedOp,
    LinearBytecodePlan, ParseOp, UnparseOp,
};
pub use calendar::{
    BcdFieldKind, BcdFieldSlot, BcdNumericLayout, CalendarPlan, CalendarPlanId, CompiledBinaryEpoch,
};
pub use capability::{
    analyze_capability, analyze_choice_branch_capability, BackendProfile, CapabilityDiagnostic,
    CapabilityGuard, CapabilityReport, CapabilityStatus, UnsupportedReason,
};
pub use choice::{
    ChoiceBranchPlan, ChoiceKeyRange, ChoiceParseDispatch, ChoicePlan, ChoiceUnparseMatch,
    CompiledLookAheadDispatch,
};
pub use codec::PhysicalCodecPlan;
pub use expr_plan::{
    BoundExprOp, CompiledExprEntry, DependencyDirection, ExprDependencies, ExprId, ExprOp,
    ExprOrigin, ExprProgram, LengthFnUnits, PathDependencyKind, ResolvedPathRef, RuntimeValue,
    StaticExprType, SuspensionPlan, SuspensionPlanId, TermExprPlan, TermExprPlanId, VarSlot,
};
pub use format::{
    BinaryFormatPlan, BinaryFormatPlanId, CompiledStopToken, CompiledStopValues,
    CompiledTextBooleanReps, CompiledTextExtras, DecodedPadChar, ExtendedFramingId,
    ExtendedFramingPlan, OutputNewLine, PropertyIntrospectionId, PropertyIntrospectionPlan,
    StopTypedValue, TextFormatPlan, TextFormatPlanId,
};
pub use framing::{
    collect_enclosing_group_chain, text_boolean_requires_equal_length_from_framing,
    CompiledNilUnparse, CompiledStaticDelimiter, ContentBoundary, DelimiterKind, EncodingId,
    EscapeSchemeId, FramingPlan, NilPlan, NilPlanId, StaticDelimId,
};
pub use group_ref::ResolvedGroupRef;
pub use lowering::{
    NamespaceEnvId, RuntimeTunables, SchemaCapabilities, SemanticSchema, SemanticSchemaParts,
    SemanticTerm, SemanticTermKind, StaticSdeSlot,
};
pub use sequence::{
    separator_obligation, AlignedFixedOp, AlignedScalarOp, DefaultSynthesisKind,
    FixedBinaryFieldStep, FixedBinaryIneligibilityReason, FixedBinaryScalarCodec,
    FixedBinarySequencePlan, OccurrencePlan, OccurrenceReprState, SeparatorContext,
    SeparatorObligation, SequenceMemberPlan, SequencePlan,
};
pub use validation::{
    validate_runtime_text_standard_distinctness_for_term, CompiledValidationPlan, LoweredAssert,
    LoweredDiscriminator, LoweredFacetConst, LoweredNumericRange, LoweredTypedFacets,
    LoweredValidationConstraints, LoweredVarStmt, StatementFlags, StatementPlan, StatementPlanId,
    ValidationCheckKind, ValidationIssue, ValidationSeverity, VarBindingTarget, VarInitValue,
};
