//! Public capability profile, status, guard, diagnostic, and report types.

use alloc::string::String;
use alloc::vec::Vec;

use crate::types::{LengthKind, NodeId};
use dfdl_infoset::DfdlSimpleType;

/// Target execution backend profile evaluated by [`analyze_capability`](super::analyze_capability).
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

/// Overall capability outcome returned for a schema or subtree by [`analyze_capability`](super::analyze_capability).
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

/// Structured backend eligibility report produced by [`analyze_capability`](super::analyze_capability) and
/// [`analyze_choice_branch_capability`](super::analyze_choice_branch_capability).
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
