//! Shared Semantic IR backend capability contract (`BackendProfile`, `CapabilityReport`).
//!
//! Centralizes static eligibility analysis over lowered Semantic IR (`SemanticSchema`) plans so
//! `ParserEngine`, `UnparserEngine`, `dfdl-jit`, and the portable streaming validator share one
//! explicit capability boundary without duplicating ad-hoc feature checks.
//!
//! # Architecture & Profile Contracts
//!
//! Lowered Semantic IR compiles full DFDL 1.0 schemas into typed plans (`FramingPlan`,
//! `PhysicalCodecPlan`, `ChoicePlan`, `ResolvedGroupRef`, and `LoweredValidationConstraints`).
//! Not every execution engine implements the entire DFDL 1.0 specification:
//!
//! - [`BackendProfile::FullInterpreter`]: Accepts any structurally valid `SemanticSchema` whose
//!   self-invariants hold (`SemanticSchema::verify_self_invariants`).
//! - [`BackendProfile::PortableBinaryValidator`]: Accepts fixed-layout binary schemas (plus
//!   fixed-length plain ASCII strings and `dfdlx:repType` aliases over supported binary wire
//!   codecs) with static properties, ordered sequences, and `i128`-keyed direct choice dispatch.
//! - [`BackendProfile::NativeJitDecoder`] / [`BackendProfile::NativeJitEncoder`]: Accepts
//!   fixed-layout binary schemas (plus fixed-length plain raw text in ASCII/UTF-8) with MSB-first
//!   bit ordering, bounded fixed-size arrays, sequential or 8-bit lookahead choice dispatch, and
//!   optional partial choice branch filtering via [`CapabilityGuard::PartialChoiceBranchFiltering`].
//!
//! # Backend Capability Matrix
//!
//! ```text
//! Dimension          | FullInterpreter | PortableBinaryValidator        | NativeJitDecoder / Encoder
//! -------------------+-----------------+--------------------------------+---------------------------
//! Root kind          | Any valid term  | ComplexElement only            | ComplexElement only
//! Text strings       | Full DFDL 1.0   | Fixed plain ASCII (byte-align) | Fixed plain ASCII / UTF-8
//! Bit order          | MSB & LSB       | MSB & LSB (codec-dependent)    | MSB-first only
//! Fixed arrays       | Unbounded       | Any fixed count > 1 (non-root) | <=65536 scalar, <=64 cmplx
//! `dfdlx:repType`    | Full            | Binary wire codecs only        | Unsupported
//! Choice dispatch    | Full            | Direct i128 keys, all branches | Seq / 8-bit LA, >=1 branch
//! Branch initiators  | Full            | Unsupported                    | 1-byte static on JIT root
//! ```
//!
//! # Key Invariants
//!
//! - Restricted profiles require the subtree root to be a `SemanticTermKind::ComplexElement` and
//!   reject cyclic or overly deep graphs exceeding `MAX_COMPILE_GRAPH_DEPTH`.
//! - When `analyze_capability` returns [`CapabilityStatus::Supported`], zero [`CapabilityGuard`]
//!   entries and zero [`CapabilityDiagnostic`] errors are present.
//! - When `analyze_capability` returns [`CapabilityStatus::SupportedWithGuards`], all non-guarded
//!   constraints hold and `guards` enumerates every runtime fallback obligation required for sound
//!   execution.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Statements and Properties)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Alignment, and Length)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Types and Representations)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequences and Hidden Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices and Dispatch)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCountKind`)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (`dfdlx:layer` transforms)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::encoding::EncodingKind;
use crate::infoset::DfdlSimpleType;
use crate::io::traits::BitOrder;
use crate::limits::MAX_COMPILE_GRAPH_DEPTH;
use crate::schema::types::{
    BinaryFloatRep, LengthKind, NodeId, OccursCountKind, ParseUnparsePolicy, Representation,
    SequenceKind,
};

use super::analysis::EffectFlags;
use super::choice::{ChoiceParseDispatch, ChoicePlan};
use super::codec::PhysicalCodecPlan;
use super::expr_plan::{ExprOrigin, RuntimeValue};
use super::framing::{ContentBoundary, DelimiterKind, FramingPlan};
use super::lowering::{SemanticSchema, SemanticTerm, SemanticTermKind};

/// Maximum fixed element occurrences permitted by the native Cranelift JIT backend
/// for scalar elements (`SimpleElement`).
///
/// Expressed as a 1-based element cardinality cap; arrays with `minOccurs == maxOccurs` above
/// this threshold fall back to the interpreter to bound unrolled/looped JIT codegen and stack use.
///
/// # Normative References
///
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCountKind`)
const JIT_MAX_SCALAR_ARRAY: usize = 65_536;
/// Maximum fixed element occurrences permitted by the native Cranelift JIT backend
/// for complex elements (`ComplexElement`).
///
/// Expressed as a 1-based element cardinality cap; complex arrays incur nested frame/slot layout
/// overhead in JIT code generation and are capped more tightly than scalar arrays.
///
/// # Normative References
///
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCountKind`)
const JIT_MAX_COMPLEX_ARRAY: usize = 64;

/// Target execution backend profile evaluated by [`analyze_capability`].
///
/// Each variant models a distinct runtime capability envelope over lowered Semantic IR so callers
/// can route schemas to the fastest sound execution engine without duplicating schema walkers.
///
/// # Choosing a Profile
///
/// - Use [`BackendProfile::NativeJitDecoder`] / [`BackendProfile::NativeJitEncoder`] when testing
///   whether high-throughput Cranelift machine code can execute the schema (possibly with
///   [`CapabilityGuard::PartialChoiceBranchFiltering`]).
/// - Use [`BackendProfile::PortableBinaryValidator`] for streaming or `no_std`-portable fixed-binary
///   validation without native JIT codegen.
/// - Use [`BackendProfile::FullInterpreter`] as the general DFDL 1.0 baseline and fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendProfile {
    /// Complete-buffer or streaming portable fixed-binary validator (`kernel::validator`).
    ///
    /// Supports fixed-length binary primitives, fixed-length plain ASCII strings, `dfdlx:repType`
    /// binary aliases, ordered sequences, and `i128`-keyed direct choices without assertions,
    /// variables, hidden groups, or dynamic expressions outside choice dispatch keys.
    PortableBinaryValidator,
    /// Native Cranelift JIT decoder (`dfdl-jit`).
    ///
    /// Supports fixed-layout binary primitives, plain raw ASCII/UTF-8 fixed-byte strings,
    /// MSB-first bit ordering, bounded fixed arrays, and sequential or 8-bit lookahead choices
    /// (with optional per-branch filtering via [`CapabilityGuard::PartialChoiceBranchFiltering`]).
    NativeJitDecoder,
    /// Native Cranelift JIT encoder (`dfdl-jit`).
    ///
    /// Shares the static structural capability boundary of [`BackendProfile::NativeJitDecoder`]
    /// for fixed-layout binary and plain fixed-byte text encoding.
    NativeJitEncoder,
    /// Full general-purpose DFDL 1.0 interpreter (`ParserEngine` / `UnparserEngine`).
    ///
    /// Checks lowered `SemanticSchema` structural self-invariants and counts reachable terms rather
    /// than restricting DFDL representation, framing, or statement features.
    FullInterpreter,
}

/// Overall capability outcome returned for a schema or subtree by [`analyze_capability`].
///
/// Encodes a three-state compatibility lattice ordered from unconditional execution down to
/// fallback-required rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityStatus {
    /// Entire analyzed subtree satisfies all requirements of the requested [`BackendProfile`]
    /// with zero runtime guards or unsupported diagnostics.
    Supported,
    /// Subtree is executable on the requested [`BackendProfile`] only when every obligation in
    /// `CapabilityReport::guards` is enforced at runtime (e.g., partial JIT choice filtering).
    SupportedWithGuards,
    /// One or more reachable terms require DFDL features unavailable on the requested
    /// [`BackendProfile`]; callers must fall back to a broader engine such as
    /// [`BackendProfile::FullInterpreter`].
    Unsupported,
}

/// Typed reason explaining why a specific schema term cannot execute on a [`BackendProfile`].
///
/// Used inside [`CapabilityDiagnostic`] to provide deterministic, machine-inspectable fallback
/// explanations instead of unstructured strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsupportedReason {
    /// Referenced term `NodeId` does not exist in the compiled `SemanticSchema` term arena.
    ///
    /// Emitted when `root_id` itself is invalid or when a parent term references a dangling child
    /// `NodeId` during recursive subtree traversal.
    MissingTerm(NodeId),
    /// Required lowered Semantic IR plan was absent for term `NodeId`, or `SemanticSchema`
    /// self-invariants failed, or a restricted profile was invoked on a non-element root term.
    ///
    /// On [`BackendProfile::FullInterpreter`], this indicates `SemanticSchema::verify_self_invariants`
    /// returned an error; on restricted profiles, this indicates `root_id` resolved to a
    /// `Sequence`, `Choice`, or `GroupRef` instead of a `ComplexElement`.
    MissingSemanticPlan(NodeId),
    /// Schema graph traversal depth exceeded `MAX_COMPILE_GRAPH_DEPTH` or encountered an illegal
    /// cycle in `visiting` along the active path.
    ///
    /// Protects recursive `walk_subtree` execution from stack overflow on malformed or cyclic
    /// test schemas.
    GraphCycleOrDepth,
    /// Term uses non-binary representation outside plain fixed-length raw text (for example,
    /// non-ASCII text on `PortableBinaryValidator`, variable-length text, or text `repType`).
    ///
    /// Plain raw text requires static encoding, fixed whole-byte length, and zero padding,
    /// trimming, or truncation transformations.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Representation)
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Simple Types)
    NonBinaryRepresentation,
    /// Simple type, bit width, IEEE float requirement, or XSD restriction facet is outside the
    /// profile's supported subset.
    ///
    /// Covers packed/BCD/calendar/decimal/big-int wire codecs, sub-1 or >64-bit integer widths,
    /// non-IEEE floats, and non-enumeration/non-range XSD facets on `PortableBinaryValidator`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Types)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple Type Facets)
    UnsupportedSimpleType(DfdlSimpleType),
    /// Term uses an unsupported `dfdl:lengthKind`, dynamic length boundary, or non-complex root
    /// element on a restricted profile.
    ///
    /// Also emitted for `BinaryHex` elements lacking a statically resolved explicit bit length
    /// or for standalone `SimpleElement` roots passed to restricted profiles.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthKind`)
    UnsupportedLengthKind(LengthKind),
    /// Term relies on a runtime DFDL expression or dynamic property evaluation (payload names the
    /// offending property category such as `"byteOrder"`, `"encoding"`, `"length"`,
    /// `"length/byteOrder"`, or `"valueCalc"`).
    ///
    /// Restricted backends require statically resolved wire layouts and cannot evaluate general
    /// `inputValueCalc` or `outputValueCalc` expressions.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
    DynamicPropertyOrExpression(&'static str),
    /// Nillable elements (`nillable="true"`) are unsupported by the restricted profile.
    ///
    /// Restricted backends do not track nil indicators or nil-value lexical/binary representations
    /// in the infoset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Nillable Elements)
    NillableUnsupported,
    /// Element multiplicity or `dfdl:occursCountKind` is variable, dynamic, exceeds JIT array
    /// capacity (`JIT_MAX_SCALAR_ARRAY` / `JIT_MAX_COMPLEX_ARRAY`), or repeats at a validator
    /// choice branch root.
    ///
    /// Only singular (`1..1`) elements and fixed-count arrays (`minOccurs == maxOccurs > 1` with
    /// `Fixed` or `Implicit`) are accepted on restricted profiles.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (`dfdl:occursCountKind`)
    VariableOrDynamicOccurs,
    /// `dfdl:sequenceKind="unordered"` is outside the restricted profile's ordered-layout subset.
    ///
    /// Unordered sequences require speculative branch matching and member reordering across
    /// iterations, which only [`BackendProfile::FullInterpreter`] implements.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570190) (Unordered Sequences)
    UnorderedSequenceUnsupported,
    /// Statement or execution policy is unsupported on the target profile (payload identifies
    /// `"assert/discriminator"`, `"variables"`, `"hiddenGroupRef"`, `"parseUnparsePolicy"`, or
    /// `"repType"`).
    ///
    /// Note that `"repType"` is permitted on `PortableBinaryValidator` for binary wire types but
    /// rejected on JIT profiles.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Asserts)
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (Discriminators)
    /// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (Variables)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
    UnsupportedStatement(&'static str),
    /// Choice dispatch strategy, `choiceDispatchKey` expression, branch keys, or explicit
    /// `dfdl:choiceLength` are unsupported on the target profile.
    ///
    /// On JIT profiles, this also triggers when no choice branch passes single-byte tag prechecks
    /// and subtree layout verification.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Properties)
    UnsupportedChoiceDispatch,
    /// Byte order or `dfdl:bitOrder` combination (such as LSB-first bit order on JIT profiles) is
    /// unsupported.
    ///
    /// Cranelift JIT code generation assumes `BitOrder::MostSignificantBitFirst` consistently
    /// across element framing and binary integer/float/boolean codecs.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (`byteOrder` and `bitOrder`)
    UnsupportedByteOrBitOrder,
    /// Delimiters (`initiator`, `terminator`, `separator`), leading/trailing skip bits, byte
    /// alignment exceeding profile limits, or sub-byte fixed text/hex lengths exceed the
    /// profile's fixed-layout model.
    ///
    /// The sole delimiter exception is a singular 1-byte static initiator on a direct JIT choice
    /// branch root.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and Skips)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
    UnalignedFramingOrSkip,
    /// Term applies a `dfdlx:layer` transform, which restricted profiles cannot execute inline.
    ///
    /// Layer transforms (such as byte-swap, checksum, or compression) require `ParserEngine` /
    /// `UnparserEngine` layer stream adapters.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (`dfdlx:layer`)
    LayerTransformUnsupported,
    /// Term applies a `dfdl:escapeSchemeRef`, which restricted profiles do not implement.
    ///
    /// Escape character and escape block scanning/unparsing require the full text framing engine.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (Escape Schemes)
    EscapeSchemeUnsupported,
}

/// Single term-level capability diagnostic with source node identity and typed reason.
///
/// Emitted in traversal order into `CapabilityReport::reasons` whenever a reachable term fails a
/// profile requirement. Implements `core::fmt::Display` for user-facing diagnostic messages.
///
/// # Diagnostics Order
///
/// Traversal visits parent terms before children and continues across `Sequence` members and
/// `PortableBinaryValidator` `Choice` branches, so a single report can surface multiple independent
/// blockers across sibling subtrees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityDiagnostic {
    /// Schema term identifier (`NodeId`) where the capability violation occurred.
    pub term_id: NodeId,
    /// Human-readable local name of the offending term (or `"<missing>"` / `"<cycle>"` when
    /// metadata cannot be resolved).
    pub term_name: String,
    /// Specific typed reason the term is unsupported on the analyzed [`BackendProfile`].
    pub reason: UnsupportedReason,
}

/// Explicit runtime guard obligation required when [`CapabilityStatus::SupportedWithGuards`]
/// is returned for a schema or subtree.
///
/// Backends must inspect all guards in `CapabilityReport::guards` and enforce the corresponding
/// runtime fallback behavior before executing the specialized path.
///
/// # Runtime Contract
///
/// Guards never weaken soundness: if an input record exercises a guarded-out case (such as an
/// incompatible choice branch tag), the specialized backend must abort or delegate that record to
/// [`BackendProfile::FullInterpreter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityGuard {
    /// Choice contains one or more unsupported branches skipped on the target backend
    /// (`dfdl-jit` partial choice filtering; incompatible tags fall back to interpreter).
    ///
    /// Emitted when at least one branch of a JIT-compatible choice satisfies layout rules while
    /// `skipped_branches >= 1` other branches are disqualified (due to key ranges, missing
    /// single-byte tags, or unsupported constructs in the branch subtree).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices)
    PartialChoiceBranchFiltering {
        /// Owning `SemanticTermKind::Choice` term identifier.
        choice_term_id: NodeId,
        /// Number of choice branches (`>= 1`) declined for specialized JIT execution.
        skipped_branches: usize,
    },
}

/// Structured backend eligibility report produced by [`analyze_capability`] and
/// [`analyze_choice_branch_capability`].
///
/// Summarizes whether the analyzed subtree is unconditionally supported, supported under explicit
/// runtime guards, or unsupported with per-term diagnostics.
///
/// # Execution Routing Contract
///
/// ```text
/// match report.status {
///     CapabilityStatus::Supported           => run specialized backend directly
///     CapabilityStatus::SupportedWithGuards => run specialized backend + enforce report.guards
///     CapabilityStatus::Unsupported         => fall back to FullInterpreter (inspect report.reasons)
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityReport {
    /// Requested target execution backend profile.
    pub profile: BackendProfile,
    /// Subtree root term identifier (`NodeId`) passed to the analyzer.
    pub root_term_id: NodeId,
    /// Aggregate compatibility status derived from `reasons` and `guards`.
    pub status: CapabilityStatus,
    /// Number of unique/visited term checks in the subtree that satisfied the profile checks.
    ///
    /// For [`BackendProfile::FullInterpreter`], this counts unique reachable terms deduplicated
    /// over `GroupRef` DAG edges; for restricted profiles, it counts successful term visits during
    /// subtree traversal (excluding skipped JIT choice branches).
    pub supported_term_count: usize,
    /// Explicit typed runtime guards required to execute this subtree safely.
    pub guards: Vec<CapabilityGuard>,
    /// Ordered diagnostics describing unsupported constructs (always empty when `is_supported()`
    /// is `true`).
    pub reasons: Vec<CapabilityDiagnostic>,
}

impl CapabilityReport {
    /// Returns `true` when the subtree can execute on [`Self::profile`] (either unconditionally as
    /// [`CapabilityStatus::Supported`] or guarded as [`CapabilityStatus::SupportedWithGuards`]).
    ///
    /// # Returns
    ///
    /// `true` if `self.status` is `Supported` or `SupportedWithGuards`; `false` when
    /// [`CapabilityStatus::Unsupported`] (indicating callers must fall back to the interpreter).
    #[inline]
    #[must_use]
    pub const fn is_supported(&self) -> bool {
        // Both `Supported` and `SupportedWithGuards` permit execution on the target backend.
        !matches!(self.status, CapabilityStatus::Unsupported)
    }

    /// Returns the first recorded unsupported diagnostic, if any.
    ///
    /// Useful for callers that surface a single primary fallback reason without iterating over
    /// the entire `reasons` vector.
    ///
    /// # Returns
    ///
    /// `Some(&CapabilityDiagnostic)` for the first failing term in traversal order, or `None`
    /// whenever [`Self::is_supported`] returns `true`.
    #[inline]
    #[must_use]
    pub fn first_reason(&self) -> Option<&CapabilityDiagnostic> {
        // Diagnostics are pushed in pre-order DFS traversal order, so `first()` identifies the
        // earliest encountered blocker.
        self.reasons.first()
    }
}

impl core::fmt::Display for CapabilityDiagnostic {
    /// Formats a human-readable capability diagnostic message naming the offending term and its
    /// [`UnsupportedReason`].
    ///
    /// # Formatting Rules
    ///
    /// - [`UnsupportedReason::UnsupportedChoiceDispatch`] expands into an explicit message
    ///   mentioning both `choiceDispatchKey` and explicit `choiceLength`.
    /// - All other [`UnsupportedReason`] variants use their `Debug` representation for
    ///   compact, unambiguous troubleshooting.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match &self.reason {
            // Provide a specialized message for choice dispatch failures, which can originate from
            // either dispatch keys or explicit `dfdl:choiceLength`.
            UnsupportedReason::UnsupportedChoiceDispatch => write!(
                f,
                "term '{}' uses unsupported choiceDispatchKey or explicit choiceLength",
                self.term_name
            ),
            // Fall back to debug formatting of the typed reason for all other diagnostics.
            other => write!(f, "term '{}' unsupported: {:?}", self.term_name, other),
        }
    }
}

/// Evaluates whether the schema subtree rooted at `root_id` satisfies `profile` contracts.
///
/// Performs a single static capability pass over the lowered Semantic IR subtree rooted at
/// `root_id`, verifying representation, framing, occurrence bounds, statement flags, simple-type
/// codecs, and choice dispatch strategies against the target [`BackendProfile`].
///
/// # Subtree Root Rules
///
/// - [`BackendProfile::FullInterpreter`]: Accepts any valid `root_id` provided
///   `SemanticSchema::verify_self_invariants` succeeds; `supported_term_count` equals the number of
///   unique reachable terms counted by `count_reachable_terms`.
/// - Restricted profiles (`PortableBinaryValidator`, `NativeJitDecoder`, `NativeJitEncoder`):
///   Require `root_id` to resolve to `SemanticTermKind::ComplexElement`. A `SimpleElement` root
///   fails with [`UnsupportedReason::UnsupportedLengthKind`], and a model-group or `GroupRef` root
///   fails with [`UnsupportedReason::MissingSemanticPlan`].
///
/// For [`BackendProfile::FullInterpreter`], `Supported` indicates verified structural
/// and lowered SIR completeness across terms reachable from `root_id` (not a claim of
/// exhaustive DFDL 1.0 runtime coverage).
///
/// # Arguments
///
/// * `schema` - Compiled and lowered [`SemanticSchema`] containing term arenas and plans.
/// * `root_id` - Arena [`NodeId`] of the root element whose subtree is analyzed.
/// * `profile` - Target [`BackendProfile`] contract to evaluate against.
///
/// # Returns
///
/// A [`CapabilityReport`] containing the aggregate [`CapabilityStatus`], number of supported
/// terms, required [`CapabilityGuard`] entries, and any [`CapabilityDiagnostic`] errors.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing and Unparsing)
#[must_use]
pub fn analyze_capability(
    schema: &SemanticSchema,
    root_id: NodeId,
    profile: BackendProfile,
) -> CapabilityReport {
    // Pre-initialize an optimistic report; errors or guards discovered below update `status`.
    let mut report = CapabilityReport {
        profile,
        root_term_id: root_id,
        status: CapabilityStatus::Supported,
        supported_term_count: 0,
        guards: Vec::new(),
        reasons: Vec::new(),
    };

    // Abort immediately if the caller supplied a dangling `NodeId` not present in the arena.
    let Some(root_term) = schema.semantic_term(root_id) else {
        report.status = CapabilityStatus::Unsupported;
        report.reasons.push(CapabilityDiagnostic {
            term_id: root_id,
            term_name: String::from("<missing>"),
            reason: UnsupportedReason::MissingTerm(root_id),
        });
        return report;
    };

    // The full interpreter supports any structurally valid SIR graph; validate schema-level
    // invariants and count unique reachable nodes from `root_id` rather than arena size.
    if matches!(profile, BackendProfile::FullInterpreter) {
        // Any structural or lowered-plan invariant error prevents interpreter execution.
        if schema.verify_self_invariants().is_err() {
            report.status = CapabilityStatus::Unsupported;
            report.reasons.push(CapabilityDiagnostic {
                term_id: root_id,
                term_name: root_term.name.local_name.clone(),
                reason: UnsupportedReason::MissingSemanticPlan(root_id),
            });
        } else {
            // Count only terms reachable from `root_id`, excluding orphaned arena entries.
            report.supported_term_count = count_reachable_terms(schema, root_id);
        }
        return report;
    }

    // Restricted backends (JIT and portable validator) require a complex element root; standalone
    // simple-element roots or model-group roots are rejected with explicit typed diagnostics.
    match &root_term.kind {
        // Top-level complex element is the sole valid entry point for restricted backends.
        SemanticTermKind::ComplexElement { .. } => {}
        SemanticTermKind::SimpleElement { .. } => {
            // Surface the root element's length kind (defaulting to `Implicit` if framing absent).
            let root_len_kind = schema
                .framing_plan(root_id)
                .map_or(LengthKind::Implicit, |f| f.length_kind);
            report.status = CapabilityStatus::Unsupported;
            report.reasons.push(CapabilityDiagnostic {
                term_id: root_id,
                term_name: root_term.name.local_name.clone(),
                reason: UnsupportedReason::UnsupportedLengthKind(root_len_kind),
            });
            return report;
        }
        // Sequence, Choice, and GroupRef terms cannot serve as standalone root elements.
        _ => {
            report.status = CapabilityStatus::Unsupported;
            report.reasons.push(CapabilityDiagnostic {
                term_id: root_id,
                term_name: root_term.name.local_name.clone(),
                reason: UnsupportedReason::MissingSemanticPlan(root_id),
            });
            return report;
        }
    }

    // Walk the reachable subtree in DFS order, collecting diagnostics and any JIT guards.
    let mut visiting = Vec::new();
    let mut reasons = Vec::new();
    let mut guards = Vec::new();
    let mut supported_term_count = 0usize;
    {
        let mut ctx = WalkState {
            schema,
            profile,
            reasons: &mut reasons,
            guards: &mut guards,
            supported_term_count: &mut supported_term_count,
        };
        walk_subtree(root_id, 0, true, false, &mut visiting, &mut ctx);
    }

    // Derive final status: any diagnostic forces `Unsupported`, otherwise guards yield
    // `SupportedWithGuards`, and clean subtrees yield `Supported`.
    report.reasons = reasons;
    report.guards = guards;
    report.supported_term_count = supported_term_count;
    report.status = if !report.reasons.is_empty() {
        // Any blocking diagnostic takes precedence even if earlier sibling branches emitted guards.
        CapabilityStatus::Unsupported
    } else if !report.guards.is_empty() {
        // No blocking diagnostics, but runtime guards (e.g. JIT choice filtering) are required.
        CapabilityStatus::SupportedWithGuards
    } else {
        // Unconditionally compatible across the entire analyzed subtree.
        CapabilityStatus::Supported
    };
    report
}

/// Evaluates whether a single direct choice branch `branch_id` satisfies `profile` contracts
/// (used by `dfdl-jit` partial choice filtering without duplicating common property checks).
///
/// Unlike [`analyze_capability`], this entry point accepts any valid branch term (element,
/// sequence, choice, or group reference) at depth `0` with `allow_framing = false` and
/// `is_choice_branch_root = true`, mirroring the branch-root framing and initiator rules applied
/// inside `walk_subtree` when probing individual choice branches.
///
/// # Preconditions & Branch Rules
///
/// - `branch_id` should reference a direct branch member of a `SemanticTermKind::Choice`.
/// - Because `allow_framing = false` is passed to `walk_subtree`, non-element branch roots reject
///   initiators, separators, and leading skips, whereas singular JIT element branch roots still
///   permit a 1-byte static initiator via `is_choice_branch_root = true`.
///
/// # Arguments
///
/// * `schema` - Compiled and lowered [`SemanticSchema`] containing the branch term.
/// * `branch_id` - Arena [`NodeId`] of the direct child term of a `SemanticTermKind::Choice`.
/// * `profile` - Target [`BackendProfile`] contract to evaluate for this branch.
///
/// # Returns
///
/// A [`CapabilityReport`] rooted at `branch_id` reflecting branch-level compatibility, guards,
/// and diagnostics.
///
/// # Normative References
///
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices)
#[must_use]
pub fn analyze_choice_branch_capability(
    schema: &SemanticSchema,
    branch_id: NodeId,
    profile: BackendProfile,
) -> CapabilityReport {
    // Initialize isolated traversal buffers for this single branch probe.
    let mut visiting = Vec::new();
    let mut reasons = Vec::new();
    let mut guards = Vec::new();
    let mut supported_term_count = 0usize;
    {
        let mut ctx = WalkState {
            schema,
            profile,
            reasons: &mut reasons,
            guards: &mut guards,
            supported_term_count: &mut supported_term_count,
        };
        // Branch roots disallow branch-level delimiters/skips (`allow_framing = false`) except for
        // singular 1-byte JIT initiators permitted when `is_choice_branch_root = true`.
        walk_subtree(branch_id, 0, false, true, &mut visiting, &mut ctx);
    }
    // Aggregate branch status from collected diagnostics and nested choice guards.
    let status = if !reasons.is_empty() {
        CapabilityStatus::Unsupported
    } else if !guards.is_empty() {
        CapabilityStatus::SupportedWithGuards
    } else {
        CapabilityStatus::Supported
    };
    CapabilityReport {
        profile,
        root_term_id: branch_id,
        status,
        supported_term_count,
        guards,
        reasons,
    }
}

/// Counts unique semantic terms reachable from `root_id` via an iterative DAG traversal.
///
/// Deduplicates shared subtrees referenced through multiple `GroupRef` nodes using a dynamically
/// sized `NodeId`-indexed visited table (`seen`) and safely ignores missing/dangling IDs. Used by
/// [`BackendProfile::FullInterpreter`] so detached arena terms are excluded from
/// `CapabilityReport::supported_term_count`.
///
/// # Arguments
///
/// * `schema` - Lowered [`SemanticSchema`] containing the term arena.
/// * `root_id` - Starting [`NodeId`] for reachability traversal.
///
/// # Returns
///
/// Number of distinct valid [`SemanticTerm`] nodes reachable from `root_id` (0 if `root_id` is
/// missing).
fn count_reachable_terms(schema: &SemanticSchema, root_id: NodeId) -> usize {
    // Growable bitset indexed by `NodeId.0` to visit each shared DAG node at most once.
    let mut seen = alloc::vec::Vec::new();
    let mut count = 0usize;
    let mut worklist = alloc::vec![root_id];
    while let Some(nid) = worklist.pop() {
        let idx = nid.0 as usize;
        // Expand `seen` on demand rather than pre-allocating for sparse/arbitrary node IDs.
        if idx >= seen.len() {
            seen.resize(idx.saturating_add(1), false);
        }
        // Skip nodes already counted along another `GroupRef` path.
        // `.unwrap_or(true)` defensively treats out-of-bounds slots as visited.
        if seen.get(idx).copied().unwrap_or(true) {
            continue;
        }
        // Ignore dangling references defensively without panicking.
        let Some(term) = schema.semantic_term(nid) else {
            continue;
        };
        // Mark this node visited before expanding its children so shared DAG nodes count once.
        if let Some(flag) = seen.get_mut(idx) {
            *flag = true;
        }
        // Saturating addition avoids arithmetic overflow on pathological/fuzzed arenas.
        count = count.saturating_add(1);
        // Push outgoing structural edges onto the iterative DFS stack.
        match &term.kind {
            // Simple elements have no structural children.
            SemanticTermKind::SimpleElement { .. } => {}
            // Complex elements wrap a single child model group (`Sequence` or `Choice`).
            SemanticTermKind::ComplexElement { child_id, .. } => worklist.push(*child_id),
            // Sequences expand every member term in the sequence body.
            SemanticTermKind::Sequence(seq) => {
                worklist.extend(seq.members.iter().map(|m| m.member_id));
            }
            // Choices expand every alternative branch term.
            SemanticTermKind::Choice(ch) => {
                worklist.extend(ch.branches.iter().map(|b| b.branch_id));
            }
            // Group references point directly to their target group term; `seen` breaks cycles.
            SemanticTermKind::GroupRef(gr) => worklist.push(gr.immediate_target),
        }
    }
    count
}

/// Mutable traversal context threaded through recursive subtree capability checks.
///
/// Holds a read-only reference to the lowered schema and target [`BackendProfile`], plus mutable
/// accumulators for diagnostics, runtime guards, and supported term counts.
///
/// During JIT `Choice` probing in [`walk_subtree`], an ephemeral `WalkState` (`trial_state`) is
/// constructed per branch so failed branches can be discarded or turned into a
/// [`CapabilityGuard::PartialChoiceBranchFiltering`] without mutating the parent accumulators.
struct WalkState<'a> {
    /// Lowered Semantic IR schema under inspection.
    schema: &'a SemanticSchema,
    /// Target backend profile governing all term and codec checks.
    profile: BackendProfile,
    /// Diagnostic sink populated with term-level incompatibility reasons.
    reasons: &'a mut Vec<CapabilityDiagnostic>,
    /// Guard sink populated when a construct (such as partial JIT choice filtering) is
    /// conditionally supported.
    guards: &'a mut Vec<CapabilityGuard>,
    /// Running count of subtree terms that passed compatibility verification.
    supported_term_count: &'a mut usize,
}

impl WalkState<'_> {
    /// Returns `true` when [`Self::profile`] targets either native Cranelift JIT backend
    /// (`NativeJitDecoder` or `NativeJitEncoder`).
    fn is_jit(&self) -> bool {
        matches!(
            self.profile,
            BackendProfile::NativeJitDecoder | BackendProfile::NativeJitEncoder
        )
    }

    /// Appends a [`CapabilityDiagnostic`] for `term_id` and `name` with the given `reason`.
    ///
    /// # Arguments
    ///
    /// * `term_id` - Offending term [`NodeId`].
    /// * `name` - Human-readable label (local name, `"<missing>"`, or `"<cycle>"`).
    /// * `reason` - Typed [`UnsupportedReason`] explaining the incompatibility.
    fn push_reason(&mut self, term_id: NodeId, name: &str, reason: UnsupportedReason) {
        self.reasons.push(CapabilityDiagnostic {
            term_id,
            term_name: String::from(name),
            reason,
        });
    }
}

/// Validates term-level properties, framing, statements, and element multiplicity shared across
/// all restricted execution profiles (`PortableBinaryValidator`, `NativeJitDecoder`,
/// `NativeJitEncoder`).
///
/// Enforces static `byteOrder`/`encoding`/`length`, absence of layers, escape schemes, asserts,
/// discriminators, variables, hidden groups, trailing skips, terminators, `parseUnparsePolicy`
/// asymmetries, and profile-specific rules for initiators, facets, bit order, and array bounds.
///
/// # Arguments
///
/// * `term` - Lowered [`SemanticTerm`] being validated.
/// * `allow_framing` - `true` for element terms (where initiators and leading skips may be
///   checked), `false` for non-element terms (sequences, choices, group refs) which reject all
///   separators, initiators, and leading skip bits.
/// * `is_choice_branch_root` - `true` when `term` is the direct root of a `Choice` branch;
///   controls JIT 1-byte static initiator eligibility and forbids repeated validator branch roots.
/// * `state` - Shared mutable traversal state receiving diagnostics on failure.
///
/// # Returns
///
/// `true` if `term` satisfies all common profile constraints; `false` after pushing exactly one
/// [`CapabilityDiagnostic`] onto `state.reasons`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Asserts)
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (Discriminators)
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (Variables)
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (Escape Schemes)
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Nillable Elements)
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Representation Properties)
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Skips, Delimiters)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCountKind`)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (`dfdlx:layer`)
fn check_common_term(
    term: &SemanticTerm,
    allow_framing: bool,
    is_choice_branch_root: bool,
    state: &mut WalkState<'_>,
) -> bool {
    let label = term.name.local_name.as_str();
    let analysis = &term.analysis;
    let framing = &term.framing;
    let sf = term.stmt_flags;

    // Restricted profiles require statically known byte order, encoding, and length properties
    // rather than runtime XPath expressions.
    // Restricted profiles only support static byte order (`bigEndian` or `littleEndian`).
    // Dynamic expressions like `{ ../endian }` are rejected upfront.
    if framing.has_dynamic_byte_order {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::DynamicPropertyOrExpression("byteOrder"),
        );
        return false;
    }
    // Restricted profiles require static `dfdl:encoding` expressions cannot change per-occurrence.
    if framing.has_dynamic_encoding {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::DynamicPropertyOrExpression("encoding"),
        );
        return false;
    }
    // Dynamic `dfdl:length` expressions (for example `{ ../len }`) prevent static offset layout.
    if framing.has_dynamic_length {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::DynamicPropertyOrExpression("length"),
        );
        return false;
    }
    // `dfdlx:layer` stream transformations require full interpreter layer orchestration.
    if analysis.local_effects.contains(EffectFlags::HAS_LAYER) {
        state.push_reason(term.id, label, UnsupportedReason::LayerTransformUnsupported);
        return false;
    }
    // `dfdl:escapeSchemeRef` is only supported by the full text/unparser engine.
    if framing.has_escape_scheme {
        state.push_reason(term.id, label, UnsupportedReason::EscapeSchemeUnsupported);
        return false;
    }
    // Reject any local or propagated DFDL assert/discriminator statements.
    // Check both raw `stmt_flags` and lowered `local_effects` so inherited/nested flags are caught.
    if sf.has_pattern_asserts()
        || sf.has_expr_asserts()
        || sf.has_pattern_discriminator()
        || sf.has_expr_discriminator()
        || analysis
            .local_effects
            .contains(EffectFlags::HAS_ASSERTS_OR_DISCRIMINATORS)
    {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::UnsupportedStatement("assert/discriminator"),
        );
        return false;
    }
    // Reject any DFDL variable mutation or scoped variable instance creation.
    // Variable state threading is incompatible with stateless validation and JIT codegen.
    if sf.has_set_variables()
        || sf.has_new_variable_instances()
        || analysis.local_effects.intersects(
            EffectFlags::NONE
                .union(EffectFlags::HAS_SET_VARIABLE)
                .union(EffectFlags::HAS_NEW_VARIABLE_INSTANCE),
        )
    {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::UnsupportedStatement("variables"),
        );
        return false;
    }
    // Trailing skip bits and terminators break fixed-offset layout assumptions.
    // (`leading_skip_bits` is checked separately below based on element vs group context.)
    if framing.trailing_skip_bits > 0 || !framing.terminator.is_none() {
        state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
        return false;
    }
    // Hidden groups (`dfdl:hiddenGroupRef`) require infoset omission and IVC/OVC handling.
    if framing.is_hidden {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::UnsupportedStatement("hiddenGroupRef"),
        );
        return false;
    }
    // Asymmetric parse-only or unparse-only policies are handled exclusively by FullInterpreter.
    if framing.parse_unparse_policy != ParseUnparsePolicy::Both {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::UnsupportedStatement("parseUnparsePolicy"),
        );
        return false;
    }
    // Cranelift JIT backends do not implement `dfdlx:repType` logical/wire translation.
    if state.is_jit() && analysis.local_effects.contains(EffectFlags::HAS_REP_TYPE) {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::UnsupportedStatement("repType"),
        );
        return false;
    }
    // Non-element terms (`allow_framing == false`) disallow separators, initiators, and leading
    // skips; element terms (`allow_framing == true`) disallow separators (sequences handle them).
    if !allow_framing {
        // Group refs, sequences, choices, and choice branch roots cannot introduce extra framing.
        if !framing.separator.is_none() || !framing.initiator.is_none() || framing.leading_skip_bits > 0 {
            state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
            return false;
        }
    } else if !framing.separator.is_none() {
        // Only sequence model groups may define `dfdl:separator`; reject stray separators on elements.
        state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
        return false;
    }

    // PortableBinaryValidator enforces supported XSD restriction facets (enumerations/ranges
    // only; regex patterns, string length, digit facets, and unions are rejected).
    if !state.is_jit() {
        if let SemanticTermKind::SimpleElement {
            simple_type,
            validation,
            ..
        } = &term.kind
        {
            // Inspect lowered validation constraints when present; JIT skips facet validation here.
            let has_unsupported_facets = validation
                .constraints
                .as_deref()
                .is_some_and(super::validation::LoweredValidationConstraints::has_unsupported_simple_facets);
            if has_unsupported_facets {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::UnsupportedSimpleType(*simple_type),
                );
                return false;
            }
        }
    }

    // Perform element-specific checks (occurrence multiplicity, nil handling, valueCalc,
    // bit order, content boundary, and element initiator rules).
    if let Some((occ, is_nillable, is_complex)) = match &term.kind {
        // Scalar leaf element (`is_complex = false`).
        SemanticTermKind::SimpleElement {
            is_nillable,
            occurrence,
            ..
        } => Some((occurrence, *is_nillable, false)),
        // Complex container element (`is_complex = true`).
        SemanticTermKind::ComplexElement {
            is_nillable,
            occurrence,
            ..
        } => Some((occurrence, *is_nillable, true)),
        // Sequences, choices, and group refs do not carry element occurrence/valueCalc rules here.
        _ => None,
    } {
        // Only singular (`1..1`) or statically fixed-count arrays (`minOccurs == maxOccurs > 1`
        // with `Fixed` or `Implicit` occursCountKind) are eligible.
        let count_ok = if occ.min_occurs == 1 && occ.max_occurs == Some(1) {
            // Scalar singleton element (cardinality 1).
            Some(1usize)
        } else if occ.min_occurs > 1
            && occ.max_occurs == Some(occ.min_occurs)
            && matches!(
                occ.occurs_count_kind,
                OccursCountKind::Fixed | OccursCountKind::Implicit
            )
        {
            // Statically sized fixed array where lower and upper XSD bounds match exactly.
            Some(occ.min_occurs)
        } else {
            // Variable, unbounded, parsed, or expression-driven multiplicity cannot use fixed layout.
            None
        };
        // Reject `nillable="true"` elements because nil representation / nil-value checks are
        // outside the restricted fixed-layout contract.
        if is_nillable {
            state.push_reason(term.id, label, UnsupportedReason::NillableUnsupported);
            return false;
        }
        // Reject optional (`minOccurs=0`), unbounded (`maxOccurs=None`), or expression-counted arrays.
        let Some(count) = count_ok else {
            state.push_reason(term.id, label, UnsupportedReason::VariableOrDynamicOccurs);
            return false;
        };
        if state.is_jit() {
            // Enforce JIT array cardinality caps separately for complex vs scalar elements.
            let cap = if is_complex {
                JIT_MAX_COMPLEX_ARRAY
            } else {
                JIT_MAX_SCALAR_ARRAY
            };
            if count > cap {
                state.push_reason(term.id, label, UnsupportedReason::VariableOrDynamicOccurs);
                return false;
            }
            // Repeated scalar elements in JIT cannot carry per-occurrence leading skip bits.
            if count > 1 && !is_complex && framing.leading_skip_bits > 0 {
                state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
                return false;
            }
        } else if count > 1 && is_choice_branch_root {
            // Portable validator requires a singular element at direct choice branch roots.
            state.push_reason(term.id, label, UnsupportedReason::VariableOrDynamicOccurs);
            return false;
        }

        // Reject `dfdl:inputValueCalc` and `dfdl:outputValueCalc` computed elements.
        if analysis.local_effects.intersects(
            EffectFlags::NONE
                .union(EffectFlags::HAS_OUTPUT_VALUE_CALC)
                .union(EffectFlags::HAS_INPUT_VALUE_CALC),
        ) {
            state.push_reason(
                term.id,
                label,
                UnsupportedReason::DynamicPropertyOrExpression("valueCalc"),
            );
            return false;
        }
        // Cranelift JIT requires MSB-first bit numbering across all elements.
        if state.is_jit() && framing.bit_order != BitOrder::MostSignificantBitFirst {
            state.push_reason(term.id, label, UnsupportedReason::UnsupportedByteOrBitOrder);
            return false;
        }
        // Allow only fixed-bit, fixed-char, explicit-unspecified, or implicit content boundaries;
        // delimited or pattern-bounded content is rejected.
        // Note: `FixedChars(_)` is subsequently constrained to plain byte-aligned text by
        // `check_simple_codec` (`PhysicalCodecPlan::TextString`).
        if !matches!(
            framing.content_boundary,
            ContentBoundary::FixedBits(_)
                | ContentBoundary::FixedChars(_)
                | ContentBoundary::ExplicitUnspecified
                | ContentBoundary::Implicit
        ) {
            state.push_reason(
                term.id,
                label,
                UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
            );
            return false;
        }
        // Initiators are forbidden everywhere except singular JIT choice-branch roots carrying a
        // 1-byte static delimiter (used for sequential choice tag matching).
        let init_ok = match framing.initiator {
            DelimiterKind::None => true,
            DelimiterKind::Static(sd_id) => {
                if state.is_jit() {
                    // Only a singular direct choice branch root with a 1-byte static initiator is
                    // accepted by `dfdl-jit` sequential tag dispatch.
                    count == 1
                        && is_choice_branch_root
                        && state
                            .schema
                            .static_delim(sd_id)
                            .is_some_and(|sd| sd.raw.len() == 1)
                } else {
                    false
                }
            }
            // Dynamic initiator expressions require runtime delimiter scanning.
            DelimiterKind::Dynamic => false,
        };
        if !init_ok {
            state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
            return false;
        }
    }

    true
}

/// Validates a simple element's lowered [`PhysicalCodecPlan`] against the active
/// [`BackendProfile`].
///
/// Checks codec-specific invariants such as static length/byte-order, JIT MSB-first bit order,
/// integer and boolean `[1..=64]` bit-width limits, IEEE-754 float representation, byte-aligned
/// fixed-length hex/text strings, and validator-only `dfdlx:repType` wire delegation.
///
/// # Edge Cases & Codec Guarantees
///
/// - `BinaryStandardInt`: defaults implicit bit widths from the XSD integer type (`8`/`16`/`32`/`64`)
///   and rejects `0`-bit or `> 64`-bit fields.
/// - `BinaryFloat`: rejects non-IEEE representations and rejects JIT fields with `alignment_bits > 8`.
/// - `BinaryBoolean`: defaults implicit bit width to `32` and requires `1..=64` bits.
/// - `TextString`: allows `EncodingKind::Utf8` (with fixed byte length) only on JIT; restricts
///   `PortableBinaryValidator` to `EncodingKind::Ascii`.
/// - `RepType`: unwraps `rep_simple_type` (falling back to `simple_type`) and recursively checks
///   the underlying binary `wire_plan`.
///
/// # Arguments
///
/// * `term` - Lowered simple element [`SemanticTerm`].
/// * `simple_type` - Logical [`DfdlSimpleType`] of the element (or effective wire type when
///   recursing from `PhysicalCodecPlan::RepType`).
/// * `framing` - Resolved [`FramingPlan`] for `term`.
/// * `codec` - Lowered [`PhysicalCodecPlan`] under inspection.
/// * `state` - Shared mutable traversal state receiving diagnostics on failure.
///
/// # Returns
///
/// `true` if `codec` is supported on `state.profile`; `false` after pushing a
/// [`CapabilityDiagnostic`] (or implicitly returning `false` on mismatched float/boolean edge
/// conditions).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Simple Types)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Binary Integer)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Float)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Boolean)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Binary HexBinary)
fn check_simple_codec(
    term: &SemanticTerm,
    simple_type: DfdlSimpleType,
    framing: &FramingPlan,
    codec: &PhysicalCodecPlan,
    state: &mut WalkState<'_>,
) -> bool {
    let label = term.name.local_name.as_str();
    let is_jit = state.is_jit();

    match codec {
        // Standard fixed-width binary integer types (`xs:byte`..`xs:unsignedLong`, 1..=64 bits).
        PhysicalCodecPlan::BinaryStandardInt {
            explicit_bits,
            dynamic_length,
            bit_order,
            byte_order,
            ..
        } => {
            // Reject runtime expressions on integer length or endianness.
            if *dynamic_length || !byte_order.is_static() {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::DynamicPropertyOrExpression("length/byteOrder"),
                );
                return false;
            }
            // JIT only supports big-endian bit numbering inside sub-byte/word fields.
            if is_jit && *bit_order != BitOrder::MostSignificantBitFirst {
                state.push_reason(term.id, label, UnsupportedReason::UnsupportedByteOrBitOrder);
                return false;
            }
            // Map standard XSD integer types to their implicit DFDL 1.0 bit widths (8/16/32/64).
            let default_bits = match simple_type {
                DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => 8,
                DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => 16,
                DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => 32,
                DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => 64,
                // Non-standard integer subtypes (e.g., `xs:integer` / `xs:nonNegativeInteger`)
                // belong to `BinaryDecimalOrBigInt` and are unsupported here.
                _ => {
                    state.push_reason(term.id, label, UnsupportedReason::UnsupportedSimpleType(simple_type));
                    return false;
                }
            };
            // Verify explicit or implicit bit width lies within `[1..=64]`.
            let bits = explicit_bits.unwrap_or(default_bits);
            if bits == 0 || bits > 64 {
                state.push_reason(term.id, label, UnsupportedReason::UnsupportedSimpleType(simple_type));
                return false;
            }
            true
        }
        // IEEE-754 single (`xs:float`, 32-bit) and double (`xs:double`, 64-bit) binary floats.
        PhysicalCodecPlan::BinaryFloat {
            float_rep,
            dynamic_length,
            bit_order,
            byte_order,
            ..
        } => {
            // Only static IEEE-754 binary floats with static byte order are supported.
            if !matches!(float_rep, RuntimeValue::Static(BinaryFloatRep::Ieee))
                || *dynamic_length
                || !byte_order.is_static()
            {
                state.push_reason(term.id, label, UnsupportedReason::UnsupportedSimpleType(simple_type));
                return false;
            }
            // JIT requires MSB-first bit ordering for floating-point bit extraction.
            if is_jit && *bit_order != BitOrder::MostSignificantBitFirst {
                state.push_reason(term.id, label, UnsupportedReason::UnsupportedByteOrBitOrder);
                return false;
            }
            // JIT rejects multi-byte alignment constraints on binary float fields.
            if framing.alignment_bits > 8 && is_jit {
                state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
                return false;
            }
            // Confirm logical XSD type is strictly `Float` or `Double`.
            matches!(simple_type, DfdlSimpleType::Float | DfdlSimpleType::Double)
        }
        // Fixed-width binary boolean representation (`dfdl:binaryBooleanTrueRep`/`FalseRep`).
        PhysicalCodecPlan::BinaryBoolean {
            explicit_bits,
            dynamic_length,
            bit_order,
            byte_order,
            ..
        } => {
            // Binary booleans require static length and byte order, plus MSB-first on JIT.
            if *dynamic_length || !byte_order.is_static() {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::DynamicPropertyOrExpression("length/byteOrder"),
                );
                return false;
            }
            if is_jit && *bit_order != BitOrder::MostSignificantBitFirst {
                state.push_reason(term.id, label, UnsupportedReason::UnsupportedByteOrBitOrder);
                return false;
            }
            // Default boolean width is 32 bits when implicit; accept `[1..=64]` bit widths.
            let bits = explicit_bits.unwrap_or(32);
            bits > 0 && bits <= 64
        }
        // Fixed-length binary `xs:hexBinary` byte slice.
        PhysicalCodecPlan::BinaryHex {
            explicit_bits,
            dynamic_length,
            ..
        } => {
            // Binary hexBinary must have a statically known, whole-byte explicit bit length.
            if *dynamic_length || explicit_bits.is_none() {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
                );
                return false;
            }
            // Reject sub-byte hex fields because restricted profiles store hex bytes directly.
            if explicit_bits.is_some_and(|b| !b.is_multiple_of(8)) {
                state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
                return false;
            }
            true
        }
        // Fixed-byte plain text string (`xs:string` without padding, trimming, or truncation).
        PhysicalCodecPlan::TextString {
            encoding,
            fixed_bit_length,
            is_plain_raw_text,
            ..
        } => {
            // Text strings are restricted to plain raw text (no trim/pad/truncation/error-policy)
            // with static encoding and a fixed whole-byte bit length.
            if !*is_plain_raw_text || !encoding.is_static() || fixed_bit_length.is_none() {
                state.push_reason(term.id, label, UnsupportedReason::NonBinaryRepresentation);
                return false;
            }
            // PortableBinaryValidator only handles ASCII fixed strings (JIT also allows UTF-8 bytes).
            if !is_jit && !matches!(encoding, RuntimeValue::Static(EncodingKind::Ascii)) {
                state.push_reason(term.id, label, UnsupportedReason::NonBinaryRepresentation);
                return false;
            }
            // Require byte-aligned fixed string bit lengths (`% 8 == 0`).
            if fixed_bit_length.is_some_and(|b| !b.is_multiple_of(8)) {
                state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
                return false;
            }
            true
        }
        // `dfdlx:repType` enumeration/mapping backed by a physical wire codec.
        PhysicalCodecPlan::RepType {
            rep_simple_type,
            wire_plan,
            ..
        } => {
            // `dfdlx:repType` is supported only on the portable validator over binary wire codecs.
            if is_jit {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::UnsupportedStatement("repType"),
                );
                return false;
            }
            // Reject text-represented `repType` wrappers.
            if framing.representation != Representation::Binary {
                state.push_reason(term.id, label, UnsupportedReason::NonBinaryRepresentation);
                return false;
            }
            // Recursively verify the underlying wire codec using `rep_simple_type` when present.
            let wire_st = rep_simple_type.unwrap_or(simple_type);
            check_simple_codec(term, wire_st, framing, wire_plan, state)
        }
        // All remaining binary packed/BCD/calendar/string and formatted text codecs require the
        // full interpreter:
        // - `BinaryDecimalOrBigInt` / `BinaryPacked` / `BinaryBcd`: arbitrary-precision or zoned/packed arithmetic.
        // - `BinaryCalendar` / `TextCalendar`: calendar pattern formatting and timezone normalization.
        // - `BinaryString`: length-prefixed or non-raw binary string framing.
        // - `TextNumber` / `TextBoolean` / `TextHexBinary`: lexical parsing, number patterns, and text booleans.
        PhysicalCodecPlan::BinaryDecimalOrBigInt { .. }
        | PhysicalCodecPlan::BinaryPacked { .. }
        | PhysicalCodecPlan::BinaryBcd { .. }
        | PhysicalCodecPlan::BinaryCalendar { .. }
        | PhysicalCodecPlan::BinaryString { .. }
        | PhysicalCodecPlan::TextNumber { .. }
        | PhysicalCodecPlan::TextBoolean { .. }
        | PhysicalCodecPlan::TextCalendar { .. }
        | PhysicalCodecPlan::TextHexBinary { .. } => {
            state.push_reason(
                term.id,
                label,
                UnsupportedReason::UnsupportedSimpleType(simple_type),
            );
            false
        }
    }
}

/// Checks whether a `SemanticTermKind::Choice` dispatch plan is eligible for
/// [`BackendProfile::PortableBinaryValidator`].
///
/// The portable validator requires `ChoiceParseDispatch::Direct` with a non-constant
/// `dfdl:choiceDispatchKey`, `i128`-parseable exact branch keys, and either a precomputed
/// fixed-offset lookahead or a parsed backward-referencing single-target path expression.
///
/// # Arguments
///
/// * `term_id` - Arena [`NodeId`] of the choice term.
/// * `choice_plan` - Lowered [`ChoicePlan`] describing dispatch strategy and branches.
/// * `state` - Shared traversal state providing access to `schema` expression plans.
///
/// # Returns
///
/// `true` if `PortableBinaryValidator` can dispatch the choice deterministically; `false`
/// otherwise (the caller emits [`UnsupportedReason::UnsupportedChoiceDispatch`]).
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Properties)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
fn check_choice_dispatch_validator(
    term_id: NodeId,
    choice_plan: &ChoicePlan,
    state: &mut WalkState<'_>,
) -> bool {
    match &choice_plan.parse_dispatch {
        ChoiceParseDispatch::Direct {
            exact_keys,
            is_constant_dispatch_key,
            lookahead,
            ..
        } => {
            // Reject constant dispatch keys because branch selection cannot vary with input data.
            if *is_constant_dispatch_key {
                return false;
            }
            // Validator compares dispatch tags as parsed `i128` integers; reject non-numeric keys.
            if !exact_keys.keys().all(|k| k.trim().parse::<i128>().is_ok()) {
                return false;
            }
            // Fast lookahead dispatch needs no AST path traversal at runtime.
            if lookahead.is_some() {
                return true;
            }
            // Otherwise require a fully parsed `ChoiceDispatchKey` expression referencing exactly
            // one previously parsed single-target infoset node (no forward/unknown/unparsed deps).
            // Locate the lowered `ExprOrigin::ChoiceDispatchKey` entry for this choice term.
            state
                .schema
                .expr_plan(term_id)
                .into_iter()
                .flat_map(|ep| ep.expr_ids.iter().copied())
                .filter_map(|eid| state.schema.expr_entry(eid))
                .find(|entry| entry.origin == ExprOrigin::ChoiceDispatchKey)
                .is_some_and(|entry| {
                    let deps = &entry.deps;
                    // Verify static analyzability: parsed AST, backward-only dependency, zero
                    // unknown/unparsed subexpressions, and unambiguous single-target path reference.
                    entry.parsed
                        && !deps.has_forward_path_dep
                        && !deps.has_unknown_path_dep
                        && !deps.has_unparsed_subexpr
                        && deps.path_refs.len() == 1
                        && deps
                            .path_refs
                            .first()
                            .is_some_and(|pr| pr.target_nodes.len() == 1)
                })
        }
        // Sequential speculative branch parsing is unsupported on PortableBinaryValidator.
        ChoiceParseDispatch::Sequential { .. } => false,
    }
}

/// Recursively verifies capability eligibility across the lowered SIR subtree rooted at
/// `node_id`.
///
/// Guards against graph cycles and depth overflow (`MAX_COMPILE_GRAPH_DEPTH`), delegates shared
/// term property checks to [`check_common_term`], dispatches kind-specific checks for elements,
/// sequences, choices, and group references, and increments `state.supported_term_count` for each
/// fully verified term visit.
///
/// # Arguments
///
/// * `node_id` - Current [`NodeId`] being visited.
/// * `depth` - 0-based recursion depth from the analysis root.
/// * `is_root_elem` - `true` only on the top-level complex element passed to
///   [`analyze_capability`].
/// * `is_choice_branch_root` - `true` when `node_id` is a direct child of a `Choice`.
/// * `visiting` - Active DFS ancestor stack used to detect graph cycles.
/// * `state` - Shared mutable [`WalkState`] collecting diagnostics, guards, and term counts.
///
/// # Returns
///
/// `true` when the subtree rooted at `node_id` is compatible (possibly with [`CapabilityGuard`]s
/// recorded in `state.guards`); `false` if one or more blocking diagnostics were recorded.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequences)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices)
fn walk_subtree(
    node_id: NodeId,
    depth: usize,
    is_root_elem: bool,
    is_choice_branch_root: bool,
    visiting: &mut Vec<NodeId>,
    state: &mut WalkState<'_>,
) -> bool {
    // Reject cyclic schemas and excessively deep graphs before indexing into the arena.
    if depth > MAX_COMPILE_GRAPH_DEPTH || visiting.contains(&node_id) {
        state.push_reason(node_id, "<cycle>", UnsupportedReason::GraphCycleOrDepth);
        return false;
    }
    // Look up the SemanticTerm node; dangling IDs emit `MissingTerm` and abort this branch.
    let Some(term) = state.schema.semantic_term(node_id) else {
        state.push_reason(node_id, "<missing>", UnsupportedReason::MissingTerm(node_id));
        return false;
    };

    // Only element terms may carry framing properties such as initiators or leading skips.
    let is_element = matches!(
        term.kind,
        SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. }
    );
    // Run shared property/statement/occurrence validation before descending into child nodes.
    if !check_common_term(term, is_element, is_choice_branch_root, state) {
        return false;
    }

    let framing = &term.framing;

    // Push `node_id` onto the active DFS stack while traversing children; popped before return.
    visiting.push(node_id);
    let next_depth = depth.saturating_add(1);
    let ok = match &term.kind {
        // Complex element delegates recursively to its single child model group (`child_id`).
        SemanticTermKind::ComplexElement { child_id, .. } => {
            if !is_root_elem && is_choice_branch_root && state.is_jit() {
                // Valid choice branch complex element root.
            }
            // Children of a complex element are no longer root elements or choice-branch roots.
            walk_subtree(*child_id, next_depth, false, false, visiting, state)
        }
        // Simple element leaf verifies its lowered physical wire codec.
        SemanticTermKind::SimpleElement {
            simple_type, codec, ..
        } => check_simple_codec(term, *simple_type, framing, codec, state),
        SemanticTermKind::Sequence(seq_plan) => {
            // Restricted profiles only support ordered sequences; still inspect all members so
            // callers receive complete diagnostics across the sequence body.
            let mut all_ok = if seq_plan.kind != SequenceKind::Ordered {
                state.push_reason(
                    node_id,
                    &term.name.local_name,
                    UnsupportedReason::UnorderedSequenceUnsupported,
                );
                false
            } else {
                true
            };
            // Traverse every member even if an earlier sibling failed so diagnostics are complete.
            for m in &seq_plan.members {
                // Any invalid member invalidates the enclosing sequence without short-circuiting.
                if !walk_subtree(m.member_id, next_depth, false, false, visiting, state) {
                    all_ok = false;
                }
            }
            all_ok
        }
        SemanticTermKind::Choice(choice_plan) => {
            // Explicit `dfdl:choiceLength` requires buffered choice framing unsupported on
            // restricted profiles.
            if framing.explicit_bits().is_some() {
                state.push_reason(
                    node_id,
                    &term.name.local_name,
                    UnsupportedReason::UnsupportedChoiceDispatch,
                );
                // Pop `node_id` before early return to keep the active DFS stack balanced.
                visiting.pop();
                return false;
            }
            if state.is_jit() {
                // Verify choice dispatch mode (sequential or 8-bit MSB-first lookahead) is
                // compatible with JIT tag dispatch.
                if !choice_plan.is_jit_dispatch_compatible() {
                    state.push_reason(
                        node_id,
                        &term.name.local_name,
                        UnsupportedReason::UnsupportedChoiceDispatch,
                    );
                    false
                } else {
                    // JIT accepts a choice if at least one branch satisfies layout rules
                    // (matching JitRecordLayout's per-branch filtering behavior).
                    let mut any_branch_ok = false;
                    let mut skipped_branches = 0usize;
                    let mut first_branch_reasons = Vec::new();
                    for b in &choice_plan.branches {
                        // JIT choice tag dispatch requires a single-byte tag and no key ranges.
                        if b.has_key_ranges || b.single_byte_tag.is_none() {
                            skipped_branches = skipped_branches.saturating_add(1);
                            continue;
                        }
                        // Probe each branch in an isolated `trial_state` so failed branches do not
                        // pollute `state.reasons` or `state.guards` if another branch succeeds.
                        let mut trial_reasons = Vec::new();
                        let mut trial_guards = Vec::new();
                        let mut trial_count = 0usize;
                        let mut trial_state = WalkState {
                            schema: state.schema,
                            profile: state.profile,
                            reasons: &mut trial_reasons,
                            guards: &mut trial_guards,
                            supported_term_count: &mut trial_count,
                        };
                        // Branch roots start with `is_root_elem = false` and
                        // `is_choice_branch_root = true` so 1-byte JIT initiators are allowed.
                        if walk_subtree(b.branch_id, next_depth, false, true, visiting, &mut trial_state) {
                            // Merge accepted branch counts and any nested choice guards into state.
                            any_branch_ok = true;
                            *state.supported_term_count =
                                state.supported_term_count.saturating_add(trial_count);
                            state.guards.extend(trial_guards);
                        } else {
                            // Record skipped count and retain only the first failure's diagnostics
                            // in case every branch ends up rejected.
                            skipped_branches = skipped_branches.saturating_add(1);
                            if first_branch_reasons.is_empty() {
                                first_branch_reasons = trial_reasons;
                            }
                        }
                    }
                    // Emit an explicit guard when some branches were skipped so the JIT driver falls
                    // back to the interpreter for unmatched/skipped tags.
                    if any_branch_ok && skipped_branches > 0 {
                        state.guards.push(CapabilityGuard::PartialChoiceBranchFiltering {
                            choice_term_id: node_id,
                            skipped_branches,
                        });
                    }
                    // If zero branches succeeded, propagate the first branch failure diagnostics (or
                    // a generic `UnsupportedChoiceDispatch` when all branches failed tag prechecks).
                    if !any_branch_ok {
                        if first_branch_reasons.is_empty() {
                            state.push_reason(
                                node_id,
                                &term.name.local_name,
                                UnsupportedReason::UnsupportedChoiceDispatch,
                            );
                        } else {
                            state.reasons.extend(first_branch_reasons);
                        }
                        false
                    } else {
                        true
                    }
                }
            } else if !check_choice_dispatch_validator(node_id, choice_plan, state) {
                // Validator requires `i128`-keyed direct dispatch with safe backward/lookahead deps.
                state.push_reason(
                    node_id,
                    &term.name.local_name,
                    UnsupportedReason::UnsupportedChoiceDispatch,
                );
                false
            } else {
                // PortableBinaryValidator requires at least one branch and every branch to pass.
                // An empty `branches` slice yields `all_ok = false` defensively.
                let mut all_ok = !choice_plan.branches.is_empty();
                for b in &choice_plan.branches {
                    // Each direct choice branch starts as a choice-branch root (`is_choice_branch_root = true`)
                    // so validator rejects repeated arrays at the branch boundary.
                    if !walk_subtree(b.branch_id, next_depth, false, true, visiting, state) {
                        all_ok = false;
                    }
                }
                all_ok
            }
        }
        SemanticTermKind::GroupRef(gref) => {
            // Short-circuit transparent `GroupRef` chains directly to `ultimate_target`; otherwise
            // step to `immediate_target` so intermediate framing/effects are checked.
            let eff_target = if gref.is_transparent {
                gref.ultimate_target
            } else {
                gref.immediate_target
            };
            // Preserve `is_choice_branch_root` across group references so a choice branch wrapping
            // a group ref retains branch-root initiator/multiplicity semantics.
            walk_subtree(eff_target, next_depth, false, is_choice_branch_root, visiting, state)
        }
    };
    // Remove `node_id` from the active ancestor stack so sibling DAG references remain valid.
    visiting.pop();
    // Only credit `node_id` toward `supported_term_count` if its entire subtree succeeded.
    if ok {
        *state.supported_term_count = state.supported_term_count.saturating_add(1);
    }
    ok
}

/// Unit tests verifying [`analyze_capability`] across [`BackendProfile`] contracts, diagnostic
/// emission, partial JIT choice guards, and DAG-aware reachable term counting.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{
        AlignmentKind, AlignmentUnits, CompiledAssert, CompiledElement, CompiledSequence,
        CompiledType, FailureType, ResolvedProperties, TermKind, TestKind,
    };
    use crate::types::QName;

    /// Verifies that a clean fixed-binary schema is `Supported` across `FullInterpreter`,
    /// `NativeJitDecoder`, and `PortableBinaryValidator`, while a schema containing an expression
    /// assert and an unordered sequence is `Unsupported` with both structured diagnostics.
    #[test]
    fn test_capability_profiles_fixed_binary_vs_unsupported_features() {
        // Shared baseline binary framing properties: 1-bit aligned implicit-length binary terms.
        let bin_props = ResolvedProperties {
            representation: Representation::Binary,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            alignment_kind: AlignmentKind::Manual,
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };

        // 1. Clean fixed-binary packet: Supported by FullInterpreter, NativeJitDecoder, PortableBinaryValidator.
        // Arrange: build `root -> seq -> tag (xs:unsignedInt)`.
        let mut b = SchemaBuilder::new();
        // Add a scalar 32-bit unsigned integer leaf element with implicit binary length.
        let f_id = b
            .add_term_with_props(
                QName::local("tag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tag"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Wrap `tag` inside an ordered sequence model group.
        let seq_id = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![f_id],
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Wrap the sequence inside a singular complex root element (required by restricted backends).
        let root_id = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Register `root` as the schema entry point and lower into Semantic IR.
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        // Act & Assert: all three profiles accept the 3-term fixed-binary packet.
        // FullInterpreter accepts any invariant-valid lowered schema.
        assert_eq!(
            super::analyze_capability(&schema, schema.root_element_id(), BackendProfile::FullInterpreter).status,
            CapabilityStatus::Supported
        );
        // NativeJitDecoder accepts the MSB-first implicit-length fixed binary layout.
        assert_eq!(
            super::analyze_capability(&schema, schema.root_element_id(), BackendProfile::NativeJitDecoder).status,
            CapabilityStatus::Supported
        );
        // PortableBinaryValidator accepts all 3 terms (`root`, `seq`, `tag`) with zero guards.
        let val_rep = super::analyze_capability(
            &schema,
            schema.root_element_id(),
            BackendProfile::PortableBinaryValidator,
        );
        assert_eq!(val_rep.status, CapabilityStatus::Supported);
        assert_eq!(val_rep.supported_term_count, 3);

        // 2. Assert + unordered sequence rejected with structured diagnostics.
        // Arrange: build `root -> uSeq (unordered) -> badField (with expression assert)`.
        let mut b2 = SchemaBuilder::new();
        // Attach a DFDL expression assert (`{ . gt 0 }`) to trigger statement rejection.
        let mut bad_props = bin_props.clone();
        bad_props.asserts.push(CompiledAssert {
            test_kind: TestKind::Expression,
            test_expr: String::from("{ . gt 0 }"),
            test_ast: crate::expr::parse_expr(". gt 0").ok(),
            compiled_regex: None,
            message: None,
            failure_type: FailureType::ProcessingError,
        });
        // Add the assert-bearing scalar element `badField`.
        let bad_el = b2
            .add_term_with_props(
                QName::local("badField"),
                TermKind::Element(CompiledElement {
                    name: QName::local("badField"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bad_props,
            )
            .unwrap();
        // Place `badField` inside an unordered sequence (`dfdl:sequenceKind="unordered"`).
        let bad_seq = b2
            .add_term_with_props(
                QName::local("uSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![bad_el],
                }),
                ResolvedProperties {
                    sequence_kind: SequenceKind::Unordered,
                    ..bin_props.clone()
                },
            )
            .unwrap();
        // Wrap `uSeq` inside a valid complex root element so traversal reaches both violations.
        let bad_root = b2
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(bad_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props,
            )
            .unwrap();
        b2.set_root(bad_root);
        let bad_schema = b2.build_semantic().unwrap();

        // Act: analyze against `PortableBinaryValidator`, which inspects every sequence member
        // even after flagging `SequenceKind::Unordered`.
        let bad_rep = super::analyze_capability(
            &bad_schema,
            bad_schema.root_element_id(),
            BackendProfile::PortableBinaryValidator,
        );

        // Assert: report is `Unsupported` and captures both the assert statement and unordered
        // sequence diagnostics.
        assert_eq!(bad_rep.status, CapabilityStatus::Unsupported);
        // Member-level assert diagnostic must be preserved alongside the enclosing sequence failure.
        assert!(bad_rep
            .reasons
            .iter()
            .any(|r| matches!(r.reason, UnsupportedReason::UnsupportedStatement("assert/discriminator"))));
        // Sequence-level unordered diagnostic must also be reported.
        assert!(bad_rep
            .reasons
            .iter()
            .any(|r| r.reason == UnsupportedReason::UnorderedSequenceUnsupported));
    }

    /// Verifies two invariants on a schema containing both detached arena terms and a partially
    /// JIT-compatible choice:
    /// 1. `FullInterpreter` counts only the 4 reachable terms rather than detached arena entries.
    /// 2. `NativeJitDecoder` returns `SupportedWithGuards` with `PartialChoiceBranchFiltering`
    ///    when one choice branch is JIT-eligible and the other carries an assert.
    #[test]
    fn test_capability_full_interpreter_subtree_count_and_choice_guards() {
        use crate::schema::ir::{CompiledChoice, LengthKind, Representation};

        // Shared baseline binary properties for all terms in the test schema.
        let bin_props = ResolvedProperties {
            representation: Representation::Binary,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            alignment_kind: AlignmentKind::Manual,
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };

        // Build a schema with a detached unused complex subtree (3 extra terms)
        // plus a reachable choice with one JIT-eligible branch (key "1") and
        // one assert-bearing branch (key "2").
        let mut b = SchemaBuilder::new();
        // Arrange: create detached terms that remain unreachable from `root`.
        // Detached leaf element present in the schema arena but not referenced by `root`.
        let _detached_leaf = b
            .add_term_with_props(
                QName::local("detachedLeaf"),
                TermKind::Element(CompiledElement {
                    name: QName::local("detachedLeaf"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Detached sequence wrapping `_detached_leaf`; also unreachable from `root`.
        let _detached_seq = b
            .add_term_with_props(
                QName::local("detachedSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![_detached_leaf],
                }),
                bin_props.clone(),
            )
            .unwrap();

        // Arrange: build a clean JIT-eligible branch with key `"1"`.
        // Setting `choice_branch_key` provides a single-byte tag for JIT choice dispatch.
        let good_branch = b
            .add_term_with_props(
                QName::local("goodBranch"),
                TermKind::Element(CompiledElement {
                    name: QName::local("goodBranch"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    choice_branch_key: Some(String::from("1")),
                    ..bin_props.clone()
                },
            )
            .unwrap();

        // Arrange: build an assert-bearing branch with key `"2"` that JIT must skip.
        let mut assert_props = ResolvedProperties {
            choice_branch_key: Some(String::from("2")),
            ..bin_props.clone()
        };
        // Adding a DFDL assert disqualifies `badBranch` from native JIT execution.
        assert_props.asserts.push(CompiledAssert {
            test_kind: TestKind::Expression,
            test_expr: String::from("{ . gt 0 }"),
            test_ast: crate::expr::parse_expr(". gt 0").ok(),
            compiled_regex: None,
            message: None,
            failure_type: FailureType::ProcessingError,
        });
        // Add the disqualified branch element with key `"2"`.
        let bad_branch = b
            .add_term_with_props(
                QName::local("badBranch"),
                TermKind::Element(CompiledElement {
                    name: QName::local("badBranch"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                assert_props,
            )
            .unwrap();

        // Arrange: assemble choice and root complex element.
        // Choice wraps one JIT-compatible branch (`goodBranch`) and one guarded-out branch.
        let ch_id = b
            .add_term_with_props(
                QName::local("pktChoice"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![good_branch, bad_branch],
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Complex root wraps `pktChoice` directly.
        let root_id = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(ch_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props,
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        // 1. FullInterpreter subtree check must count only the 4 reachable terms (root, choice, 2 branches),
        // ignoring the 2 detached terms in `schema.terms()`.
        // Act & Assert (FullInterpreter): unconditionally `Supported` with count 4 and no guards.
        let full_rep =
            super::analyze_capability(&schema, root_id, BackendProfile::FullInterpreter);
        assert_eq!(full_rep.status, CapabilityStatus::Supported);
        assert_eq!(full_rep.supported_term_count, 4);
        assert!(full_rep.guards.is_empty());

        // 2. NativeJitDecoder supports the choice with an explicit PartialChoiceBranchFiltering guard
        // because 1 branch is JIT-eligible while 1 branch carries an assert.
        // Act & Assert (NativeJitDecoder): `SupportedWithGuards`, `is_supported() == true`, and 1
        // `PartialChoiceBranchFiltering` guard recording `skipped_branches == 1`.
        let jit_rep =
            super::analyze_capability(&schema, root_id, BackendProfile::NativeJitDecoder);
        assert_eq!(jit_rep.status, CapabilityStatus::SupportedWithGuards);
        assert!(jit_rep.is_supported());
        assert_eq!(
            jit_rep.guards,
            alloc::vec![CapabilityGuard::PartialChoiceBranchFiltering {
                choice_term_id: ch_id,
                skipped_branches: 1,
            }]
        );
    }

    /// Verifies that `count_reachable_terms` (via `BackendProfile::FullInterpreter`) deduplicates
    /// shared DAG subtrees reached through multiple `GroupRef` nodes while excluding detached
    /// terms in the schema arena.
    #[test]
    fn test_count_reachable_terms_shared_dag_and_detached() {
        use crate::schema::ir::{LengthKind, Representation};

        // Shared baseline binary properties for all nodes in the DAG.
        let bin_props = ResolvedProperties {
            representation: Representation::Binary,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            alignment_kind: AlignmentKind::Manual,
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };

        // Arrange: create one detached term, one shared `sharedSeq -> leaf` subgraph, two
        // `GroupRef` handles (`grefA`, `grefB`) targeting `sharedSeq`, and an `outerSeq -> root`.
        let mut b = SchemaBuilder::new();
        // Detached arena term that is never reachable from `root_id`.
        let _detached = b
            .add_term_with_props(
                QName::local("detached"),
                TermKind::Element(CompiledElement {
                    name: QName::local("detached"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Shared scalar leaf nested inside `sharedSeq`.
        let leaf = b
            .add_term_with_props(
                QName::local("leaf"),
                TermKind::Element(CompiledElement {
                    name: QName::local("leaf"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Shared sequence target referenced twice via `grefA` and `grefB`.
        let shared_seq = b
            .add_term_with_props(
                QName::local("sharedSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![leaf],
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Both group references point to the same `sharedSeq` node, creating a diamond DAG.
        let gref_a = b
            .add_term_with_props(
                QName::local("grefA"),
                TermKind::GroupRef(shared_seq),
                bin_props.clone(),
            )
            .unwrap();
        // Second reference to `sharedSeq` verifying DAG deduplication in `count_reachable_terms`.
        let gref_b = b
            .add_term_with_props(
                QName::local("grefB"),
                TermKind::GroupRef(shared_seq),
                bin_props.clone(),
            )
            .unwrap();
        // Outer sequence holding both group references in order.
        let outer_seq = b
            .add_term_with_props(
                QName::local("outerSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![gref_a, gref_b],
                }),
                bin_props.clone(),
            )
            .unwrap();
        // Root complex element anchoring the reachable DAG.
        let root_id = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(outer_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props,
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        // Reachable DAG nodes: root, outerSeq, grefA, grefB, sharedSeq, leaf = 6 unique nodes
        // (sharedSeq and leaf visited once despite 2 incoming GroupRefs; detached excluded).
        // Act: analyze full-interpreter capability from `root_id`.
        let rep = super::analyze_capability(&schema, root_id, BackendProfile::FullInterpreter);
        // Assert: `Supported` and exactly 6 unique reachable terms counted:
        // `{root, outerSeq, grefA, grefB, sharedSeq, leaf}` (not 8 from double-counting, not 7
        // from `_detached`).
        assert_eq!(rep.status, CapabilityStatus::Supported);
        assert_eq!(rep.supported_term_count, 6);
    }
}
