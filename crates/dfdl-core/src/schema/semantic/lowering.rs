//! Schema-IR to Semantic-IR lowering pass ([`SemanticSchema`]).
//!
//! Computes cycle-safe [`TermAnalysis`] tables, DFDL §12 [`FramingPlan`]s, precompiled
//! [`ChoicePlan`]s, normalized [`ResolvedGroupRef`] metadata, and extended
//! [`PhysicalCodecPlan`] entries for every term in a
//! `CompiledSchema` via [`SemanticLowerer`].
//!
//! # Architecture Role
//!
//! HIR (`CompiledSchema` / `CompiledTerm`) preserves structural XSD/DFDL compilation output with
//! unpooled property objects, raw delimiter strings, and symbolic expression ASTs. This module
//! lowers HIR once into a self-contained, runtime-oriented Semantic IR (`SemanticSchema`) shared
//! by `ParserEngine`, `UnparserEngine`, and `dfdl-jit`, eliminating repeated property lookups,
//! delimiter parsing, and static graph walks on execution hot paths.
//!
//! # Lowering Pipeline
//!
//! ```text
//! CompiledSchema (HIR)
//!   ├─► Phase 1–2: HIR length checks + local Framing/Statement/Validation/Codec extraction
//!   ├─► Phase 3–4: GroupRef chain flattening + cycle-safe can_be_empty / skippable DFS
//!   ├─► Phase 5:   Bottom-up TermAnalysis (bounds, representation, effects, constant bits)
//!   ├─► Phase 6–7: Expression & suspension plan lowering + ChoicePlan dispatch tables
//!   ├─► Phase 8–9: Calendar interning + OccurrencePlan / budget-capped SequencePlan fusion
//!   └─► Phase 10:  Pool deduplication + SemanticTerm assembly + SchemaCapabilities
//!         ▼
//!   SemanticSchema (SIR) ──► verify_invariants() ──► ParserEngine / UnparserEngine / dfdl-jit
//! ```
//!
//! `SemanticSchema::try_lower_with_context` executes lowering in deterministic phases:
//! 1. Validates HIR length invariants (`length` vs. `length_prop`) and schema-size limits.
//! 2. Builds per-term `EffectFlags`, `FramingPlan`, `StatementPlan`, `CompiledValidationPlan`,
//!    and `PhysicalCodecPlan` tables indexed by `NodeId` slot.
//! 3. Resolves `GroupRef` chains into flattened `ResolvedGroupRef` targets and flags cycles.
//! 4. Computes memoized `can_be_empty` (empty-unparse legality) and `skippable` (zero-infoset
//!    choice-match transparency) predicates.
//! 5. Synthesizes cycle-safe `TermAnalysis` (representation flags, suspension reachability,
//!    presence classification, bit-length bounds, and sound `constant_content_and_value_bits`).
//! 6. Lowers expression ASTs and variable bindings via `lower_expr_and_suspension_plans` into
//!    the unified `ExprId` inventory and `SuspensionPlan` table.
//! 7. Constructs `ChoicePlan`, `OccurrencePlan`, `SequencePlan` (including bounded fixed-binary
//!    fusion), and interns repeated framing/format/namespace objects into deduplicated pools.
//!
//! # Key Invariants
//!
//! - **Slot Correspondence**: `SemanticSchema::terms` is aligned 1-to-1 with HIR `NodeId` slots.
//! - **Bounded Compilation**: Term count is bounded by `MAX_COMPILE_SCHEMA_TERMS`, and recursive
//!   graph walks are bounded by `MAX_COMPILE_GRAPH_DEPTH`.
//! - **Deduplicated `Copy` Handles**: Heap-backed descriptors (encodings, escape schemes, nil
//!   plans, calendars, text/binary formats, static delimiters, extended framing, introspection,
//!   statements) live in dense pools on `SemanticSchema` indexed by compact `u16` or `u32` IDs.
//! - **Post-Lowering Verification**: `SemanticSchema::verify_invariants` and
//!   `SemanticSchema::verify_self_invariants` validate every pool handle, `ExprId` owner/origin,
//!   bit-length bound, capability bit, and structural plan invariant.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Variables, `dfdl:assert`, `dfdl:discriminator`)
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Representation & Absent/Missing Semantics)
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Empty Element Parse Policies)
//! - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing & Suspensions)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Content & Value Regions)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing Properties & Delimiters)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (Choice & Empty Unparsing)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions & Unqualified Steps)
//! - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Implementation-Defined Limits)

extern crate alloc;
use alloc::vec::Vec;

use super::analysis::{EffectFlags, Requirement, TermAnalysis};
use super::calendar::{CalendarPlan, CalendarPlanId};
use super::choice::ChoicePlan;
use super::codec::PhysicalCodecPlan;
use super::expr_plan::{
    CompiledExprEntry, ExprId, RuntimeValue, SuspensionPlan, SuspensionPlanId, TermExprPlan,
    TermExprPlanId,
};
use super::format::{
    BinaryFormatPlan, BinaryFormatPlanId, ExtendedFramingId, ExtendedFramingPlan,
    PropertyIntrospectionId, PropertyIntrospectionPlan, TextFormatPlan, TextFormatPlanId,
};
use super::framing::{
    CompiledStaticDelimiter, DelimiterKind, EncodingId, EscapeSchemeId,
    FramingPlan, NilPlan, NilPlanId, StaticDelimId,
};
use super::group_ref::ResolvedGroupRef;
use super::sequence::{OccurrencePlan, SequencePlan};
use super::validation::{
    CompiledValidationPlan, StatementFlags, StatementPlan, StatementPlanId,
};
use crate::encoding::EncodingKind;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::variables::VariableMap;
use crate::expr::PropertyKeyName;
use crate::infoset::DfdlSimpleType;
use crate::schema::common::CompiledEscapeScheme;
use crate::schema::common::{PrefixLengthDescriptor, SimpleTypeFacets};
use crate::schema::types::{
    LengthKind, NodeId,
};
use crate::types::UnqualifiedPathStepPolicy;

/// Fallback static UTF-8 encoding returned when an `EncodingId` lookup falls out of bounds.
///
/// Matches slot `0` in `SemanticSchema::encodings`, which is always pre-seeded with
/// `EncodingKind::Utf8` during lowering.
static DEFAULT_UTF8_ENCODING: EncodingKind = EncodingKind::Utf8;

/// Compact index into [`SemanticSchema`]'s interned XML namespace environment table.
///
/// Stores a 0-based `u32` index into `SemanticSchema::namespace_envs`. Slot `0`
/// (`NamespaceEnvId::EMPTY`) is always reserved for the empty slice `&[]` so terms without
/// in-scope namespace bindings share a single sentinel handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct NamespaceEnvId(pub u32);

impl NamespaceEnvId {
    /// Empty namespace environment (`&[]`).
    ///
    /// Points to index `0` in `SemanticSchema::namespace_envs`, which is pre-populated
    /// during `SemanticSchema::try_lower_with_context`.
    pub const EMPTY: Self = Self(0);
}

/// Effect flags that disqualify O(1) constant length short-circuiting because evaluating the term
/// may read variables, suspend on OVC, trigger assertions, or invoke dynamic/layer transforms.
///
/// Any term whose `local_effects` or `subtree_effects` intersects this mask must have
/// `constant_content_and_value_bits` set to `None` so `dfdl:contentLength` / `dfdl:valueLength`
/// and fast-path decoders cannot skip side effects or dynamic evaluation.
#[doc(hidden)]
pub const DISALLOWED_CONST_LEN_EFFECTS: EffectFlags = EffectFlags::NONE
    // Variable instance scoping creates/pops bindings dynamically during term execution.
    .union(EffectFlags::HAS_NEW_VARIABLE_INSTANCE)
    // `dfdl:setVariable` mutates state on traversal, so the term cannot be skipped as pure bytes.
    .union(EffectFlags::HAS_SET_VARIABLE)
    // Asserts and discriminators must run against parsed/evaluated content and cannot be elided.
    .union(EffectFlags::HAS_ASSERTS_OR_DISCRIMINATORS)
    // Input-value calculation consumes zero wire bits and always runs XPath evaluation.
    .union(EffectFlags::HAS_INPUT_VALUE_CALC)
    // Output-value calculation may suspend unparsing on forward references.
    .union(EffectFlags::HAS_OUTPUT_VALUE_CALC)
    // Dynamic property expressions (length, encoding, byteOrder, delimiters) vary per instance.
    .union(EffectFlags::HAS_DYNAMIC_EXPRESSION)
    // Layers transform bitstreams and invalidate static bit-offset / constant-length equivalence.
    .union(EffectFlags::HAS_LAYER)
    // Type-mapped `dfdlx:repType` values require executing logical/physical value conversion.
    .union(EffectFlags::HAS_REP_TYPE);

/// Schema-wide static capability bitflags enabling O(1) fast-path bypasses in parser and unparser.
///
/// Computed conservatively once during `SemanticSchema::try_lower_with_context` and verified by
/// `SemanticSchema::verify_capabilities`. When a bit is clear, runtime engines can omit
/// corresponding tracking structures across the entire schema without sacrificing soundness.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Encodings & UTF-16/UTF-32)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Byte Order)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
/// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) (`dfdl:contentLength` & `dfdl:valueLength`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SchemaCapabilities(#[doc(hidden)] pub u16);

impl SchemaCapabilities {
    /// No optional schema capabilities detected.
    pub const NONE: Self = Self(0);
    /// Schema contains one or more hidden groups or hidden elements (§14.5).
    ///
    /// Set whenever any term has `framing.is_hidden` or declares `dfdl:hiddenGroupRef`.
    pub const HAS_HIDDEN_GROUPS: Self = Self(1 << 0);
    /// Schema contains one or more `dfdl:contentLength` / `dfdl:valueLength` calls.
    ///
    /// Also conservatively set when any expression failed parsing, references `dfdl:property`,
    /// or retains a raw IVC/OVC fallback referencing `valueLength` or `contentLength`.
    pub const HAS_LENGTH_FN_EXPRS: Self = Self(1 << 1);
    /// Schema contains dynamic `byteOrder`/`encoding` expressions or unsignaled UTF-16/UTF-32.
    ///
    /// Enables runtime engines to skip per-term encoding/byte-order BOM tracking when clear.
    pub const HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF: Self = Self(1 << 2);
    /// Schema is statically eligible for zero-allocation direct parsing into `InfosetArena`.
    pub const DIRECT_ARENA_PARSE: Self = Self(1 << 3);
    /// Schema is statically eligible for zero-allocation direct unparsing from `InfosetArena`.
    pub const DIRECT_ARENA_UNPARSE: Self = Self(1 << 4);

    /// Returns `true` when at least one term in the schema belongs to a hidden group.
    ///
    /// # Returns
    ///
    /// `true` if `HAS_HIDDEN_GROUPS` (bit 0) is set; `false` otherwise.
    #[inline]
    #[must_use]
    pub const fn has_hidden_groups(self) -> bool {
        (self.0 & Self::HAS_HIDDEN_GROUPS.0) != 0
    }

    /// Returns `true` when at least one expression calls `dfdl:valueLength` or `dfdl:contentLength`.
    ///
    /// # Returns
    ///
    /// `true` if `HAS_LENGTH_FN_EXPRS` (bit 1) is set; `false` otherwise.
    #[inline]
    #[must_use]
    pub const fn has_length_fn_exprs(self) -> bool {
        (self.0 & Self::HAS_LENGTH_FN_EXPRS.0) != 0
    }

    /// Returns `true` when any term declares dynamic `byteOrder`/`encoding` or unsignaled UTF.
    ///
    /// # Returns
    ///
    /// `true` if `HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF` (bit 2) is set; `false` otherwise.
    #[inline]
    #[must_use]
    pub const fn has_dynamic_bo_enc_or_unsignaled_utf(self) -> bool {
        (self.0 & Self::HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF.0) != 0
    }

    /// Returns `true` when the schema was precomputed as eligible for direct `InfosetArena` parsing.
    #[inline]
    #[must_use]
    pub const fn supports_direct_arena_parse(self) -> bool {
        (self.0 & Self::DIRECT_ARENA_PARSE.0) != 0
    }

    /// Returns `true` when the schema was precomputed as eligible for direct `InfosetArena` unparsing.
    #[inline]
    #[must_use]
    pub const fn supports_direct_arena_unparse(self) -> bool {
        (self.0 & Self::DIRECT_ARENA_UNPARSE.0) != 0
    }

    /// Returns a copy of `self` with `DIRECT_ARENA_PARSE` (bit 3) and `DIRECT_ARENA_UNPARSE` (bit 4) updated.
    #[inline]
    #[must_use]
    pub const fn with_direct_arena(self, parse: bool, unparse: bool) -> Self {
        let cleared = self.0 & !(Self::DIRECT_ARENA_PARSE.0 | Self::DIRECT_ARENA_UNPARSE.0);
        let p = if parse { Self::DIRECT_ARENA_PARSE.0 } else { 0 };
        let u = if unparse { Self::DIRECT_ARENA_UNPARSE.0 } else { 0 };
        Self(cleared | p | u)
    }

    /// Constructs [`SchemaCapabilities`] from individual boolean flags.
    ///
    /// # Arguments
    ///
    /// - `has_hidden_groups`: Whether any schema term is hidden or references a hidden group.
    /// - `has_length_fn_exprs`: Whether any expression may evaluate `dfdl:valueLength` /
    ///   `dfdl:contentLength` (or cannot be statically proven free of them).
    /// - `has_dynamic_bo_enc_or_unsignaled_utf`: Whether any term uses dynamic `byteOrder`,
    ///   dynamic `encoding`, or unsignaled UTF-16/UTF-32.
    ///
    /// # Returns
    ///
    /// Packed `SchemaCapabilities` bitmask encoding the three capability flags.
    #[must_use]
    pub const fn from_flags(
        has_hidden_groups: bool,
        has_length_fn_exprs: bool,
        has_dynamic_bo_enc_or_unsignaled_utf: bool,
    ) -> Self {
        let mut bits = 0u16;
        // Bit 0: hidden group or hidden element presence.
        if has_hidden_groups {
            bits |= Self::HAS_HIDDEN_GROUPS.0;
        }
        // Bit 1: `valueLength` / `contentLength` or conservative fallback presence.
        if has_length_fn_exprs {
            bits |= Self::HAS_LENGTH_FN_EXPRS.0;
        }
        // Bit 2: dynamic byte-order/encoding expressions or unsignaled UTF width.
        if has_dynamic_bo_enc_or_unsignaled_utf {
            bits |= Self::HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF.0;
        }
        Self(bits)
    }
}

/// Global runtime tunables carried on [`SemanticSchema`] independently of HIR.
///
/// Captures configuration parameters extracted from `CompiledSchema` during lowering so
/// runtime parser, unparser, and expression evaluators never need to retain a reference to HIR.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Unqualified Path Step Policy)
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Implementation-Defined Limits & Tunables)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeTunables {
    /// Inverse of `allowSignedIntegerLength1Bit` (`true` rejects 1-bit signed binary ints).
    ///
    /// Stored inverted so `false` (allow) acts as the conservative default unless disabled.
    pub disallow_signed_integer_length_1bit: bool,
    /// `maxOccursBounds` tunable (`None` means unlimited).
    ///
    /// Caps dynamic or unbounded array occurrences during parsing when configured.
    pub max_occurs_bounds: Option<usize>,
    /// Policy for resolving unqualified path steps in expressions (§18.4).
    ///
    /// Controls whether unqualified steps match only no-namespace elements or fall back to
    /// default/target namespaces (`NoNamespace` vs. `DefaultNamespace`).
    pub unqualified_path_step_policy: UnqualifiedPathStepPolicy,
    /// `maxHexBinaryLengthInBytes` tunable (`None` means unlimited).
    ///
    /// Upper bound in bytes on parsed `xs:hexBinary` payloads when configured.
    pub max_hex_binary_length_in_bytes: Option<usize>,
    /// `maxSkipLengthInBytes` tunable.
    ///
    /// Upper bound in bytes for `dfdl:leadingSkip` / `dfdl:trailingSkip` regions to guard against
    /// unbounded memory/bit skips (`DEFAULT_MAX_SKIP_LENGTH_IN_BYTES` by default).
    pub max_skip_length_in_bytes: usize,
    /// Inverse of `allowExpressionResultCoercion`.
    ///
    /// When `true`, rejects implicit XPath type coercion on DFDL expression results.
    pub disallow_expression_result_coercion: bool,
}

impl Default for RuntimeTunables {
    /// Returns default `RuntimeTunables` matching Daffodil-compatible permissive defaults
    /// and `DEFAULT_MAX_SKIP_LENGTH_IN_BYTES`.
    fn default() -> Self {
        Self {
            // Daffodil-compatible default allows 1-bit signed binary integers unless disallowed.
            disallow_signed_integer_length_1bit: false,
            // No runtime occurrence cap beyond declared `maxOccurs` unless explicitly tuned.
            max_occurs_bounds: None,
            // Strictly match unqualified steps against no-namespace elements by default (§18.4).
            unqualified_path_step_policy: UnqualifiedPathStepPolicy::NoNamespace,
            // No artificial byte limit on `xs:hexBinary` fields unless explicitly tuned.
            max_hex_binary_length_in_bytes: None,
            // Bound `leadingSkip` / `trailingSkip` byte counts to defend against malformed schemas.
            max_skip_length_in_bytes: crate::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            // Allow standard XPath expression result coercion by default (§18.5).
            disallow_expression_result_coercion: false,
        }
    }
}

impl AsRef<SemanticSchema> for SemanticSchema {
    /// Returns a shared reference to `self`, allowing generic APIs bounded by
    /// `AsRef<SemanticSchema>` to accept `&SemanticSchema` directly.
    #[inline]
    fn as_ref(&self) -> &Self {
        self
    }
}

/// Kind-specific precomputed Semantic IR plan and structural topology for a single schema term.
///
/// Mirrors the variant structure of HIR `TermKind` (`Element` split into `SimpleElement` and
/// `ComplexElement`, plus `Sequence`, `Choice`, and `GroupRef`) while embedding lowered runtime
/// plans (`PhysicalCodecPlan`, `OccurrencePlan`, `CompiledValidationPlan`, `SequencePlan`,
/// `ChoicePlan`, `ResolvedGroupRef`).
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components & Simple Types)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
#[derive(Debug, Clone, PartialEq)]
pub enum SemanticTermKind {
    /// Simple-typed `xs:element` with precomputed physical codec, occurrence, and validation plans.
    SimpleElement {
        /// Logical XSD simple type (`xs:string`, `xs:int`, `xs:decimal`, `xs:dateTime`, etc.).
        simple_type: DfdlSimpleType,
        /// Whether `nillable="true"` is declared on the element.
        is_nillable: bool,
        /// Optional XSD `default` value boxed to keep `SemanticTermKind` enum size compact.
        default_value: Option<alloc::boxed::Box<crate::infoset::DfdlValue>>,
        /// Physical wire codec plan with dynamic property expressions bound to `ExprId` handles.
        codec: PhysicalCodecPlan,
        /// Occurrence / defaulting / representation state plan.
        occurrence: OccurrencePlan,
        /// Logical XSD validation and `dfdlx:repType` mapping summary.
        validation: CompiledValidationPlan,
    },
    /// Complex-typed `xs:element` with its model group child [`NodeId`] and occurrence/validation plans.
    ComplexElement {
        /// Target model-group term [`NodeId`] inside this complex element.
        child_id: NodeId,
        /// Whether `nillable="true"` is declared on the element.
        is_nillable: bool,
        /// Optional XSD `default` value boxed to keep `SemanticTermKind` enum size compact.
        default_value: Option<alloc::boxed::Box<crate::infoset::DfdlValue>>,
        /// Occurrence / defaulting / representation state plan.
        occurrence: OccurrencePlan,
        /// Logical XSD validation summary (`fixed`, `facets`, `stringAsXml`).
        validation: CompiledValidationPlan,
    },
    /// `xs:sequence` group plan containing ordered/unordered members, separator, and optional fixed-binary fusion.
    Sequence(SequencePlan),
    /// `xs:choice` group plan containing branches, dispatch strategy, and lookahead tables.
    Choice(ChoicePlan),
    /// Normalized `xs:group` reference plan resolving immediate/ultimate targets and merged hidden flags.
    GroupRef(ResolvedGroupRef),
}

/// Shared empty `StatementPlan` sentinel returned when `SemanticTerm::statement_plan_id` is `None`.
///
/// Keeps statement-free terms to `1 B` `StatementFlags` + `None` without pool entries.
static EMPTY_STATEMENT_PLAN: StatementPlan = StatementPlan::EMPTY;
/// Shared empty `TermExprPlan` sentinel returned when `SemanticTerm::expr_plan_id` is `None`.
///
/// Avoids allocating pooled expression lookup tables on constant-property schemas.
static EMPTY_TERM_EXPR_PLAN: TermExprPlan = TermExprPlan::EMPTY;
/// Shared constant default `SuspensionPlan` sentinel returned when `SemanticTerm::suspension_plan_id` is `None`.
///
/// Encodes `Requirement::NotRequired` for both suspension and bit-offset tracking.
static DEFAULT_SUSPENSION_PLAN: SuspensionPlan = SuspensionPlan::DEFAULT_CONST;

/// Compiled Semantic IR representation for an individual DFDL schema term (`Element`, `Sequence`,
/// `Choice`, or `GroupRef`).
///
/// # Memory Layout & Pooling
///
/// Heavy optional payloads (`StatementPlan`, `TermExprPlan`, `SuspensionPlan`) and shared
/// framing descriptors (`EncodingKind`, `CompiledEscapeScheme`, `NilPlan`, `CalendarPlan`,
/// `TextFormatPlan`, `BinaryFormatPlan`, `CompiledStaticDelimiter`, `ExtendedFramingPlan`)
/// are stored in deduplicated pools on `SemanticSchema` and referenced via compact handles or
/// `Option<...Id>` (`None` denotes empty/default). Inline `stmt_flags` (`1 B`) lets parsers
/// and unparsers skip pool lookups altogether when no statements are present.
#[derive(Debug, Clone, PartialEq)]
pub struct SemanticTerm {
    /// Stable [`NodeId`] matching this term's slot in [`SemanticSchema`].
    pub id: NodeId,
    /// Schema element/group QName metadata (namespace, optional prefix, local name).
    pub name: crate::types::QName,
    /// Interned in-scope XML namespace environment handle (`dfdl` / XPath prefix resolution).
    pub ns_env_id: NamespaceEnvId,
    /// Static semantic facts (representation, suspension, presence, bit-length bounds, effects).
    pub analysis: TermAnalysis,
    /// DFDL §12 framing and content-boundary metadata (`Copy` descriptor with pooled IDs).
    pub framing: FramingPlan,
    /// Compact inline statement-presence flags (`1 B`) for fast-path checks without pool lookup.
    pub stmt_flags: StatementFlags,
    /// Pooled statement payload handle (`None` when equal to [`StatementPlan::EMPTY`]).
    pub statement_plan_id: Option<StatementPlanId>,
    /// Pooled expression plan handle (`None` when equal to [`TermExprPlan::EMPTY`]).
    pub expr_plan_id: Option<TermExprPlanId>,
    /// Pooled suspension metadata handle (`None` when equal to [`SuspensionPlan::DEFAULT_CONST`]).
    pub suspension_plan_id: Option<SuspensionPlanId>,
    /// Kind-specific lowered plan and structural topology aligned with the owning `TermKind`.
    pub kind: SemanticTermKind,
}

impl SemanticTerm {
    /// Returns `true` when this term is a simple or complex element.
    ///
    /// # Returns
    ///
    /// `true` for `SemanticTermKind::SimpleElement` and `SemanticTermKind::ComplexElement`;
    /// `false` for `Sequence`, `Choice`, and `GroupRef`.
    #[inline]
    #[must_use]
    pub const fn is_element(&self) -> bool {
        matches!(
            self.kind,
            SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. }
        )
    }

    /// Returns the [`DfdlSimpleType`] when this term is a simple element.
    ///
    /// # Returns
    ///
    /// `Some(simple_type)` for `SimpleElement`, or `None` for complex elements and model groups.
    #[inline]
    #[must_use]
    pub const fn simple_type(&self) -> Option<DfdlSimpleType> {
        match self.kind {
            SemanticTermKind::SimpleElement { simple_type, .. } => Some(simple_type),
            _ => None,
        }
    }

    /// Returns the child model-group [`NodeId`] when this term is a complex element.
    ///
    /// # Returns
    ///
    /// `Some(child_id)` pointing to the complex type's `Sequence` or `Choice` for
    /// `ComplexElement`, or `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Complex Types)
    #[inline]
    #[must_use]
    pub const fn complex_child_id(&self) -> Option<NodeId> {
        match self.kind {
            SemanticTermKind::ComplexElement { child_id, .. } => Some(child_id),
            _ => None,
        }
    }

    /// Returns `true` when `nillable="true"` is declared on this element (`false` for groups).
    ///
    /// # Returns
    ///
    /// `true` iff this term is an element with `is_nillable == true`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable Elements)
    #[inline]
    #[must_use]
    pub const fn is_nillable(&self) -> bool {
        match self.kind {
            SemanticTermKind::SimpleElement { is_nillable, .. }
            | SemanticTermKind::ComplexElement { is_nillable, .. } => is_nillable,
            _ => false,
        }
    }

    /// Returns the optional XSD `default` value declared on this element.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlValue)` if `xs:element/@default` was declared, or `None` for elements without
    /// a default and for non-element terms.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Default Values)
    #[inline]
    #[must_use]
    pub fn default_value(&self) -> Option<&crate::infoset::DfdlValue> {
        match &self.kind {
            SemanticTermKind::SimpleElement { default_value, .. }
            | SemanticTermKind::ComplexElement { default_value, .. } => default_value.as_deref(),
            _ => None,
        }
    }

    /// Returns the [`OccurrencePlan`] when this term is an element.
    ///
    /// Encapsulates lowered `minOccurs`, `maxOccurs`, `occursCountKind`, and empty/default
    /// policy flags without consulting HIR `ResolvedProperties`.
    ///
    /// # Returns
    ///
    /// `Some(&OccurrencePlan)` for simple or complex elements, or `None` for groups.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays & Optional Elements)
    #[inline]
    #[must_use]
    pub const fn occurrence(&self) -> Option<&OccurrencePlan> {
        match &self.kind {
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => Some(occurrence),
            _ => None,
        }
    }

    /// Returns the [`CompiledValidationPlan`] when this term is an element.
    ///
    /// Holds pre-lowered `@fixed` constraints, simple-type XSD facets, `stringAsXml`, and
    /// `dfdlx:repType` metadata.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledValidationPlan)` for simple or complex elements, or `None` for groups.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (XSD Facets & Constraints)
    #[inline]
    #[must_use]
    pub const fn validation(&self) -> Option<&CompiledValidationPlan> {
        match &self.kind {
            SemanticTermKind::SimpleElement { validation, .. }
            | SemanticTermKind::ComplexElement { validation, .. } => Some(validation),
            _ => None,
        }
    }

    /// Returns `minOccurs` (`0` for non-elements).
    ///
    /// # Returns
    ///
    /// Declared `xs:element/@minOccurs` count, or `0` for `Sequence`, `Choice`, and `GroupRef`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCountKind`)
    #[inline]
    #[must_use]
    pub const fn min_occurs(&self) -> usize {
        match &self.kind {
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => occurrence.min_occurs,
            _ => 0,
        }
    }

    /// Returns `maxOccurs` (`None` for unbounded or non-elements).
    ///
    /// # Returns
    ///
    /// `Some(n)` for bounded elements (`maxOccurs="n"`), or `None` for `maxOccurs="unbounded"`
    /// and non-element terms.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCountKind`)
    #[inline]
    #[must_use]
    pub const fn max_occurs(&self) -> Option<usize> {
        match &self.kind {
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => occurrence.max_occurs,
            _ => None,
        }
    }

    /// Returns the declared `xs:element/@fixed` canonical value when present.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlValue)` if the element declares a `fixed` attribute, or `None` otherwise.
    #[inline]
    #[must_use]
    pub fn fixed_value(&self) -> Option<&crate::infoset::DfdlValue> {
        self.validation()
            .and_then(CompiledValidationPlan::fixed_value)
    }

    /// Returns effective synthesis default value (`xs:element/@default` or `@fixed`).
    ///
    /// Used during defaulting (§9.4.3) when an element is missing or empty and requires a
    /// synthesized logical value.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlValue)` preferring `default_value` and falling back to `fixed_value`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Default Values)
    #[inline]
    #[must_use]
    pub fn effective_default_value(&self) -> Option<&crate::infoset::DfdlValue> {
        self.default_value().or_else(|| self.fixed_value())
    }

    /// Returns declared XSD simple-type restriction facets when present on an element term.
    ///
    /// # Returns
    ///
    /// `Some(&SimpleTypeFacets)` when validation constraints carry facet bounds, or `None`.
    #[inline]
    #[must_use]
    pub fn facets(&self) -> Option<&SimpleTypeFacets> {
        self.validation()
            .and_then(|v| v.constraints.as_deref())
            .and_then(|c| c.facets.as_deref())
    }

    /// Returns `true` if `xs:integer` carries `minExclusive="0"` (`xs:positiveInteger`).
    ///
    /// # Returns
    ///
    /// `true` when the element's facet constraints specify `minExclusive == "0"`.
    #[inline]
    #[must_use]
    pub fn is_positive_integer(&self) -> bool {
        self.validation()
            .and_then(|v| v.constraints.as_deref())
            .is_some_and(|c| c.min_exclusive() == Some("0"))
    }

    /// Returns effective fixed string length under `dfdl:lengthKind="implicit"` (§12.3).
    ///
    /// Prefers `maxLength` and falls back to `length` facet when `length_kind` is `Implicit`.
    ///
    /// # Returns
    ///
    /// `Some(len)` in characters when `lengthKind="implicit"` and a `maxLength`/`length` facet
    /// is present; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthKind="implicit"` & String Length)
    #[inline]
    #[must_use]
    pub fn implicit_string_length(&self) -> Option<usize> {
        if self.framing.length_kind == LengthKind::Implicit {
            self.facets().and_then(|f| f.max_length.or(f.length))
        } else {
            None
        }
    }

    /// Returns whether a `lengthKind="prefixed"` element has any binary prefix
    /// (`prefixLengthType`) that inherits `byteOrder` from this component.
    ///
    /// # Arguments
    ///
    /// - `schema`: Owning `SemanticSchema` used to look up `ExtendedFramingPlan`.
    ///
    /// # Returns
    ///
    /// `true` if `lengthKind` is `Prefixed` and either no `prefixLengthType` descriptor is
    /// stored or that descriptor inherits binary `byteOrder`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthKind="prefixed"`)
    #[inline]
    #[must_use]
    pub fn prefixed_inherits_byte_order(&self, schema: &SemanticSchema) -> bool {
        self.framing.length_kind == LengthKind::Prefixed
            && schema
                .term_extended_framing(self.id)
                .and_then(|e| e.prefix_length_type.as_deref())
                .is_none_or(PrefixLengthDescriptor::inherits_binary_byte_order)
    }

    /// Returns lowered text-formatting properties for this term, if non-default.
    ///
    /// # Arguments
    ///
    /// - `schema`: Owning `SemanticSchema` holding the deduplicated `text_formats` pool.
    ///
    /// # Returns
    ///
    /// `Some(&TextFormatPlan)` when non-default text formatting was interned; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Representation Properties)
    #[inline]
    #[must_use]
    pub fn text_format<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s TextFormatPlan> {
        schema.term_text_format(self.id)
    }

    /// Returns lowered binary-formatting properties for this term, if non-default.
    ///
    /// # Arguments
    ///
    /// - `schema`: Owning `SemanticSchema` holding the deduplicated `binary_formats` pool.
    ///
    /// # Returns
    ///
    /// `Some(&BinaryFormatPlan)` when non-default binary formatting was interned; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Binary Number Properties)
    #[inline]
    #[must_use]
    pub fn binary_format<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s BinaryFormatPlan> {
        schema.term_binary_format(self.id)
    }

    /// Returns lowered extended framing metadata for this term, if non-default.
    ///
    /// # Arguments
    ///
    /// - `schema`: Owning `SemanticSchema` holding the deduplicated `extended_framing` pool.
    ///
    /// # Returns
    ///
    /// `Some(&ExtendedFramingPlan)` when rare framing metadata (`prefixLengthType`, padding,
    /// fallbacks, etc.) was interned; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing Properties)
    #[inline]
    #[must_use]
    pub fn extended_framing<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s ExtendedFramingPlan> {
        schema.term_extended_framing(self.id)
    }

    /// Returns `true` when `dfdl:inputValueCalc` is declared on this term.
    ///
    /// # Returns
    ///
    /// `true` iff `EffectFlags::HAS_INPUT_VALUE_CALC` is set in `self.analysis.local_effects`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
    #[inline]
    #[must_use]
    pub const fn has_ivc(&self) -> bool {
        self.analysis
            .local_effects
            .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
    }

    /// Returns `true` when `dfdl:outputValueCalc` is declared on this term.
    ///
    /// # Returns
    ///
    /// `true` iff `EffectFlags::HAS_OUTPUT_VALUE_CALC` is set in `self.analysis.local_effects`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
    #[inline]
    #[must_use]
    pub const fn has_ovc(&self) -> bool {
        self.analysis
            .local_effects
            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
    }

    /// Returns `true` when `dfdlx:repType` is active on this term.
    ///
    /// # Returns
    ///
    /// `true` iff `EffectFlags::HAS_REP_TYPE` is set in `self.analysis.local_effects`.
    #[inline]
    #[must_use]
    pub const fn has_rep_type(&self) -> bool {
        self.analysis.local_effects.contains(EffectFlags::HAS_REP_TYPE)
    }

    /// Returns lowered calendar formatting plan for this term, if present.
    ///
    /// # Arguments
    ///
    /// - `schema`: Owning `SemanticSchema` holding the deduplicated `calendars` pool.
    ///
    /// # Returns
    ///
    /// `Some(&CalendarPlan)` when calendar properties were lowered for this term; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Properties)
    #[inline]
    #[must_use]
    pub fn calendar_plan<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s CalendarPlan> {
        schema.term_calendar(self.id)
    }

    /// Returns lowered escape scheme for this term, if present.
    ///
    /// # Arguments
    ///
    /// - `schema`: Owning `SemanticSchema` holding the deduplicated `escape_schemes` pool.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledEscapeScheme)` when `dfdl:escapeSchemeRef` is active; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Define Escape Scheme)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Text Escape Schemes)
    #[inline]
    #[must_use]
    pub fn escape_scheme<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s CompiledEscapeScheme> {
        schema.term_escape_scheme(self.id)
    }

    /// Returns lowered nil representation plan for this term, if present.
    ///
    /// # Arguments
    ///
    /// - `schema`: Owning `SemanticSchema` holding the deduplicated `nil_plans` pool.
    ///
    /// # Returns
    ///
    /// `Some(&NilPlan)` when the element is nillable or defines nil properties; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil Representation)
    #[inline]
    #[must_use]
    pub fn nil_plan<'s>(&self, schema: &'s SemanticSchema) -> Option<&'s NilPlan> {
        schema.term_nil_plan(self.id)
    }
}

/// Precomputed Semantic IR terms, expression inventory, global context, and deduplicated format pools aligned by `NodeId` slot.
///
/// Serves as the immutable compiled schema artifact passed to `ParserEngine`, `UnparserEngine`,
/// and `dfdl-jit`. Every term is stored at its `NodeId` index in `terms`, while repeated heavy
/// sub-plans are interned into compact pools to reduce per-term memory footprint and cache misses.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SemanticSchema {
    /// Entry-point root element `NodeId` within `terms`.
    #[doc(hidden)]
    pub root_element_id: NodeId,
    /// `NodeId`-indexed table of lowered `SemanticTerm` nodes (`None` for unused sparse slots).
    #[doc(hidden)]
    pub terms: Vec<Option<SemanticTerm>>,
    /// Unified `ExprId`-indexed inventory of all compiled DFDL expressions across the schema.
    #[doc(hidden)]
    pub expr_inventory: Vec<CompiledExprEntry>,
    /// Conservative 3-state requirement governing whether unparsing must track start bit offsets.
    #[doc(hidden)]
    pub unparsed_start_bits_req: Requirement,
    /// Initial schema-level variable declarations and default value expressions (§7.7).
    #[doc(hidden)]
    pub variable_map: VariableMap,
    /// `true` when runtime execution may read/mutate variables or layers, requiring an engine-local clone.
    #[doc(hidden)]
    pub has_runtime_variables: bool,
    /// Global runtime configuration tunables copied from `CompiledSchema`.
    #[doc(hidden)]
    pub tunables: RuntimeTunables,
    /// Non-fatal Schema Definition Warnings collected during compilation and path validation.
    #[doc(hidden)]
    pub warnings: Vec<alloc::string::String>,
    /// Optional schema source identifier (file path or fixture name) for diagnostics.
    #[doc(hidden)]
    pub source_name: Option<alloc::string::String>,
    /// Deduplicated character encoding pool indexed by [`FramingPlan::encoding_id`].
    ///
    /// Slot `0` is always seeded with `EncodingKind::Utf8` so UTF-8 terms share handle `0` without
    /// scanning or extra allocations (`u16` index space capped at `65535` distinct encodings).
    #[doc(hidden)]
    pub encodings: Vec<EncodingKind>,
    /// Deduplicated escape scheme pool indexed by [`FramingPlan::escape_scheme_id`].
    ///
    /// Populated only for terms with an active `dfdl:escapeSchemeRef`; unescaped terms store
    /// `None` on `FramingPlan` (`u16` index space).
    #[doc(hidden)]
    pub escape_schemes: Vec<CompiledEscapeScheme>,
    /// Deduplicated nil representation plan pool indexed by [`FramingPlan::nil_plan_id`].
    ///
    /// Shared across terms declaring identical `nilKind`/`nilValue` behavior (`u16` index space).
    #[doc(hidden)]
    pub nil_plans: Vec<NilPlan>,
    /// Deduplicated lowered calendar plans indexed by [`CalendarPlanId`].
    ///
    /// Shared across date/time/dateTime terms with matching pattern, timezone, and binary rep
    /// (`u16` index space).
    #[doc(hidden)]
    pub calendars: Vec<CalendarPlan>,
    /// Deduplicated text formatting plans indexed by [`FramingPlan::text_format_id`].
    ///
    /// Stores non-default text padding, trimming, justification, and text number/boolean
    /// configuration (`u16` index space).
    #[doc(hidden)]
    pub text_formats: Vec<TextFormatPlan>,
    /// Deduplicated binary formatting plans indexed by [`FramingPlan::binary_format_id`].
    ///
    /// Stores non-default binary signedness/float/packed formatting metadata (`u16` index space).
    #[doc(hidden)]
    pub binary_formats: Vec<BinaryFormatPlan>,
    /// Deduplicated precompiled static delimiter specifications indexed by [`StaticDelimId`].
    ///
    /// Precompiles `%NL;`, `%WSP*;`, `%ES;`, and multi-character literals once per distinct pattern
    /// (`u16` index space).
    #[doc(hidden)]
    pub static_delims: Vec<CompiledStaticDelimiter>,
    /// Deduplicated rare operational framing plans indexed by [`FramingPlan::extended_framing_id`].
    ///
    /// Offloads cold layer, empty-value-delimiter policy, and raw IVC/OVC fallback strings from
    /// hot `FramingPlan` fields (`u16` index space).
    #[doc(hidden)]
    pub extended_framing: Vec<ExtendedFramingPlan>,
    /// Deduplicated cold `dfdl:property()` introspection pool indexed by `term_introspection_ids`.
    ///
    /// Avoids bloating `SemanticTerm` when `dfdl:property($node, $prop)` is never invoked.
    #[doc(hidden)]
    pub property_introspection: Vec<PropertyIntrospectionPlan>,
    /// Per-`NodeId` cold introspection handle (kept off [`SemanticTerm`] to minimize hot-path footprint).
    ///
    /// Indexed by `term_id.0 as usize`; `None` indicates either an unused slot or empty introspection.
    #[doc(hidden)]
    pub term_introspection_ids: Vec<Option<PropertyIntrospectionId>>,
    /// Pooled per-term statement payloads indexed by [`SemanticTerm::statement_plan_id`].
    ///
    /// Deduplicated via `u16` indices; statement-free terms use `None` and resolve to
    /// `&EMPTY_STATEMENT_PLAN`.
    #[doc(hidden)]
    pub statement_plans: Vec<StatementPlan>,
    /// Pooled per-term expression plans indexed by [`SemanticTerm::expr_plan_id`].
    ///
    /// Uses dense `u32` indices directly without linear scanning; expression-free terms store
    /// `None` and resolve to `&EMPTY_TERM_EXPR_PLAN`.
    #[doc(hidden)]
    pub expr_plans: Vec<TermExprPlan>,
    /// Pooled per-term suspension plans indexed by [`SemanticTerm::suspension_plan_id`].
    ///
    /// Uses `u32` indices with bounded (`< 128`) deduplication; default constant-length terms
    /// store `None` and resolve to `&DEFAULT_SUSPENSION_PLAN`.
    #[doc(hidden)]
    pub suspension_plans: Vec<SuspensionPlan>,
    /// Schema-wide static capabilities enabling O(1) runtime fast-path bypasses.
    ///
    /// Sound over-approximation checked by `verify_capabilities` after lowering.
    #[doc(hidden)]
    pub capabilities: SchemaCapabilities,
    /// Deduplicated in-scope XML namespace environment pool indexed by [`SemanticTerm::ns_env_id`].
    ///
    /// Slot `0` (`NamespaceEnvId::EMPTY`) is always the empty binding vector `&[]`.
    #[doc(hidden)]
    pub namespace_envs: Vec<Vec<(alloc::string::String, alloc::string::String)>>,
    /// Per-property namespace binding overrides (only populated when imported/merged formats differ).
    ///
    /// Sorted by `NodeId.0` after lowering so `lookup_prop_ns_override` can binary-search via
    /// `partition_point`.
    #[doc(hidden)]
    pub prop_ns_overrides: Vec<(NodeId, PropertyKeyName, NamespaceEnvId)>,
}

/// Interns `item` into `pool`, returning an existing or newly pushed `Id` wrapped via `wrap`.
///
/// Performs linear deduplication by `PartialEq`, returning an existing slot handle when an
/// identical entry already exists or appending `item` and returning the newly assigned `u16`
/// index. Fails with `DFDLErrorKind::ImplementationLimit` if the pool size would exceed
/// `u16::MAX` (`65535` entries).
///
/// # Arguments
///
/// - `pool`: Mutable deduplication pool vector holding entries of type `T`.
/// - `item`: Candidate entry to intern or deduplicate.
/// - `wrap`: Constructor converting a `u16` pool index into the strongly-typed handle `Id`.
/// - `overflow_msg`: Static diagnostic message used when the pool exceeds `u16::MAX`.
///
/// # Returns
///
/// `Ok(Id)` referencing the deduplicated slot in `pool`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if the resulting pool index does not fit in `u16`.
#[doc(hidden)]
pub fn intern_u16_pool<T: PartialEq, Id>(
    pool: &mut Vec<T>,
    item: T,
    wrap: fn(u16) -> Id,
    overflow_msg: &'static str,
) -> DFDLResult<Id> {
    // Reuse an existing identical entry to minimize pool memory footprint.
    if let Some(pos) = pool.iter().position(|existing| existing == &item) {
        return u16::try_from(pos)
            .map(wrap)
            .map_err(|_| DFDLError::new_static(DFDLErrorKind::ImplementationLimit, overflow_msg));
    }
    // Guard against `u16` index overflow before pushing a new entry.
    let idx = u16::try_from(pool.len())
        .map_err(|_| DFDLError::new_static(DFDLErrorKind::ImplementationLimit, overflow_msg))?;
    pool.push(item);
    Ok(wrap(idx))
}

/// Recursively returns `true` when `ast` invokes `dfdl:valueLength` or `dfdl:contentLength`.
///
/// Used as a secondary AST check when computing `SchemaCapabilities::HAS_LENGTH_FN_EXPRS` so
/// length-measurement tracking cannot be bypassed even if dependency flags were absent or
/// unparsed predicates mention `valueLength`/`contentLength`.
///
/// # Arguments
///
/// - `ast`: Parsed expression AST to inspect recursively.
///
/// # Returns
///
/// `true` if any function call node or path step predicate references `valueLength` or
/// `contentLength`.
#[doc(hidden)]
pub fn expr_ast_uses_length_fn(ast: &crate::expr::ast::ExprAst) -> bool {
    use crate::expr::ast::ExprAst;
    match ast {
        // Literals and variable references cannot invoke functions.
        ExprAst::Literal(_) | ExprAst::Variable(_) => false,
        // Inspect both parsed predicate ASTs and raw predicate text conservatively.
        ExprAst::Path(path) => path.steps().iter().any(|step| {
            step.predicate_ast
                .as_ref()
                .is_some_and(|pred| expr_ast_uses_length_fn(pred))
                || step
                    .predicate_expr
                    .as_deref()
                    .is_some_and(|raw| raw.contains("valueLength") || raw.contains("contentLength"))
        }),
        // Recurse into condition and both conditional branches.
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            expr_ast_uses_length_fn(cond)
                || expr_ast_uses_length_fn(then_expr)
                || expr_ast_uses_length_fn(else_expr)
        }
        // Recurse into unary operand.
        ExprAst::Unary { expr, .. } => expr_ast_uses_length_fn(expr),
        // Recurse into both binary operands.
        ExprAst::Binary { left, right, .. } => {
            expr_ast_uses_length_fn(left) || expr_ast_uses_length_fn(right)
        }
        // Match local function name directly or recurse into call arguments.
        ExprAst::FnCall { name, args } => {
            matches!(name.local_name.as_str(), "valueLength" | "contentLength")
                || args.iter().any(expr_ast_uses_length_fn)
        }
    }
}

/// Recursively returns `true` if `ast` (or any path predicate inside it) references `$var`.
///
/// Used when computing `SemanticSchema::has_runtime_variables` so schemas without user
/// variables, variable statements, layers, or `$var` expressions can skip cloning `VariableMap`
/// per parse/unparse invocation.
///
/// # Arguments
///
/// - `ast`: Parsed expression AST to inspect recursively.
///
/// # Returns
///
/// `true` if any `ExprAst::Variable` node or raw/parsed path step predicate references `$var`.
#[doc(hidden)]
pub fn expr_ast_references_variable(ast: &crate::expr::ast::ExprAst) -> bool {
    use crate::expr::ast::ExprAst;
    match ast {
        // Constants contain no variable references.
        ExprAst::Literal(_) => false,
        // Direct `$var` reference.
        ExprAst::Variable(_) => true,
        // Check parsed step predicates and fall back to raw `$` scan for unparsed predicates.
        ExprAst::Path(path) => path.steps().iter().any(|step| {
            step.predicate_ast
                .as_ref()
                .is_some_and(|pred| expr_ast_references_variable(pred))
                || step
                    .predicate_expr
                    .as_deref()
                    .is_some_and(|raw| raw.contains('$'))
        }),
        // Recurse into condition and both conditional branches.
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            expr_ast_references_variable(cond)
                || expr_ast_references_variable(then_expr)
                || expr_ast_references_variable(else_expr)
        }
        // Recurse into unary operand.
        ExprAst::Unary { expr, .. } => expr_ast_references_variable(expr),
        // Recurse into both binary operands.
        ExprAst::Binary { left, right, .. } => {
            expr_ast_references_variable(left) || expr_ast_references_variable(right)
        }
        // Recurse into all function call arguments.
        ExprAst::FnCall { args, .. } => args.iter().any(expr_ast_references_variable),
    }
}

impl SemanticSchema {

    /// Attaches schema-level tunables, warnings, and source name during finalization.
    ///
    /// # Arguments
    ///
    /// - `tunables`: Runtime tunables extracted from HIR.
    /// - `warnings`: Diagnostic Schema Definition Warnings accumulated during compilation.
    /// - `source_name`: Optional source file or model identifier for error formatting.
    #[doc(hidden)]
    pub fn set_schema_metadata(
        &mut self,
        tunables: RuntimeTunables,
        warnings: Vec<alloc::string::String>,
        source_name: Option<alloc::string::String>,
    ) {
        self.tunables = tunables;
        self.warnings = warnings;
        self.source_name = source_name;
    }


    /// Returns the root entry element [`NodeId`].
    ///
    /// Every parse or unparse execution begins at this global element slot inside `self.terms`.
    ///
    /// # Returns
    ///
    /// `NodeId` of the global root element declared as the schema's entry point.
    #[inline]
    #[must_use]
    pub const fn root_element_id(&self) -> NodeId {
        self.root_element_id
    }

    /// Returns the root [`SemanticTerm`] of the schema graph.
    ///
    /// Resolves `self.root_element_id` through `self.semantic_term`, returning `None` only on
    /// default-constructed or corrupted test schemas.
    ///
    /// # Returns
    ///
    /// `Some(&SemanticTerm)` for `self.root_element_id`, or `None` if unpopulated (e.g. default
    /// empty schema).
    #[inline]
    #[must_use]
    pub fn root_term(&self) -> Option<&SemanticTerm> {
        self.semantic_term(self.root_element_id)
    }

    /// Iterates over every lowered [`SemanticTerm`] present in this schema.
    ///
    /// Skips sparse `None` slots while preserving `NodeId` slot order, allowing linear sweeps
    /// without checking `Option::is_some` at call sites.
    ///
    /// # Returns
    ///
    /// Iterator yielding shared `&SemanticTerm` references in ascending `NodeId` order.
    #[inline]
    pub fn terms_iter(&self) -> impl Iterator<Item = &SemanticTerm> {
        self.terms.iter().filter_map(Option::as_ref)
    }

    /// Returns the number of populated [`SemanticTerm`] slots in this schema.
    ///
    /// Useful for diagnostics, schema size assertions, and invariant test checks where sparse
    /// tombstones should not count as active terms.
    ///
    /// # Returns
    ///
    /// Count of `Some(SemanticTerm)` entries (excluding sparse `None` slots).
    #[inline]
    #[must_use]
    pub fn term_count(&self) -> usize {
        self.terms.iter().filter(|t| t.is_some()).count()
    }

    /// Returns the read-only schema-level [`VariableMap`] (§7).
    ///
    /// # Returns
    ///
    /// Immutable template `VariableMap` cloned by runtime engines only when
    /// `has_runtime_variables()` is `true`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
    #[inline]
    #[must_use]
    pub const fn variable_map(&self) -> &VariableMap {
        &self.variable_map
    }

    /// Returns `true` when the schema declares user variables, variable statements, layers,
    /// or expressions referencing `$var`, requiring an engine-local mutable `VariableMap`.
    ///
    /// # Returns
    ///
    /// `false` when engines can safely share the read-only `variable_map()` without cloning.
    #[inline]
    #[must_use]
    pub const fn has_runtime_variables(&self) -> bool {
        self.has_runtime_variables
    }

    /// Returns global runtime tunables carried on this schema.
    ///
    /// # Returns
    ///
    /// Copy of `RuntimeTunables` governing limits, coercion, and path resolution.
    #[inline]
    #[must_use]
    pub const fn tunables(&self) -> RuntimeTunables {
        self.tunables
    }

    /// Test-only helper copying runtime tunables onto a synthetic lowered test schema.
    ///
    /// # Arguments
    ///
    /// - `tunables`: Replacement `RuntimeTunables` applied to `self`.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    #[inline]
    pub fn set_tunables_for_test(&mut self, tunables: RuntimeTunables) {
        self.tunables = tunables;
    }

    /// Returns `true` when 1-bit signed binary integers are disallowed (`allowSignedIntegerLength1Bit=false`).
    ///
    /// # Returns
    ///
    /// `true` to reject 1-bit signed binary integers; `false` to allow them.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Binary Integer Properties)
    #[inline]
    #[must_use]
    pub const fn disallow_signed_integer_length_1bit(&self) -> bool {
        self.tunables.disallow_signed_integer_length_1bit
    }

    /// Returns the configured `maxOccursBounds` tunable (`None` means unlimited).
    ///
    /// # Returns
    ///
    /// Optional upper bound on parsed array occurrences.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Implementation-Defined Limits)
    #[inline]
    #[must_use]
    pub const fn max_occurs_bounds(&self) -> Option<usize> {
        self.tunables.max_occurs_bounds
    }

    /// Returns the policy for resolving unqualified path steps in expressions (§18.4).
    ///
    /// # Returns
    ///
    /// Configured `UnqualifiedPathStepPolicy` (`NoNamespace` or `DefaultNamespace`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions)
    #[inline]
    #[must_use]
    pub const fn unqualified_path_step_policy(&self) -> UnqualifiedPathStepPolicy {
        self.tunables.unqualified_path_step_policy
    }

    /// Returns the configured `maxHexBinaryLengthInBytes` tunable (`None` means unlimited).
    ///
    /// # Returns
    ///
    /// Optional maximum byte length allowed when decoding `xs:hexBinary` elements.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Implementation-Defined Limits)
    #[inline]
    #[must_use]
    pub const fn max_hex_binary_length_in_bytes(&self) -> Option<usize> {
        self.tunables.max_hex_binary_length_in_bytes
    }

    /// Returns the configured `maxSkipLengthInBytes` tunable.
    ///
    /// # Returns
    ///
    /// Maximum byte length permitted for `dfdl:leadingSkip` and `dfdl:trailingSkip`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Skip Regions)
    #[inline]
    #[must_use]
    pub const fn max_skip_length_in_bytes(&self) -> usize {
        self.tunables.max_skip_length_in_bytes
    }

    /// Returns `true` when automatic expression result coercion is disallowed.
    ///
    /// # Returns
    ///
    /// `true` to enforce strict XPath expression result types; `false` to allow coercion.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (Expression Language & Conversions)
    #[inline]
    #[must_use]
    pub const fn disallow_expression_result_coercion(&self) -> bool {
        self.tunables.disallow_expression_result_coercion
    }

    /// Returns Schema Definition Warnings emitted during schema compilation.
    ///
    /// # Returns
    ///
    /// Slice of non-fatal warning diagnostic strings.
    #[inline]
    #[must_use]
    pub fn warnings(&self) -> &[alloc::string::String] {
        &self.warnings
    }

    /// Returns `self` with compilation warnings filtered by `keep`.
    ///
    /// # Arguments
    ///
    /// - `keep`: Predicate receiving each warning string; warnings returning `false` are removed.
    ///
    /// # Returns
    ///
    /// `self` with only matching warnings retained.
    #[must_use]
    pub fn with_filtered_warnings(mut self, mut keep: impl FnMut(&str) -> bool) -> Self {
        self.warnings.retain(|w| keep(w.as_str()));
        self
    }

    /// Returns the optional source file or model identifier associated with this schema.
    ///
    /// # Returns
    ///
    /// `Some(&str)` when schema metadata recorded a source name; `None` otherwise.
    #[inline]
    #[must_use]
    pub fn source_name(&self) -> Option<&str> {
        self.source_name.as_deref()
    }

    /// Finds a term [`NodeId`] by local name.
    ///
    /// Strips any optional `prefix:` qualifier before matching against each term's `local_name`,
    /// returning the first matching term in slot order.
    ///
    /// # Arguments
    ///
    /// - `name`: Unqualified local name or `prefix:localName` QName string.
    ///
    /// # Returns
    ///
    /// `Some(NodeId)` for the first matching term, or `None` if absent.
    #[must_use]
    pub fn find_term_by_name(&self, name: &str) -> Option<NodeId> {
        // Strip any namespace prefix so callers may query either `foo` or `tns:foo`.
        let clean = name.split(':').next_back().unwrap_or(name);
        self.terms_iter()
            .find(|t| t.name.local_name == clean)
            .map(|t| t.id)
    }

    /// Determines whether `term_id` has physical representation in the data stream (§9.2, §11.3).
    ///
    /// # Arguments
    ///
    /// - `term_id`: Target term slot `NodeId`.
    ///
    /// # Returns
    ///
    /// `true` if the term exists and its `TermAnalysis::has_representation` is `true`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Representation)
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Content & Value Regions)
    #[inline]
    #[must_use]
    pub fn term_has_representation(&self, term_id: NodeId) -> bool {
        self.term_analysis(term_id)
            .is_some_and(|a| a.has_representation)
    }

    /// Returns `true` if `term_id` strictly requires consuming non-empty physical representation.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Target term slot `NodeId`.
    ///
    /// # Returns
    ///
    /// `true` when framing skips/delimiters or required descendants consume data stream bits.
    #[inline]
    #[must_use]
    pub fn term_requires_representation(&self, term_id: NodeId) -> bool {
        self.term_analysis(term_id)
            .is_some_and(|a| a.requires_representation)
    }

    /// Returns `true` if `term_id` contains mandatory zero-representation evaluation work.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Target term slot `NodeId`.
    ///
    /// # Returns
    ///
    /// `true` when `term_id` is an `inputValueCalc` element or encloses required zero-repr work
    /// (e.g. mandatory IVC children evaluated even at end-of-stream).
    #[inline]
    #[must_use]
    pub fn term_has_required_zero_repr_work(&self, term_id: NodeId) -> bool {
        self.term_analysis(term_id)
            .is_some_and(|a| a.has_required_zero_repr_work)
    }

    /// Evaluates backend capability compatibility from lowered Semantic IR for the root element.
    ///
    /// # Arguments
    ///
    /// - `profile`: Target execution backend profile (e.g., interpreter vs. JIT capabilities).
    ///
    /// # Returns
    ///
    /// `CapabilityReport` summarizing supported features and any unsupported constructs reachable
    /// from `self.root_element_id`.
    #[inline]
    #[must_use]
    pub fn check_capability(
        &self,
        profile: super::capability::BackendProfile,
    ) -> super::capability::CapabilityReport {
        super::capability::analyze_capability(self, self.root_element_id, profile)
    }

    /// Evaluates backend capability compatibility from lowered Semantic IR for subtree `root_id`.
    ///
    /// # Arguments
    ///
    /// - `root_id`: Subtree entry `NodeId` to inspect.
    /// - `profile`: Target execution backend profile.
    ///
    /// # Returns
    ///
    /// `CapabilityReport` scoped to the subtree rooted at `root_id`.
    #[inline]
    #[must_use]
    pub fn check_subtree_capability(
        &self,
        root_id: NodeId,
        profile: super::capability::BackendProfile,
    ) -> super::capability::CapabilityReport {
        super::capability::analyze_capability(self, root_id, profile)
    }

    /// Evaluates backend capability compatibility for a single `xs:choice` branch `branch_id`.
    ///
    /// # Arguments
    ///
    /// - `branch_id`: Choice branch term `NodeId`.
    /// - `profile`: Target execution backend profile.
    ///
    /// # Returns
    ///
    /// `CapabilityReport` scoped to `branch_id` without failing on sibling unsupported branches.
    #[inline]
    #[must_use]
    pub fn check_choice_branch_capability(
        &self,
        branch_id: NodeId,
        profile: super::capability::BackendProfile,
    ) -> super::capability::CapabilityReport {
        super::capability::analyze_choice_branch_capability(self, branch_id, profile)
    }

    /// Returns `true` when `id` maps to a declared term slot in this lowered schema.
    ///
    /// Note: checks slice bounds (`id.0 < self.terms.len()`); sparse slots inside bounds may
    /// still contain `None` unless checked via `semantic_term`.
    #[inline]
    #[must_use]
    pub fn has_term_slot(&self, id: NodeId) -> bool {
        (id.0 as usize) < self.terms.len()
    }

    /// Verifies that every [`RuntimeValue::Dynamic`] property in `codec` carries a bound,
    /// owner-valid [`ExprId`] matching `ep` and the expected dynamic property origin.
    ///
    /// Prevents unlowered `RuntimeValue::Dynamic(None)` placeholders or cross-term `ExprId`
    /// handles from escaping into runtime decoders/encoders. Recurses into `RepType::wire_plan`.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Owning simple element `NodeId`.
    /// - `codec`: Lowered `PhysicalCodecPlan` to validate.
    /// - `ep`: Owning term's `TermExprPlan` whose direct expression handles must match.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::InternalInvariant` if any dynamic property is unbound (`None`),
    /// out of bounds, owned by another term/origin, or inconsistent with `ep`.
    #[doc(hidden)]
    pub fn verify_codec_runtime_values(
        &self,
        term_id: NodeId,
        codec: &PhysicalCodecPlan,
        ep: &TermExprPlan,
    ) -> DFDLResult<()> {
        // Shared validator checking one `RuntimeValue::Dynamic` property against `expr_inventory` and `ep`.
        let check = |prop_name: &'static str,
                     prop_expr: Option<ExprId>,
                     ep_expr: Option<ExprId>|
         -> DFDLResult<()> {
            // Unbound `Dynamic(None)` means `codec.bind_expr_ids` missed a dynamic property.
            let Some(eid) = prop_expr else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR invariant error: RuntimeValue::Dynamic(None) retained on lowered SemanticSchema",
                ));
            };
            // `ExprId` must resolve to an actual lowered entry in `self.expr_inventory`.
            let Some(entry) = self.expr_entry(eid) else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR invariant error: out-of-bounds codec RuntimeValue ExprId",
                ));
            };
            // Confirm `entry` belongs to `term_id` and matches `DynamicProperty(prop_name)`.
            if entry.id != eid
                || entry.owner != term_id
                || entry.origin != super::expr_plan::ExprOrigin::DynamicProperty(prop_name)
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR invariant error: codec RuntimeValue ExprId owner or origin mismatch",
                ));
            }
            // Codec handle must agree with `TermExprPlan`'s cached O(1) expression handle.
            if ep_expr != Some(eid) {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR invariant error: codec RuntimeValue ExprId disagrees with TermExprPlan",
                ));
            }
            Ok(())
        };
        match codec {
            // Binary numeric/boolean/hex codecs carrying dynamic `byteOrder`.
            PhysicalCodecPlan::BinaryStandardInt { byte_order, .. }
            | PhysicalCodecPlan::BinaryDecimalOrBigInt { byte_order, .. }
            | PhysicalCodecPlan::BinaryBoolean { byte_order, .. }
            | PhysicalCodecPlan::BinaryHex { byte_order, .. } => {
                if let RuntimeValue::Dynamic(bo_eid) = *byte_order {
                    check("byteOrder", bo_eid, ep.byte_order_expr)?;
                }
            }
            // Binary float codecs carrying dynamic `byteOrder` and/or `binaryFloatRep`.
            PhysicalCodecPlan::BinaryFloat {
                byte_order,
                float_rep,
                ..
            } => {
                if let RuntimeValue::Dynamic(bo_eid) = *byte_order {
                    check("byteOrder", bo_eid, ep.byte_order_expr)?;
                }
                if let RuntimeValue::Dynamic(fr_eid) = *float_rep {
                    check("binaryFloatRep", fr_eid, ep.binary_float_rep_expr)?;
                }
            }
            // Text codecs carrying dynamic `encoding`.
            PhysicalCodecPlan::TextString { encoding, .. }
            | PhysicalCodecPlan::TextNumber { encoding, .. }
            | PhysicalCodecPlan::TextBoolean { encoding, .. }
            | PhysicalCodecPlan::TextCalendar { encoding, .. }
            | PhysicalCodecPlan::TextHexBinary { encoding, .. } => {
                if let RuntimeValue::Dynamic(enc_eid) = *encoding {
                    check("encoding", enc_eid, ep.encoding_expr)?;
                }
            }
            // Codecs without dynamic `RuntimeValue` fields.
            PhysicalCodecPlan::BinaryPacked { .. }
            | PhysicalCodecPlan::BinaryBcd { .. }
            | PhysicalCodecPlan::BinaryCalendar { .. }
            | PhysicalCodecPlan::BinaryString { .. } => {}
            // Delegate recursively to the underlying wire codec for `dfdlx:repType`.
            PhysicalCodecPlan::RepType { wire_plan, .. } => {
                self.verify_codec_runtime_values(term_id, wire_plan, ep)?;
            }
        }
        Ok(())
    }

    /// Verifies that [`SchemaCapabilities`] conservatively reflects every semantic requirement
    /// present in terms, expressions, extended framing fallbacks, and suspension plans.
    ///
    /// Note: checks soundness (if a feature is present, its capability bit MUST be set), so a
    /// cleared bit guarantees absence while a set bit remains safe even if conservative.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::InternalInvariant` if any required capability flag is missing.
    #[doc(hidden)]
    pub fn verify_capabilities(&self) -> DFDLResult<()> {
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
        // Check 1: Hidden groups or transitively hidden group references require clearing the
        // no-hidden-group infoset optimization (`HAS_HIDDEN_GROUPS`).
        let needs_hidden = self.terms.iter().flatten().any(|sem| {
            sem.framing.is_hidden
                || matches!(sem.kind, SemanticTermKind::GroupRef(ref gr) if gr.chain_is_hidden)
        });
        if needs_hidden && !self.capabilities.has_hidden_groups() {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities missing HAS_HIDDEN_GROUPS",
            );
        }
        // Check 2: Dynamic `byteOrder`/`encoding` or unsignaled UTF-16/UTF-32 requires runtime
        // BOM / encoding state tracking (`HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF`).
        let needs_dynamic_bo_enc_or_utf = self.terms.iter().flatten().any(|sem| {
            sem.framing.unsignaled_utf_bits != 0
                || sem.framing.has_dynamic_byte_order
                || sem.framing.has_dynamic_encoding
        });
        if needs_dynamic_bo_enc_or_utf && !self.capabilities.has_dynamic_bo_enc_or_unsignaled_utf() {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities missing HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF",
            );
        }
        // Check 3: Any `valueLength`/`contentLength` expression, dynamic `dfdl:property()` lookup,
        // unparsed expression, dynamic property length dep, or unparsed IVC/OVC fallback requires
        // maintaining element length spans (`HAS_LENGTH_FN_EXPRS`).
        let needs_length_fn = self.expr_inventory.iter().any(|entry| {
            !entry.parsed
                || entry.deps.uses_length_fn
                || entry.deps.uses_dynamic_property_fn
                || entry.ast.as_ref().is_some_and(expr_ast_uses_length_fn)
        }) || self.suspension_plans.iter().any(|sp| sp.uses_length_fn)
            || self.expr_plans.iter().any(|ep| ep.dynamic_prop_has_length_fn)
            || self.extended_framing.iter().any(|ef| {
                ef.ivc_fallback_raw.as_deref().is_some_and(|s| {
                    s.contains("valueLength") || s.contains("contentLength")
                }) || ef.ovc_fallback_raw.as_deref().is_some_and(|s| {
                    s.contains("valueLength") || s.contains("contentLength")
                })
            });
        if needs_length_fn && !self.capabilities.has_length_fn_exprs() {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities missing HAS_LENGTH_FN_EXPRS",
            );
        }
        Ok(())
    }

    /// Verifies Semantic IR self-consistency directly against `SemanticSchema` without consulting HIR.
    ///
    /// Useful after standalone SIR mutations or deserialization/test construction to verify that
    /// `root_element_id` exists, every pool handle (`EncodingId`, `EscapeSchemeId`, `NilPlanId`,
    /// `CalendarPlanId`, `TextFormatPlanId`, `BinaryFormatPlanId`, `ExtendedFramingId`,
    /// `StaticDelimId`, `PropertyIntrospectionId`, `StatementPlanId`, `TermExprPlanId`,
    /// `SuspensionPlanId`, `NamespaceEnvId`, `ExprId`) is in bounds, bit-length bounds satisfy
    /// `min <= max`, codecs match simple types, child/member/branch `NodeId` targets exist, and
    /// `SchemaCapabilities` is sound.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::InternalInvariant` if any handle or structural invariant fails.
    #[doc(hidden)]
    pub fn verify_self_invariants(&self) -> DFDLResult<()> {
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
        // Root element slot must be populated.
        if self.semantic_term(self.root_element_id).is_none() {
            return missing("Internal SIR invariant error: missing root SemanticTerm slot");
        }
        // Validate every populated `SemanticTerm` and its pool handles.
        for sem in self.terms_iter() {
            // Check framing and format pool indices against each pool's length.
            // `EncodingId` must point to a valid interned `EncodingKind`.
            if (sem.framing.encoding_id.0 as usize) >= self.encodings.len() {
                return missing(
                    "Internal SIR invariant error: out-of-bounds EncodingId handle",
                );
            }
            // If `EscapeSchemeId` is present, its index must be valid and `has_escape_scheme` set.
            if let Some(es_id) = sem.framing.escape_scheme_id {
                if (es_id.0 as usize) >= self.escape_schemes.len() || !sem.framing.has_escape_scheme
                {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds EscapeSchemeId handle",
                    );
                }
            }
            // `NilPlanId` must resolve in `self.nil_plans`.
            if let Some(np_id) = sem.framing.nil_plan_id {
                if (np_id.0 as usize) >= self.nil_plans.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds NilPlanId handle",
                    );
                }
            }
            // `CalendarPlanId` must resolve in `self.calendars`.
            if let Some(cal_id) = sem.framing.calendar_plan_id {
                if (cal_id.0 as usize) >= self.calendars.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds CalendarPlanId handle",
                    );
                }
            }
            // `TextFormatPlanId` must resolve in `self.text_formats`.
            if let Some(tf_id) = sem.framing.text_format_id {
                if (tf_id.0 as usize) >= self.text_formats.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds TextFormatPlanId handle",
                    );
                }
            }
            // `BinaryFormatPlanId` must resolve in `self.binary_formats`.
            if let Some(bf_id) = sem.framing.binary_format_id {
                if (bf_id.0 as usize) >= self.binary_formats.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds BinaryFormatPlanId handle",
                    );
                }
            }
            // `ExtendedFramingId` must resolve in `self.extended_framing`.
            if let Some(ef_id) = sem.framing.extended_framing_id {
                if ef_id.as_usize() >= self.extended_framing.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds ExtendedFramingId handle",
                    );
                }
            }
            // Check static delimiter pool indices on term framing and sequence separator.
            for delim in [
                sem.framing.initiator,
                sem.framing.terminator,
                sem.framing.separator,
            ] {
                if let DelimiterKind::Static(sd_id) = delim {
                    if sd_id.as_usize() >= self.static_delims.len() {
                        return missing(
                            "Internal SIR invariant error: out-of-bounds StaticDelimId handle",
                        );
                    }
                }
            }
            if let SemanticTermKind::Sequence(ref seq) = sem.kind {
                if let DelimiterKind::Static(sd_id) = seq.separator {
                    if sd_id.as_usize() >= self.static_delims.len() {
                        return missing(
                            "Internal SIR invariant error: out-of-bounds SequencePlan StaticDelimId handle",
                        );
                    }
                }
            }
            // Check cold introspection, statement, expression, and suspension pool indices.
            // `PropertyIntrospectionId` is stored off-struct in `term_introspection_ids`.
            if let Some(Some(pi_id)) = self.term_introspection_ids.get(sem.id.0 as usize) {
                if pi_id.as_usize() >= self.property_introspection.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds PropertyIntrospectionId handle",
                    );
                }
            }
            // Non-empty statement plans must index within `self.statement_plans`.
            if let Some(sp_id) = sem.statement_plan_id {
                if sp_id.as_usize() >= self.statement_plans.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds StatementPlanId handle",
                    );
                }
            }
            // Non-empty expression plans must index within `self.expr_plans`.
            if let Some(ep_id) = sem.expr_plan_id {
                if ep_id.as_usize() >= self.expr_plans.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds TermExprPlanId handle",
                    );
                }
            }
            // Non-default suspension plans must index within `self.suspension_plans`.
            if let Some(susp_id) = sem.suspension_plan_id {
                if susp_id.as_usize() >= self.suspension_plans.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds SuspensionPlanId handle",
                    );
                }
            }
            // Verify inline `stmt_flags` summary matches the pooled `StatementPlan`, and verify
            // every `setVariable` / `newVariableInstance` `ExprId` belongs to `sem.id`.
            let Some(sem_stmts) = self.statement_plan(sem.id) else {
                return missing(
                    "Internal SIR invariant error: missing StatementPlan for SemanticTerm",
                );
            };
            // Summary bitflags on hot `SemanticTerm` must agree with the cold `StatementPlan`.
            if sem.stmt_flags != StatementFlags::from_plan(sem_stmts) {
                return missing(
                    "Internal SIR invariant error: SemanticTerm stmt_flags mismatch with StatementPlan",
                );
            }
            // Validate every expression handle attached to `setVariable` and `newVariableInstance`.
            for stmt in sem_stmts
                .set_vars
                .iter()
                .flat_map(|s| s.iter())
                .chain(sem_stmts.nvi_vars.iter().flat_map(|s| s.iter()))
            {
                if let Some(eid) = stmt.expr_id {
                    // Variable statement `ExprId` must resolve in `self.expr_inventory`.
                    let Some(entry) = self.expr_entry(eid) else {
                        return missing("Internal SIR invariant error: out-of-bounds variable stmt ExprId handle");
                    };
                    // Entry ID and owning term must match `sem.id`.
                    if entry.id != eid || entry.owner != sem.id {
                        return missing("Internal SIR invariant error: variable stmt ExprId entry id/owner mismatch");
                    }
                }
            }
            // Verify namespace environment index and `TermAnalysis` bit-length ordering (`min <= max`).
            if (sem.ns_env_id.0 as usize) >= self.namespace_envs.len() {
                return missing(
                    "Internal SIR invariant error: out-of-bounds NamespaceEnvId handle",
                );
            }
            // Finite upper bit bounds must never be smaller than the lower bit bound.
            if let Some(max_bits) = sem.analysis.bit_length.max_bits() {
                if sem.analysis.bit_length.min_bits() > max_bits {
                    return missing(
                        "Internal SIR invariant error: TermAnalysis bit_length min > max",
                    );
                }
            }
            // Verify `TermExprPlan` expression IDs and kind-specific target slots.
            let Some(ep) = self.expr_plan(sem.id) else {
                return missing(
                    "Internal SIR invariant error: missing TermExprPlan for SemanticTerm",
                );
            };
            for &eid in &ep.expr_ids {
                // Every `ExprId` referenced by `TermExprPlan` must resolve cleanly in `expr_inventory`.
                let Some(entry) = self.expr_entry(eid) else {
                    return missing("Internal SIR invariant error: out-of-bounds ExprId handle");
                };
                if entry.id != eid || entry.owner != sem.id {
                    return missing("Internal SIR invariant error: ExprId entry id/owner mismatch");
                }
            }
            // Validate topological child/member/branch slots and scalar codec compatibility.
            match &sem.kind {
                // Simple elements must have a matching physical codec and bound dynamic props.
                SemanticTermKind::SimpleElement {
                    simple_type,
                    codec,
                    ..
                } => {
                    if !codec_matches_simple_type(codec, *simple_type) {
                        return missing(
                            "Internal SIR invariant error: PhysicalCodecPlan incompatible with element simple type",
                        );
                    }
                    self.verify_codec_runtime_values(sem.id, codec, ep)?;
                }
                // Complex elements must point to an existing child model-group slot.
                SemanticTermKind::ComplexElement { child_id, .. } => {
                    if self.semantic_term(*child_id).is_none() {
                        return missing(
                            "Internal SIR invariant error: ComplexElement child missing SemanticTerm slot",
                        );
                    }
                }
                // Every sequence member `NodeId` must resolve in `self.terms`.
                SemanticTermKind::Sequence(seq_plan) => {
                    for mp in &seq_plan.members {
                        if self.semantic_term(mp.member_id).is_none() {
                            return missing(
                                "Internal SIR invariant error: SequencePlan member missing slot",
                            );
                        }
                    }
                }
                // Every choice branch `NodeId` must resolve in `self.terms`.
                SemanticTermKind::Choice(ch_plan) => {
                    for bp in &ch_plan.branches {
                        if self.semantic_term(bp.branch_id).is_none() {
                            return missing(
                                "Internal SIR invariant error: ChoicePlan branch missing slot",
                            );
                        }
                    }
                }
                // Both immediate and ultimate targets of a `GroupRef` must resolve in `self.terms`.
                SemanticTermKind::GroupRef(gr_plan) => {
                    if self.semantic_term(gr_plan.immediate_target).is_none()
                        || self.semantic_term(gr_plan.ultimate_target).is_none()
                    {
                        return missing(
                            "Internal SIR invariant error: ResolvedGroupRef target missing slot",
                        );
                    }
                }
            }
        }
        // Verify global `SchemaCapabilities` conservatively covers all present features.
        self.verify_capabilities()?;
        Ok(())
    }

    /// Returns the complete [`SemanticTerm`] bundle for `id`, if present.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&SemanticTerm)` when `id` is within `self.terms` and populated; `None` otherwise.
    #[inline]
    #[must_use]
    pub fn semantic_term(&self, id: NodeId) -> Option<&SemanticTerm> {
        self.terms.get(id.0 as usize).and_then(Option::as_ref)
    }

    /// Returns the precomputed [`TermAnalysis`] for `id`, if present.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&TermAnalysis)` carrying representation, bit-length, presence, and effect facts.
    #[inline]
    #[must_use]
    pub fn term_analysis(&self, id: NodeId) -> Option<&TermAnalysis> {
        self.semantic_term(id).map(|t| &t.analysis)
    }

    /// Returns the precomputed [`PhysicalCodecPlan`] for `id` (present for simple elements).
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&PhysicalCodecPlan)` when `id` is a `SimpleElement`, or `None` for complex elements
    /// and model groups.
    #[inline]
    #[must_use]
    pub fn codec_plan(&self, id: NodeId) -> Option<&PhysicalCodecPlan> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::SimpleElement { codec, .. } => Some(codec),
            _ => None,
        })
    }

    /// Returns the precomputed [`FramingPlan`] for `id`, if present.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&FramingPlan)` describing alignment, skip regions, delimiters, and content boundary.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing Properties)
    #[inline]
    #[must_use]
    pub fn framing_plan(&self, id: NodeId) -> Option<&FramingPlan> {
        self.semantic_term(id).map(|t| &t.framing)
    }

    /// Returns the precomputed [`ChoicePlan`] for `id`, if `id` is a `Choice`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&ChoicePlan)` when `id` lowers to `SemanticTermKind::Choice`, or `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
    #[inline]
    #[must_use]
    pub fn choice_plan(&self, id: NodeId) -> Option<&ChoicePlan> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::Choice(choice) => Some(choice),
            _ => None,
        })
    }

    /// Returns the precomputed [`ResolvedGroupRef`] for `id`, if `id` is a `GroupRef`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&ResolvedGroupRef)` when `id` lowers to `SemanticTermKind::GroupRef`, or `None`
    /// otherwise.
    #[inline]
    #[must_use]
    pub fn group_ref_plan(&self, id: NodeId) -> Option<&ResolvedGroupRef> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::GroupRef(gref) => Some(gref),
            _ => None,
        })
    }

    /// Returns the precomputed [`OccurrencePlan`] for `id`, if `id` is an `Element`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&OccurrencePlan)` for `SimpleElement` or `ComplexElement`, or `None` for groups.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays & Occurrence)
    #[inline]
    #[must_use]
    pub fn occurrence_plan(&self, id: NodeId) -> Option<&OccurrencePlan> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => Some(occurrence),
            _ => None,
        })
    }

    /// Returns the precomputed [`SequencePlan`] for `id`, if `id` is a `Sequence`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&SequencePlan)` when `id` lowers to `SemanticTermKind::Sequence`, or `None`
    /// otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
    #[inline]
    #[must_use]
    pub fn sequence_plan(&self, id: NodeId) -> Option<&SequencePlan> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::Sequence(seq) => Some(seq),
            _ => None,
        })
    }

    /// Returns the precomputed [`CompiledValidationPlan`] for `id`, if `id` is an `Element`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledValidationPlan)` for element terms, or `None` for groups.
    #[inline]
    #[must_use]
    pub fn validation_plan(&self, id: NodeId) -> Option<&CompiledValidationPlan> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::SimpleElement { validation, .. }
            | SemanticTermKind::ComplexElement { validation, .. } => Some(validation),
            _ => None,
        })
    }

    /// Returns the precomputed [`StatementPlan`] for `id`, if present.
    ///
    /// Resolves `None` handles to `&EMPTY_STATEMENT_PLAN` so callers receive a valid reference
    /// whenever `id` itself exists in `self.terms`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&StatementPlan)` when `id` exists and its pool handle is valid; `None` otherwise.
    #[inline]
    #[must_use]
    pub fn statement_plan(&self, id: NodeId) -> Option<&StatementPlan> {
        self.semantic_term(id).and_then(|t| match t.statement_plan_id {
            Some(pid) => self.statement_plans.get(pid.as_usize()),
            None => Some(&EMPTY_STATEMENT_PLAN),
        })
    }

    /// Returns the precomputed [`TermExprPlan`] for `id`, if present.
    ///
    /// Resolves `None` handles to `&EMPTY_TERM_EXPR_PLAN` so expression-free terms need no
    /// entry in `self.expr_plans`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&TermExprPlan)` when `id` exists and its pool handle is valid; `None` otherwise.
    #[inline]
    #[must_use]
    pub fn expr_plan(&self, id: NodeId) -> Option<&TermExprPlan> {
        self.semantic_term(id).and_then(|t| match t.expr_plan_id {
            Some(pid) => self.expr_plans.get(pid.as_usize()),
            None => Some(&EMPTY_TERM_EXPR_PLAN),
        })
    }

    /// Returns the precomputed [`SuspensionPlan`] for `id`, if present.
    ///
    /// Resolves `None` handles to `&DEFAULT_SUSPENSION_PLAN` (`NotRequired` for both suspension
    /// and bit-offset tracking).
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&SuspensionPlan)` when `id` exists and its pool handle is valid; `None` otherwise.
    #[inline]
    #[must_use]
    pub fn suspension_plan(&self, id: NodeId) -> Option<&SuspensionPlan> {
        self.semantic_term(id).and_then(|t| match t.suspension_plan_id {
            Some(pid) => self.suspension_plans.get(pid.as_usize()),
            None => Some(&DEFAULT_SUSPENSION_PLAN),
        })
    }

    /// Returns the complete unified [`ExprId`] expression inventory for this schema.
    ///
    /// # Returns
    ///
    /// Dense slice indexed by `ExprId.0`.
    #[inline]
    #[must_use]
    pub fn expr_inventory(&self) -> &[CompiledExprEntry] {
        &self.expr_inventory
    }

    /// Looks up a [`CompiledExprEntry`] by [`ExprId`].
    ///
    /// # Arguments
    ///
    /// - `id`: Dense `ExprId` index into `self.expr_inventory`.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledExprEntry)` if `id.0` is in bounds, or `None` otherwise.
    #[inline]
    #[must_use]
    pub fn expr_entry(&self, id: ExprId) -> Option<&CompiledExprEntry> {
        self.expr_inventory.get(id.0 as usize)
    }

    /// Looks up the [`CompiledExprEntry`] owned by `term_id` matching `origin`, using O(1)
    /// direct [`ExprId`] handles on [`TermExprPlan`] whenever indexed.
    ///
    /// Falls back to scanning `ep.expr_ids` for multi-instance origins (such as individual
    /// `Assert(idx)`, `SetVariable(idx)`, or `NewVariableInstance(idx)` entries).
    ///
    /// # Arguments
    ///
    /// - `term_id`: Owning term `NodeId`.
    /// - `origin`: Expression origin tag (`InputValueCalc`, `Length`, `Assert(i)`, etc.).
    ///
    /// # Returns
    ///
    /// `Some(&CompiledExprEntry)` for the matching expression, or `None` if not declared.
    #[inline]
    #[must_use]
    pub fn term_expr_entry(
        &self,
        term_id: NodeId,
        origin: super::expr_plan::ExprOrigin,
    ) -> Option<&CompiledExprEntry> {
        let ep = self.expr_plan(term_id)?;
        // Use O(1) direct handle lookup when `TermExprPlan` caches a dedicated slot for `origin`.
        if let Some(direct) = ep.direct_expr_id(origin) {
            return direct.and_then(|eid| self.expr_entry(eid));
        }
        // Fallback linear scan over the term's expression IDs for non-direct origins.
        ep.expr_ids
            .iter()
            .filter_map(|&eid| self.expr_entry(eid))
            .find(|entry| entry.origin == origin)
    }

    /// Looks up the pre-parsed [`ExprAst`](crate::expr::ExprAst) owned by `term_id` matching `origin`.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Owning term `NodeId`.
    /// - `origin`: Expression origin tag.
    ///
    /// # Returns
    ///
    /// `Some(&ExprAst)` if an entry exists and parsed cleanly; `None` if absent or unparsed.
    #[inline]
    #[must_use]
    pub fn term_expr_ast(
        &self,
        term_id: NodeId,
        origin: super::expr_plan::ExprOrigin,
    ) -> Option<&crate::expr::ExprAst> {
        self.term_expr_entry(term_id, origin)?.ast.as_ref()
    }

    /// Returns the conservative 3-state suspension [`Requirement`] for `id`.
    ///
    /// Defaults to `Requirement::Unknown` if `id` is missing so callers never skip suspension
    /// tracking erroneously.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing & Suspensions)
    #[inline]
    #[must_use]
    pub fn term_suspension_requirement(&self, id: NodeId) -> Requirement {
        self.suspension_plan(id)
            .map_or(Requirement::Unknown, |p| p.suspension_req)
    }

    /// Returns the authoritative suspension reachability for `id` (true for `Required` or `Unknown`).
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `true` whenever unparse suspension tracking must remain active for `id`.
    #[inline]
    #[must_use]
    pub fn term_can_suspend_refined(&self, id: NodeId) -> bool {
        self.term_suspension_requirement(id).is_needed()
    }

    /// Returns `true` when `id` or any descendant depends on the start bit offset for
    /// `dfdl:contentLength` / `dfdl:valueLength` measurement (including `Unknown` uncertainty).
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) (`dfdl:contentLength` & `dfdl:valueLength`)
    #[inline]
    #[must_use]
    pub fn term_content_depends_on_bit_offset(&self, id: NodeId) -> bool {
        self.suspension_plan(id)
            .is_none_or(|p| p.bit_offset_req.is_needed())
    }

    /// Returns the 3-state [`Requirement`] governing whether unparsed start bit offsets must be tracked.
    ///
    /// # Returns
    ///
    /// Schema-wide `Requirement` (`NotRequired`, `Unknown`, or `Required`).
    #[inline]
    #[must_use]
    pub const fn unparsed_start_bits_requirement(&self) -> Requirement {
        self.unparsed_start_bits_req
    }

    /// Returns `true` when unparsed start bit tracking is required or conservatively `Unknown`.
    ///
    /// Only returns `false` when `unparsed_start_bits_req == Requirement::NotRequired` is proven.
    #[inline]
    #[must_use]
    pub const fn needs_unparsed_start_bits(&self) -> bool {
        self.unparsed_start_bits_req.is_needed()
    }

    /// Resolves an interned [`EncodingId`] from this schema's encoding pool.
    ///
    /// Falls back to `&DEFAULT_UTF8_ENCODING` if `id` is out of bounds. Slot `0` is always
    /// pre-populated with UTF-8 so standard UTF-8 schemas pay zero encoding allocation overhead.
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `EncodingId` handle.
    ///
    /// # Returns
    ///
    /// Reference to the interned `EncodingKind`, or `&DEFAULT_UTF8_ENCODING` on out-of-bounds.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Character Encodings)
    #[inline]
    #[must_use]
    pub fn encoding(&self, id: EncodingId) -> &EncodingKind {
        self.encodings
            .get(id.0 as usize)
            .unwrap_or(&DEFAULT_UTF8_ENCODING)
    }

    /// Resolves a pooled [`CalendarPlan`] referenced by [`CalendarPlanId`].
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `CalendarPlanId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&CalendarPlan)` when `id` is in bounds of `self.calendars`, or `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Properties)
    #[inline]
    #[must_use]
    pub fn calendar(&self, id: CalendarPlanId) -> Option<&CalendarPlan> {
        self.calendars.get(usize::from(id.0))
    }

    /// Returns the lowered [`CalendarPlan`] bound to term `id`, if any.
    ///
    /// Performs two O(1) slice lookups (`semantic_term(id)` then `calendars[cal_id]`).
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&CalendarPlan)` when `id` carries a `calendar_plan_id` handle.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Properties)
    #[inline]
    #[must_use]
    pub fn term_calendar(&self, id: NodeId) -> Option<&CalendarPlan> {
        self.semantic_term(id)
            .and_then(|t| t.framing.calendar_plan_id)
            .and_then(|cal_id| self.calendar(cal_id))
    }

    /// Resolves a pooled [`TextFormatPlan`] referenced by [`TextFormatPlanId`].
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `TextFormatPlanId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&TextFormatPlan)` when `id` is in bounds of `self.text_formats`, or `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Representation Properties)
    #[inline]
    #[must_use]
    pub fn text_format(&self, id: TextFormatPlanId) -> Option<&TextFormatPlan> {
        self.text_formats.get(id.as_usize())
    }

    /// Returns the lowered [`TextFormatPlan`] bound to term `id`, if non-default.
    ///
    /// Terms using default text justification, padding, and number formatting store `None`
    /// to avoid pool lookups.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&TextFormatPlan)` when `id` has non-default text formatting properties interned.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Representation Properties)
    #[inline]
    #[must_use]
    pub fn term_text_format(&self, id: NodeId) -> Option<&TextFormatPlan> {
        self.semantic_term(id)
            .and_then(|t| t.framing.text_format_id)
            .and_then(|tf_id| self.text_format(tf_id))
    }

    /// Resolves a pooled [`BinaryFormatPlan`] referenced by [`BinaryFormatPlanId`].
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `BinaryFormatPlanId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&BinaryFormatPlan)` when `id` is in bounds of `self.binary_formats`, or `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Binary Number Properties)
    #[inline]
    #[must_use]
    pub fn binary_format(&self, id: BinaryFormatPlanId) -> Option<&BinaryFormatPlan> {
        self.binary_formats.get(id.as_usize())
    }

    /// Returns the lowered [`BinaryFormatPlan`] bound to term `id`, if non-default.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&BinaryFormatPlan)` when `id` has non-default binary formatting properties interned.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Binary Number Properties)
    #[inline]
    #[must_use]
    pub fn term_binary_format(&self, id: NodeId) -> Option<&BinaryFormatPlan> {
        self.semantic_term(id)
            .and_then(|t| t.framing.binary_format_id)
            .and_then(|bf_id| self.binary_format(bf_id))
    }

    /// Returns schema-wide precomputed capability flags enabling fast-path runtime bypasses.
    ///
    /// # Returns
    ///
    /// `SchemaCapabilities` bitflags computed conservatively across all terms and expressions.
    #[inline]
    #[must_use]
    pub const fn capabilities(&self) -> SchemaCapabilities {
        self.capabilities
    }

    /// Resolves a precompiled [`CompiledStaticDelimiter`] by [`StaticDelimId`].
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `StaticDelimId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledStaticDelimiter)` when `id` is in bounds of `self.static_delims`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters & Character Classes)
    #[inline]
    #[must_use]
    pub fn static_delim(&self, id: StaticDelimId) -> Option<&CompiledStaticDelimiter> {
        self.static_delims.get(id.as_usize())
    }

    /// Resolves the [`CompiledStaticDelimiter`] for a [`DelimiterKind::Static`], returning `None`
    /// for absent or dynamic delimiters.
    ///
    /// # Arguments
    ///
    /// - `kind`: Lowered `DelimiterKind` (`None`, `Static(id)`, or `Dynamic`).
    ///
    /// # Returns
    ///
    /// `Some(&CompiledStaticDelimiter)` for `DelimiterKind::Static(id)`, or `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters & Character Classes)
    #[inline]
    #[must_use]
    pub fn delimiter_static(&self, kind: DelimiterKind) -> Option<&CompiledStaticDelimiter> {
        kind.static_id().and_then(|id| self.static_delim(id))
    }

    /// Returns the raw static delimiter literal string when `kind` is [`DelimiterKind::Static`].
    ///
    /// # Arguments
    ///
    /// - `kind`: Lowered `DelimiterKind` to inspect.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the unparsed DFDL delimiter specification literal when static.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
    #[inline]
    #[must_use]
    pub fn static_delim_raw(&self, kind: DelimiterKind) -> Option<&str> {
        self.delimiter_static(kind).map(|sd| sd.raw.as_ref())
    }

    /// Resolves a pooled [`ExtendedFramingPlan`] referenced by [`ExtendedFramingId`].
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `ExtendedFramingId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&ExtendedFramingPlan)` when `id` is in bounds of `self.extended_framing`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing Properties)
    #[inline]
    #[must_use]
    pub fn extended_framing(&self, id: ExtendedFramingId) -> Option<&ExtendedFramingPlan> {
        self.extended_framing.get(id.as_usize())
    }

    /// Returns the lowered [`ExtendedFramingPlan`] bound to term `id`, if non-default.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&ExtendedFramingPlan)` when `id` carries extended framing metadata.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing Properties)
    #[inline]
    #[must_use]
    pub fn term_extended_framing(&self, id: NodeId) -> Option<&ExtendedFramingPlan> {
        self.semantic_term(id)
            .and_then(|t| t.framing.extended_framing_id)
            .and_then(|ef_id| self.extended_framing(ef_id))
    }

    /// Resolves a cold [`PropertyIntrospectionPlan`] referenced by [`PropertyIntrospectionId`].
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `PropertyIntrospectionId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&PropertyIntrospectionPlan)` when `id` is in bounds of `self.property_introspection`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) (`dfdl:property`)
    #[inline]
    #[must_use]
    pub fn property_introspection(
        &self,
        id: PropertyIntrospectionId,
    ) -> Option<&PropertyIntrospectionPlan> {
        self.property_introspection.get(id.as_usize())
    }

    /// Returns the cold [`PropertyIntrospectionPlan`] bound to term `id`, if non-default.
    ///
    /// Used when evaluating `dfdl:property($node, $propName)` at runtime without bloating the
    /// hot `SemanticTerm` struct.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&PropertyIntrospectionPlan)` when `term_introspection_ids` stores a handle for `id`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) (`dfdl:property`)
    #[inline]
    #[must_use]
    pub fn term_property_introspection(&self, id: NodeId) -> Option<&PropertyIntrospectionPlan> {
        self.term_introspection_ids
            .get(id.0 as usize)
            .copied()
            .flatten()
            .and_then(|pi_id| self.property_introspection(pi_id))
    }

    /// Returns the static declared character [`EncodingKind`] for `id` (defaults to `UTF-8`).
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// Static `EncodingKind` resolved from `id`'s `encoding_id`, or `&DEFAULT_UTF8_ENCODING`.
    #[inline]
    #[must_use]
    pub fn term_encoding(&self, id: NodeId) -> &EncodingKind {
        self.semantic_term(id)
            .map_or(&DEFAULT_UTF8_ENCODING, |t| self.encoding(t.framing.encoding_id))
    }

    /// Resolves an interned [`EscapeSchemeId`] from this schema's escape scheme pool.
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `EscapeSchemeId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledEscapeScheme)` when `id` is in bounds of `self.escape_schemes`.
    #[inline]
    #[must_use]
    pub fn escape_scheme(&self, id: EscapeSchemeId) -> Option<&CompiledEscapeScheme> {
        self.escape_schemes.get(id.0 as usize)
    }

    /// Returns the lowered [`CompiledEscapeScheme`] bound to term `id`, if any.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledEscapeScheme)` when `id` binds an escape scheme; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Define Escape Scheme)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Text Escape Schemes)
    #[inline]
    #[must_use]
    pub fn term_escape_scheme(&self, id: NodeId) -> Option<&CompiledEscapeScheme> {
        self.semantic_term(id)
            .and_then(|t| t.framing.escape_scheme_id)
            .and_then(|es_id| self.escape_scheme(es_id))
    }

    /// Resolves an interned [`NilPlanId`] from this schema's nil plan pool.
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `NilPlanId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&NilPlan)` when `id` is in bounds of `self.nil_plans`.
    #[inline]
    #[must_use]
    pub fn nil_plan(&self, id: NilPlanId) -> Option<&NilPlan> {
        self.nil_plans.get(id.0 as usize)
    }

    /// Returns the lowered [`NilPlan`] bound to term `id`, if any.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&NilPlan)` when `id` is nillable or defines nil properties; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil Representation)
    /// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (`dfdl:nilValueDelimiterPolicy`)
    #[inline]
    #[must_use]
    pub fn term_nil_plan(&self, id: NodeId) -> Option<&NilPlan> {
        self.semantic_term(id)
            .and_then(|t| t.framing.nil_plan_id)
            .and_then(|np_id| self.nil_plan(np_id))
    }

    /// Resolves an interned [`NamespaceEnvId`] into its `(prefix, uri)` slice.
    ///
    /// Falls back to `&[]` if `id` is out of bounds.
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `NamespaceEnvId` handle.
    ///
    /// # Returns
    ///
    /// Slice of `(prefix, uri)` XML namespace bindings for `id` (or `&[]`).
    #[inline]
    #[must_use]
    pub fn namespaces(&self, id: NamespaceEnvId) -> &[(alloc::string::String, alloc::string::String)] {
        self.namespace_envs
            .get(id.0 as usize)
            .map_or(&[], Vec::as_slice)
    }

    /// Returns the in-scope XML namespace slice `(prefix, uri)` for `id`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// Slice of `(prefix, uri)` bindings active on `id` (or `&[]` if `id` is missing).
    #[inline]
    #[must_use]
    pub fn term_namespaces(&self, id: NodeId) -> &[(alloc::string::String, alloc::string::String)] {
        self.semantic_term(id)
            .map_or(&[], |t| self.namespaces(t.ns_env_id))
    }

    /// Formats an arbitrary element [`QName`](crate::types::QName) using its explicit prefix or
    /// a matching prefix from `term`'s interned SIR namespace environment.
    ///
    /// # Arguments
    ///
    /// - `term`: Enclosing/context `SemanticTerm` providing fallback `ns_env_id` bindings.
    /// - `name`: Element `QName` to format (`prefix:local_name` or `local_name`).
    ///
    /// # Returns
    ///
    /// Qualified display name `prefix:local_name` when a non-empty prefix is explicitly present
    /// or resolved from `term`'s namespace bindings; otherwise `name.local_name`.
    #[must_use]
    pub fn format_element_qname(
        &self,
        term: &SemanticTerm,
        name: &crate::types::QName,
    ) -> alloc::string::String {
        // Prefer an explicit non-empty prefix on the QName itself.
        if let Some(ref p) = name.prefix {
            if !p.is_empty() {
                return alloc::format!("{}:{}", p, name.local_name);
            }
        }
        // Otherwise search `term`'s in-scope namespace table for a prefix bound to `name.namespace`.
        if let Some(ref ns) = name.namespace {
            if let Some((pfx, _)) = self
                .namespaces(term.ns_env_id)
                .iter()
                .find(|(p, u)| !p.is_empty() && u.as_str() == ns.as_str())
            {
                return alloc::format!("{}:{}", pfx, name.local_name);
            }
        }
        name.local_name.clone()
    }

    /// Formats the [`QName`](crate::types::QName) of term `id` using its explicit prefix or a
    /// matching prefix from its interned SIR namespace environment.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(formatted_qname)` when `id` exists in `self.terms`; `None` otherwise.
    #[must_use]
    pub fn format_term_qname(&self, id: NodeId) -> Option<alloc::string::String> {
        let term = self.semantic_term(id)?;
        Some(self.format_element_qname(term, &term.name))
    }

    /// Binary-searches `prop_ns_overrides` (sorted by `NodeId.0`) for a property-specific
    /// lexical namespace environment override on `(term_id, pk)`.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Target term `NodeId`.
    /// - `pk`: Property key name whose binding scope may differ from `term_id`'s primary scope.
    ///
    /// # Returns
    ///
    /// `Some(&[(prefix, uri)])` if an override was recorded for `(term_id, pk)`; `None` otherwise.
    #[inline]
    fn lookup_prop_ns_override(
        &self,
        term_id: NodeId,
        pk: &PropertyKeyName,
    ) -> Option<&[(alloc::string::String, alloc::string::String)]> {
        if self.prop_ns_overrides.is_empty() {
            return None;
        }
        // Locate the contiguous subslice for `term_id` via binary search on sorted `NodeId.0`.
        let start = self
            .prop_ns_overrides
            .partition_point(|(nid, _, _)| nid.0 < term_id.0);
        // Scan only the matching `term_id` run for a matching `PropertyKeyName`.
        self.prop_ns_overrides
            .get(start..)
            .unwrap_or(&[])
            .iter()
            .take_while(|(nid, _, _)| *nid == term_id)
            .find(|(_, key, _)| key == pk)
            .map(|(_, _, env_id)| self.namespaces(*env_id))
    }

    /// Returns per-property lexical namespace bindings if the property originated in a different scope.
    ///
    /// Falls back to `self.term_namespaces(term_id)` when no property-level override exists.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Target term `NodeId`.
    /// - `key`: Property key convertible into `PropertyKeyName`.
    ///
    /// # Returns
    ///
    /// Slice of `(prefix, uri)` bindings applicable to `key` on `term_id`.
    #[inline]
    #[must_use]
    pub fn term_prop_namespaces(
        &self,
        term_id: NodeId,
        key: impl Into<PropertyKeyName>,
    ) -> &[(alloc::string::String, alloc::string::String)] {
        let pk = key.into();
        self.lookup_prop_ns_override(term_id, &pk)
            .unwrap_or_else(|| self.term_namespaces(term_id))
    }

    /// Returns the effective in-scope namespace slice `(prefix, uri)` for expression `origin`
    /// declared on `term_id`, matching schema compilation binding scope.
    ///
    /// Checks in priority order: (1) `CompiledExprEntry::ns_env` recorded on the lowered
    /// expression itself, (2) per-property override in `prop_ns_overrides`, and (3) the term's
    /// primary `ns_env_id`.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Owning term `NodeId`.
    /// - `origin`: Expression origin tag (`ExprOrigin`).
    ///
    /// # Returns
    ///
    /// Slice of `(prefix, uri)` bindings active where `origin` was authored.
    #[must_use]
    pub fn term_origin_namespaces(
        &self,
        term_id: NodeId,
        origin: super::expr_plan::ExprOrigin,
    ) -> &[(alloc::string::String, alloc::string::String)] {
        // Priority 1: per-expression namespace environment captured on `CompiledExprEntry`.
        if let Some(entry) = self.term_expr_entry(term_id, origin) {
            return entry
                .ns_env
                .as_deref()
                .unwrap_or_else(|| self.term_namespaces(term_id));
        }
        // Priority 2: per-property lexical scope override (e.g. inherited format scope).
        if let Some(pk) = origin.property_key_name() {
            if let Some(over) = self.lookup_prop_ns_override(term_id, &pk) {
                return over;
            }
        }
        // Priority 3: term's primary in-scope namespace environment.
        self.term_namespaces(term_id)
    }

    /// Evaluates lowered facets (or `stringAsXml`) against `val` and pushes formatted validation
    /// errors into `out`. Returns the number of diagnostics dropped if `out` could not grow.
    ///
    /// Formats `elem_name` using `term`'s interned namespace environment so error diagnostics
    /// display prefixed schema names matching user authoring.
    ///
    /// # Arguments
    ///
    /// - `term`: Lowered element `SemanticTerm`.
    /// - `val`: Logical `DfdlValue` to validate against declared facets.
    /// - `elem_name`: Element `QName` used in formatted diagnostic messages.
    /// - `byte_pos`: Optional 0-based byte offset in the input/output stream for error context.
    /// - `out`: Destination diagnostic buffer receiving `DFDLErrorKind::Validation` entries.
    ///
    /// # Returns
    ///
    /// Count of validation errors dropped if `out` reached capacity.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (XSD Simple Type Facets)
    pub fn push_facet_validation_errors(
        &self,
        term: &SemanticTerm,
        val: &crate::infoset::DfdlValue,
        elem_name: &crate::types::QName,
        byte_pos: Option<usize>,
        out: &mut Vec<DFDLError>,
    ) -> usize {
        // Resolve namespace-qualified element display name before running facet checks.
        let qname = self.format_element_qname(term, elem_name);
        // Propagate `stringAsXml` check when validating XML-in-string simple values.
        let string_as_xml = term.validation().is_some_and(|v| v.string_as_xml);
        super::validation::push_facet_validation_errors_with(
            &qname,
            string_as_xml,
            term.facets(),
            val,
            byte_pos,
            out,
        )
    }

    /// Validates `val` against lowered `xs:element/@fixed` and pushes a `Validation` error
    /// into `out` on mismatch. Returns `false` if the diagnostic could not be appended.
    ///
    /// # Arguments
    ///
    /// - `term`: Lowered element `SemanticTerm`.
    /// - `val`: Logical `DfdlValue` to compare against `@fixed`.
    /// - `st`: Element `DfdlSimpleType` governing equality semantics.
    /// - `elem_name`: Element `QName` used in diagnostic formatting.
    /// - `byte_pos`: Optional 0-based byte offset in the data stream.
    /// - `out`: Destination diagnostic buffer.
    ///
    /// # Returns
    ///
    /// `true` if validation succeeded or the error was appended; `false` if `out` could not grow.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (XSD Simple Type Constraints)
    pub fn push_fixed_value_validation_error(
        &self,
        term: &SemanticTerm,
        val: &crate::infoset::DfdlValue,
        st: DfdlSimpleType,
        elem_name: &crate::types::QName,
        byte_pos: Option<usize>,
        out: &mut Vec<DFDLError>,
    ) -> bool {
        // Format element QName for consistent validation error reporting across backends.
        let qname = self.format_element_qname(term, elem_name);
        super::validation::push_fixed_value_validation_error_with(
            &qname,
            term.fixed_value(),
            val,
            st,
            byte_pos,
            out,
        )
    }

    /// Finds a semantic element term by traversing an [`InfosetPath`](crate::types::InfosetPath)
    /// from schema root.
    ///
    /// Supports leading root-name stripping, `.` self-steps, `..` parent pops, and direct child
    /// matching through transparent model groups (`Sequence`, `Choice`, `GroupRef`).
    ///
    /// # Arguments
    ///
    /// - `path`: Parsed `InfosetPath` to resolve against the schema tree.
    ///
    /// # Returns
    ///
    /// `Some(&SemanticTerm)` for the resolved target element, or `None` if any step fails to
    /// match or `..` walks past the root.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions)
    #[must_use]
    pub fn find_term_by_path(&self, path: &crate::types::InfosetPath) -> Option<&SemanticTerm> {
        let steps = path.steps();
        // Empty path resolves directly to the schema root element.
        if steps.is_empty() {
            return self.root_term();
        }
        let root = self.root_term()?;
        let clean_root = root
            .name
            .local_name
            .split(':')
            .next_back()
            .unwrap_or(&root.name.local_name);

        // Skip an initial step if it explicitly names the schema root element.
        let mut idx = 0;
        if let Some(first) = steps.first() {
            let clean_first = first.local_name();
            if clean_first == clean_root {
                idx = 1;
            }
        }

        // Maintain an element ancestor stack so `..` can step back up cleanly.
        let mut stack: Vec<&SemanticTerm> = alloc::vec![root];
        while idx < steps.len() {
            let step = steps.get(idx)?;
            // Self step (`.`) leaves the current element on top of the stack unchanged.
            if step.is_self() {
                idx = idx.saturating_add(1);
                continue;
            }
            // Parent step (`..`) pops one level; walking above `root` returns `None`.
            if step.is_parent() {
                if stack.len() <= 1 {
                    return None;
                }
                stack.pop();
                idx = idx.saturating_add(1);
                continue;
            }

            // Collect matching child elements through nested sequences, choices, and group refs.
            let curr_term = *stack.last()?;
            let mut match_ids: Vec<NodeId> = Vec::new();
            let mut visited: Vec<NodeId> = Vec::new();
            super::path_match::collect_direct_child_element_ids_semantic(
                self,
                curr_term.id,
                step,
                &[],
                self.unqualified_path_step_policy(),
                true,
                &mut visited,
                &mut match_ids,
            );
            // Advance to the first matched child element.
            let found_id = match_ids.first().copied()?;
            let found = self.semantic_term(found_id)?;
            stack.push(found);
            idx = idx.saturating_add(1);
        }

        stack.last().copied()
    }

    /// Counts total deduplicated entries stored across all SIR format and framing pools
    /// (`encodings`, `escape_schemes`, `nil_plans`, `calendars`, `text_formats`,
    /// `binary_formats`, `static_delims`, `extended_framing`, and `property_introspection`).
    ///
    /// Useful in unit tests and telemetry checks to assert deduplication efficiency across schemas
    /// sharing identical formatting or delimiter configurations.
    ///
    /// # Returns
    ///
    /// Saturating sum of entries across the 9 format/framing deduplication pools.
    #[must_use]
    pub fn unique_format_pool_entries(&self) -> usize {
        self.encodings
            .len()
            // Escape schemes interned via `EscapeSchemeId`.
            .saturating_add(self.escape_schemes.len())
            // Nil plans interned via `NilPlanId`.
            .saturating_add(self.nil_plans.len())
            // Calendar configurations interned via `CalendarPlanId`.
            .saturating_add(self.calendars.len())
            // Non-default text formatting plans interned via `TextFormatPlanId`.
            .saturating_add(self.text_formats.len())
            // Non-default binary formatting plans interned via `BinaryFormatPlanId`.
            .saturating_add(self.binary_formats.len())
            // Compiled static delimiter specifications interned via `StaticDelimId`.
            .saturating_add(self.static_delims.len())
            // Cold extended framing plans interned via `ExtendedFramingId`.
            .saturating_add(self.extended_framing.len())
            // Cold `dfdl:property()` introspection tables interned via `PropertyIntrospectionId`.
            .saturating_add(self.property_introspection.len())
    }

    /// Test-only helper stripping an entire [`SemanticTerm`] slot to verify fail-fast `InternalInvariant`.
    ///
    /// Mutates `self.terms[id.0]` to `None` when `id` is in bounds, simulating a missing lowered
    /// term slot so tests can verify `verify_invariants` and `verify_self_invariants` catch it.
    ///
    /// # Arguments
    ///
    /// - `id`: Target slot `NodeId` to set to `None`.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn clear_term_for_test(&mut self, id: NodeId) {
        // Guard against out-of-bounds synthetic test IDs before clearing the slot.
        if let Some(slot) = self.terms.get_mut(id.0 as usize) {
            *slot = None;
        }
    }

    /// Test-only helper corrupting a simple element's codec slot to verify `verify_invariants` failure detection.
    ///
    /// Replaces a `SimpleElement` slot with a synthetic `ComplexElement` pointing at `NodeId(0)`
    /// while preserving nillable/default/occurrence/validation fields. Allows negative tests to
    /// exercise kind-mismatch detection without fabricating a full HIR mismatch.
    ///
    /// # Arguments
    ///
    /// - `id`: Target simple element `NodeId` to corrupt.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn clear_codec_plan_for_test(&mut self, id: NodeId) {
        // Replace `SimpleElement` with `ComplexElement` in place while retaining shared element fields.
        if let Some(Some(term)) = self.terms.get_mut(id.0 as usize) {
            if let SemanticTermKind::SimpleElement {
                is_nillable,
                default_value,
                occurrence,
                validation,
                ..
            } = &term.kind
            {
                term.kind = SemanticTermKind::ComplexElement {
                    child_id: NodeId(0),
                    is_nillable: *is_nillable,
                    default_value: default_value.clone(),
                    occurrence: *occurrence,
                    validation: validation.clone(),
                };
            }
        }
    }

    /// Test-only helper checking whether a `Choice` branch `branch_id` can start with `target`.
    ///
    /// # Arguments
    ///
    /// - `branch_id`: Choice branch term `NodeId`.
    /// - `target`: Element `QName` to test against branch start candidates.
    ///
    /// # Returns
    ///
    /// `true` if `target` can initiate `branch_id` during choice unparsing.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    #[must_use]
    pub fn branch_matches_qname_for_test(
        &self,
        branch_id: NodeId,
        target: &crate::types::QName,
    ) -> bool {
        super::choice::branch_matches_qname_for_test(&self.terms, branch_id, target)
    }

    /// Test-only helper mutating a [`SemanticTerm`] slot in place for negative invariant verification.
    ///
    /// No-ops gracefully when `id` is out of bounds or unpopulated.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    /// - `f`: Closure mutating `&mut SemanticTerm` in place when slot `id` is populated.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mutate_semantic_term_for_test<F: FnOnce(&mut SemanticTerm)>(
        &mut self,
        id: NodeId,
        f: F,
    ) {
        // Apply arbitrary mutation only if `id` resolves to a populated `SemanticTerm`.
        if let Some(Some(sem)) = self.terms.get_mut(id.0 as usize) {
            f(sem);
        }
    }

    /// Test-only helper mutating a [`TermExprPlan`] slot (pushing a mutable entry if needed) for negative invariant verification.
    ///
    /// If `id` previously pointed to `None` (`EMPTY_TERM_EXPR_PLAN`), clones `EMPTY` into
    /// `self.expr_plans` and updates `sem.expr_plan_id` before invoking `f`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    /// - `f`: Closure mutating the term's `TermExprPlan` in place.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mutate_expr_plan_for_test<F: FnOnce(&mut TermExprPlan)>(
        &mut self,
        id: NodeId,
        f: F,
    ) {
        let ep_id_opt = self.semantic_term(id).and_then(|t| t.expr_plan_id);
        // Allocate a dedicated mutable `TermExprPlan` slot if the term previously shared `EMPTY`.
        let target_id = match ep_id_opt {
            Some(pid) => pid,
            None => {
                // Reject silently if the test schema already saturated `u32` expression plan IDs.
                let Ok(idx) = u32::try_from(self.expr_plans.len()) else {
                    return;
                };
                self.expr_plans.push(TermExprPlan::EMPTY);
                let pid = TermExprPlanId(idx);
                if let Some(Some(sem)) = self.terms.get_mut(id.0 as usize) {
                    sem.expr_plan_id = Some(pid);
                }
                pid
            }
        };
        // Mutate the allocated or existing pooled `TermExprPlan` entry in place.
        if let Some(ep) = self.expr_plans.get_mut(target_id.as_usize()) {
            f(ep);
        }
    }

    /// Test-only helper mutating `expr_inventory` in place for negative invariant verification.
    ///
    /// Used to inject synthetic out-of-bounds IDs, unparsed `BoundExprOp`s, or lookahead overflows.
    ///
    /// # Arguments
    ///
    /// - `f`: Closure mutating `&mut Vec<CompiledExprEntry>` directly.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mutate_expr_inventory_for_test<
        F: FnOnce(&mut Vec<super::expr_plan::CompiledExprEntry>),
    >(
        &mut self,
        f: F,
    ) {
        // Expose raw vector to negative unit tests.
        f(&mut self.expr_inventory);
    }

    /// Test-only helper overriding `capabilities` for negative invariant verification.
    ///
    /// Used to verify `verify_capabilities` catches cleared capability bits when features exist.
    ///
    /// # Arguments
    ///
    /// - `caps`: Replacement `SchemaCapabilities` bitmask to install on `self`.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn set_capabilities_for_test(&mut self, caps: SchemaCapabilities) {
        // Install synthetic capability flags cleanly.
        self.capabilities = caps;
    }
}

/// Returns `true` when `codec` validly encodes/decodes the logical `DfdlSimpleType` `st`.
#[doc(hidden)]
pub fn codec_matches_simple_type(codec: &PhysicalCodecPlan, st: DfdlSimpleType) -> bool {
    match codec {
        PhysicalCodecPlan::BinaryStandardInt { simple_type, .. }
        | PhysicalCodecPlan::BinaryDecimalOrBigInt { simple_type, .. }
        | PhysicalCodecPlan::BinaryPacked { simple_type, .. }
        | PhysicalCodecPlan::BinaryBcd { simple_type, .. }
        | PhysicalCodecPlan::BinaryCalendar { simple_type, .. }
        | PhysicalCodecPlan::TextNumber { simple_type, .. }
        | PhysicalCodecPlan::TextCalendar { simple_type, .. } => *simple_type == st,
        PhysicalCodecPlan::BinaryFloat { is_double, .. } => {
            (*is_double && st == DfdlSimpleType::Double)
                || (!*is_double && st == DfdlSimpleType::Float)
        }
        PhysicalCodecPlan::BinaryBoolean { .. } | PhysicalCodecPlan::TextBoolean { .. } => {
            st == DfdlSimpleType::Boolean
        }
        PhysicalCodecPlan::BinaryHex { .. } | PhysicalCodecPlan::TextHexBinary { .. } => {
            st == DfdlSimpleType::HexBinary
        }
        PhysicalCodecPlan::BinaryString { .. } | PhysicalCodecPlan::TextString { .. } => {
            st == DfdlSimpleType::String
        }
        PhysicalCodecPlan::RepType {
            logical_type,
            rep_simple_type,
            wire_plan,
        } => {
            *logical_type == st
                && rep_simple_type.is_none_or(|rst| codec_matches_simple_type(wire_plan, rst))
        }
    }
}
