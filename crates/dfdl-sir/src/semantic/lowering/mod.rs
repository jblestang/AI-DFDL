//! Schema-IR to Semantic-IR lowering pass ([`SemanticSchema`]).
//!
//! Computes cycle-safe [`TermAnalysis`] tables, DFDL §12 [`FramingPlan`]s, precompiled
//! [`ChoicePlan`]s, normalized [`ResolvedGroupRef`] metadata, and extended
//! [`PhysicalCodecPlan`] entries for every term in a
//! `CompiledSchema` via `SemanticLowerer`.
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

use super::analysis::{EffectFlags, Requirement};
use super::calendar::CalendarPlan;
use super::choice::ChoicePlan;
use super::codec::PhysicalCodecPlan;
use super::expr_plan::{CompiledExprEntry, SuspensionPlan, TermExprPlan};
use super::format::{
    BinaryFormatPlan, ExtendedFramingPlan, PropertyIntrospectionId, PropertyIntrospectionPlan,
    TextFormatPlan,
};
use super::framing::{CompiledStaticDelimiter, EncodingId, NilPlan, StaticDelimId};
use super::group_ref::ResolvedGroupRef;
use super::sequence::{OccurrencePlan, SequencePlan};
use super::validation::{CompiledValidationPlan, StatementPlan};
use crate::common::CompiledEscapeScheme;
use crate::types::NodeId;
use dfdl_core::encoding::EncodingKind;
use dfdl_core::expr::variables::VariableDefinitions;
use dfdl_core::expr::PropertyKeyName;
use dfdl_infoset::DfdlSimpleType;
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::types::{QName, UnqualifiedPathStepPolicy};

mod pools;
mod queries;
mod term;
mod validation_ops;
mod verify;

pub use term::SemanticTerm;
pub use verify::codec_matches_simple_type;

/// Fallback static UTF-8 encoding returned when an `EncodingId` lookup falls out of bounds.
///
/// Matches slot `0` in `SemanticSchema::encodings`, which is always pre-seeded with
/// `EncodingKind::Utf8` during lowering.
pub(super) static DEFAULT_UTF8_ENCODING: EncodingKind = EncodingKind::Utf8;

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
    /// Schema requires a full `InfosetBuilder` tree during general sink-based parsing
    /// (non-empty `expr_inventory` or at least one `dfdl:occursStopValue` plan).
    pub const NEEDS_INFOSET_TREE: Self = Self(1 << 5);
    /// Schema evaluates at least one expression or variable statement during unparsing
    /// that may observe `UnparserEngine::path_stack`.
    pub const NEEDS_UNPARSE_PATH: Self = Self(1 << 6);
    /// Schema may read an element carrying `dfdl:outputValueCalc` from another unparse
    /// expression (`ovc_values` map insertion is required).
    pub const HAS_OVC_READERS: Self = Self(1 << 7);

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

    /// Returns `true` when any term declares dynamic `byteOrder` or `encoding` expressions.
    ///
    /// # Returns
    ///
    /// `true` if `HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF` (bit 2) is set; `false` otherwise.
    #[inline]
    #[must_use]
    pub const fn has_dynamic_bo_enc_or_unsignaled_utf(self) -> bool {
        (self.0 & Self::HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF.0) != 0
    }

    /// Returns `true` when general sink-based parsing must materialize an `InfosetBuilder` tree.
    #[inline]
    #[must_use]
    pub const fn needs_infoset_tree(self) -> bool {
        (self.0 & Self::NEEDS_INFOSET_TREE.0) != 0
    }

    /// Returns a copy of `self` with `NEEDS_INFOSET_TREE` (bit 5) updated.
    #[inline]
    #[must_use]
    pub const fn with_needs_infoset_tree(self, needs: bool) -> Self {
        let cleared = self.0 & !Self::NEEDS_INFOSET_TREE.0;
        let bit = if needs { Self::NEEDS_INFOSET_TREE.0 } else { 0 };
        Self(cleared | bit)
    }

    /// Returns `true` when unparsing may inspect `UnparserEngine::path_stack`.
    #[inline]
    #[must_use]
    pub const fn needs_unparse_path(self) -> bool {
        (self.0 & Self::NEEDS_UNPARSE_PATH.0) != 0
    }

    /// Returns a copy of `self` with `NEEDS_UNPARSE_PATH` (bit 6) updated.
    #[inline]
    #[must_use]
    pub const fn with_needs_unparse_path(self, needs: bool) -> Self {
        let cleared = self.0 & !Self::NEEDS_UNPARSE_PATH.0;
        let bit = if needs { Self::NEEDS_UNPARSE_PATH.0 } else { 0 };
        Self(cleared | bit)
    }

    /// Returns `true` when any unparse expression may read an `outputValueCalc` element.
    #[inline]
    #[must_use]
    pub const fn has_ovc_readers(self) -> bool {
        (self.0 & Self::HAS_OVC_READERS.0) != 0
    }

    /// Returns a copy of `self` with `HAS_OVC_READERS` (bit 7) updated.
    #[inline]
    #[must_use]
    pub const fn with_has_ovc_readers(self, has_readers: bool) -> Self {
        let cleared = self.0 & !Self::HAS_OVC_READERS.0;
        let bit = if has_readers {
            Self::HAS_OVC_READERS.0
        } else {
            0
        };
        Self(cleared | bit)
    }

    /// Constructs [`SchemaCapabilities`] from individual boolean flags.
    ///
    /// # Arguments
    ///
    /// - `has_hidden_groups`: Whether any schema term is hidden or references a hidden group.
    /// - `has_length_fn_exprs`: Whether any expression may evaluate `dfdl:valueLength` /
    ///   `dfdl:contentLength` (or cannot be statically proven free of them).
    /// - `has_dynamic_bo_enc_or_unsignaled_utf`: Whether any term uses dynamic `byteOrder`
    ///   or dynamic `encoding` expressions.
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
        // Bit 2: dynamic byte-order or encoding expressions.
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
    /// Truncates parsed `xs:dateTime` fractional seconds to millisecond precision.
    ///
    /// Defaults to `false` to preserve full XSD 1.0 / DFDL 1.0 sub-millisecond digits;
    /// enable when targeting Apache Daffodil / JVM `XMLGregorianCalendar` compatibility.
    pub truncate_datetime_to_millis: bool,
    /// When `true`, rejects proprietary `dfdlx:*` / `daf:*` extension functions at runtime (`AUD-H05`).
    pub disallow_extensions: bool,
    /// When `true`, promotes `inputValueCalc` and `dfdl:assert` missing-node / OOB infoset errors
    /// to fatal `SchemaDefinition` errors (Apache Daffodil RSDE compatibility). When `false`, they
    /// stay backtrackable `Parse` errors per GFD.240 §7.3.1 and §23.5.3 (`R2-M04`, `AUD-B05`).
    pub compat_ivc_infoset_rsde: bool,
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
            max_skip_length_in_bytes: dfdl_types::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            // Allow standard XPath expression result coercion by default (§18.5).
            disallow_expression_result_coercion: false,
            // Preserve full sub-millisecond `xs:dateTime` precision by default.
            truncate_datetime_to_millis: false,
            // Allow Daffodil-compatible extensions unless strict extension blocking is requested.
            disallow_extensions: false,
            // Default to strict GFD.240 §23.5.3 semantics (backtrackable Parse errors for IVC lookups).
            compat_ivc_infoset_rsde: false,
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
        /// Precomputed effective `TextTrimKind` for this simple element (`Lot S5`).
        effective_trim_kind: crate::types::TextTrimKind,
        /// Precomputed effective `TextJustification` for this simple element (`Lot S5`).
        effective_justification: crate::types::TextJustification,
        /// Optional XSD `default` value boxed to keep `SemanticTermKind` enum size compact.
        default_value: Option<alloc::boxed::Box<dfdl_infoset::DfdlValue>>,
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
        default_value: Option<alloc::boxed::Box<dfdl_infoset::DfdlValue>>,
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

/// Lookup key for pre-encoded static unparse delimiters (`Lot S3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EncodedUnparseDelimKey {
    /// Interned static delimiter ID.
    pub delim_id: StaticDelimId,
    /// Interned character encoding ID.
    pub encoding_id: EncodingId,
    /// Canonical `outputNewLine` kind (`R03`).
    pub nl_kind: super::OutputNewLineKind,
    /// `true` when `dfdl:encodingErrorPolicy="error"`.
    pub strict_policy: bool,
}

/// Pre-encoded byte sequence for a static delimiter (`Lot S3`).
///
/// Unparse-time encoding errors (e.g. `UnmappableCharacterException`) are omitted from the table
/// so the runtime unparser raises the exact `DFDLErrorKind::Unparse`.
pub type EncodedUnparseDelimResult = alloc::boxed::Box<[u8]>;

/// Boxed container for cold precomputed tables (`P1`–`P5`, `Lot S3`) kept off [`SemanticSchema`]
/// inline fields so `size_of::<SemanticSchema>()` stays well within its `<= 600` byte budget.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct SemanticColdTables {
    /// Sorted pool of encoding-specialized compiled static delimiters keyed by `(StaticDelimId, EncodingId)` (`P1`).
    pub(crate) encoded_delims: Vec<(
        (StaticDelimId, EncodingId),
        alloc::sync::Arc<crate::common::CompiledDelimiter>,
    )>,
    /// Sorted pool of pre-encoded static unparse delimiter bytes (`Lot S3`).
    pub(crate) encoded_unparse_delims: Vec<(EncodedUnparseDelimKey, EncodedUnparseDelimResult)>,
    /// Per-`NodeId` reachable non-hidden element `QName`s for container groups (`P2`).
    pub(crate) term_reachable_qnames: Vec<Option<alloc::boxed::Box<[QName]>>>,
    /// Sorted cold table of lazily raised static Schema Definition Errors (`P5`).
    pub(crate) term_deferred_sdes: Vec<(
        NodeId,
        super::static_rules::DeferredSdeScope,
        super::expr_plan::DeferredExprError,
    )>,
}

/// Owned component bundle passed to [`SemanticSchema::from_parts`] to construct an immutable
/// [`SemanticSchema`] while enforcing direct-arena capability invariants by construction.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SemanticSchemaParts {
    /// Entry-point root element `NodeId` within `terms`.
    pub root_element_id: NodeId,
    /// `NodeId`-indexed table of lowered `SemanticTerm` nodes (`None` for unused sparse slots).
    pub terms: Vec<Option<SemanticTerm>>,
    /// Unified `ExprId`-indexed inventory of all compiled DFDL expressions across the schema.
    pub expr_inventory: Vec<CompiledExprEntry>,
    /// Conservative 3-state requirement governing whether unparsing must track start bit offsets.
    pub unparsed_start_bits_req: Requirement,
    /// Immutable, `Send + Sync` schema-level variable declarations (§7.7, `AUD-H01`).
    pub variable_defs: VariableDefinitions,
    /// `true` when runtime execution may read/mutate variables or layers, requiring an engine-local clone.
    pub has_runtime_variables: bool,
    /// Global runtime configuration tunables copied from `CompiledSchema`.
    pub tunables: RuntimeTunables,
    /// Non-fatal Schema Definition Warnings collected during compilation and path validation.
    pub warnings: Vec<alloc::string::String>,
    /// Optional schema source identifier (file path or fixture name) for diagnostics.
    pub source_name: Option<alloc::string::String>,
    /// Deduplicated character encoding pool indexed by [`FramingPlan::encoding_id`](crate::semantic::framing::FramingPlan::encoding_id).
    pub encodings: Vec<EncodingKind>,
    /// Deduplicated escape scheme pool indexed by [`FramingPlan::escape_scheme_id`](crate::semantic::framing::FramingPlan::escape_scheme_id).
    pub escape_schemes: Vec<CompiledEscapeScheme>,
    /// Deduplicated nil representation plan pool indexed by [`FramingPlan::nil_plan_id`](crate::semantic::framing::FramingPlan::nil_plan_id).
    pub nil_plans: Vec<NilPlan>,
    /// Deduplicated lowered calendar plans indexed by [`CalendarPlanId`](crate::semantic::calendar::CalendarPlanId).
    pub calendars: Vec<CalendarPlan>,
    /// Deduplicated text formatting plans indexed by [`FramingPlan::text_format_id`](crate::semantic::framing::FramingPlan::text_format_id).
    pub text_formats: Vec<TextFormatPlan>,
    /// Deduplicated binary formatting plans indexed by [`FramingPlan::binary_format_id`](crate::semantic::framing::FramingPlan::binary_format_id).
    pub binary_formats: Vec<BinaryFormatPlan>,
    /// Deduplicated precompiled static delimiter specifications indexed by [`StaticDelimId`].
    pub static_delims: Vec<CompiledStaticDelimiter>,
    /// Sorted pool of encoding-specialized compiled static delimiters keyed by `(StaticDelimId, EncodingId)` (`P1`).
    pub encoded_delims: Vec<(
        (StaticDelimId, EncodingId),
        alloc::sync::Arc<crate::common::CompiledDelimiter>,
    )>,
    /// Sorted pool of pre-encoded static unparse delimiter bytes (`Lot S3`).
    pub encoded_unparse_delims: Vec<(EncodedUnparseDelimKey, EncodedUnparseDelimResult)>,
    /// Deduplicated rare operational framing plans indexed by [`FramingPlan::extended_framing_id`](crate::semantic::framing::FramingPlan::extended_framing_id).
    pub extended_framing: Vec<ExtendedFramingPlan>,
    /// Deduplicated cold `dfdl:property()` introspection pool indexed by `term_introspection_ids`.
    pub property_introspection: Vec<PropertyIntrospectionPlan>,
    /// Per-`NodeId` cold introspection handle (kept off [`SemanticTerm`] to minimize hot-path footprint).
    pub term_introspection_ids: Vec<Option<PropertyIntrospectionId>>,
    /// Pooled per-term statement payloads indexed by [`SemanticTerm::statement_plan_id`].
    pub statement_plans: Vec<StatementPlan>,
    /// Pooled per-term expression plans indexed by [`SemanticTerm::expr_plan_id`].
    pub expr_plans: Vec<TermExprPlan>,
    /// Pooled per-term suspension plans indexed by [`SemanticTerm::suspension_plan_id`].
    pub suspension_plans: Vec<SuspensionPlan>,
    /// Schema-wide static capabilities enabling O(1) runtime fast-path bypasses.
    pub capabilities: SchemaCapabilities,
    /// Deduplicated in-scope XML namespace environment pool indexed by [`SemanticTerm::ns_env_id`].
    pub namespace_envs: Vec<Vec<(alloc::string::String, alloc::string::String)>>,
    /// Per-property namespace binding overrides (only populated when imported/merged formats differ).
    pub prop_ns_overrides: Vec<(NodeId, PropertyKeyName, NamespaceEnvId)>,
    /// Per-`NodeId` reachable non-hidden element `QName`s for container groups (`P2`).
    ///
    /// Indexed by `term_id.0 as usize`; populated for `Sequence`, `Choice`, and `GroupRef` nodes.
    pub term_reachable_qnames: Vec<Option<alloc::boxed::Box<[QName]>>>,
    /// Sorted cold table of lazily raised static Schema Definition Errors (`P5`).
    pub term_deferred_sdes: Vec<(
        NodeId,
        super::static_rules::DeferredSdeScope,
        super::expr_plan::DeferredExprError,
    )>,
}

/// Monotonic `#![no_std]` schema identity tag allowing `InfosetArena` to keep its interned
/// `QName` table across `reset()` calls when reused against the same compiled schema (`O1`).
static NEXT_SCHEMA_UID: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(1);

/// Non-zero opaque identifier assigned to each lowered [`SemanticSchema`] instance.
///
/// Intentionally compares equal to any other `SchemaUid` in `PartialEq` so two structurally
/// identical compiled schemas continue to compare equal.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SchemaUid(usize);

impl SchemaUid {
    /// Allocates the next non-zero schema identity token.
    #[inline]
    pub(crate) fn next() -> Self {
        let id = NEXT_SCHEMA_UID.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        Self(if id == 0 { 1 } else { id })
    }

    /// Returns the raw integer identity (`0` only for uninitialized `Default` schemas).
    #[inline]
    pub(crate) const fn raw(self) -> usize {
        self.0
    }
}

impl PartialEq for SchemaUid {
    #[inline]
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for SchemaUid {}

/// Precomputed Semantic IR terms, expression inventory, global context, and deduplicated format pools aligned by `NodeId` slot.
///
/// Serves as the immutable compiled schema artifact passed to `ParserEngine`, `UnparserEngine`,
/// and `dfdl-jit`. Every term is stored at its `NodeId` index in `terms`, while repeated heavy
/// sub-plans are interned into compact pools to reduce per-term memory footprint and cache misses.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SemanticSchema {
    /// Monotonic schema identity token (`0` for `Default` shells) for `InfosetArena` binding (`O1`).
    pub(crate) schema_uid: SchemaUid,
    /// Entry-point root element `NodeId` within `terms`.
    pub(crate) root_element_id: NodeId,
    /// `NodeId`-indexed table of lowered `SemanticTerm` nodes (`None` for unused sparse slots).
    pub(crate) terms: Vec<Option<SemanticTerm>>,
    /// Unified `ExprId`-indexed inventory of all compiled DFDL expressions across the schema.
    pub(crate) expr_inventory: Vec<CompiledExprEntry>,
    /// Conservative 3-state requirement governing whether unparsing must track start bit offsets.
    pub(crate) unparsed_start_bits_req: Requirement,
    /// Immutable, `Send + Sync` schema-level variable declarations (§7.7, `AUD-H01`).
    pub(crate) variable_defs: VariableDefinitions,
    /// `true` when runtime execution may read/mutate variables or layers, requiring an engine-local clone.
    pub(crate) has_runtime_variables: bool,
    /// Global runtime configuration tunables copied from `CompiledSchema`.
    pub(crate) tunables: RuntimeTunables,
    /// Non-fatal Schema Definition Warnings collected during compilation and path validation.
    pub(crate) warnings: Vec<alloc::string::String>,
    /// Optional schema source identifier (file path or fixture name) for diagnostics.
    pub(crate) source_name: Option<alloc::string::String>,
    /// Deduplicated character encoding pool indexed by [`FramingPlan::encoding_id`].
    ///
    /// Slot `0` is always seeded with `EncodingKind::Utf8` so UTF-8 terms share handle `0` without
    /// scanning or extra allocations (`u16` index space capped at `65535` distinct encodings).
    pub(crate) encodings: Vec<EncodingKind>,
    /// Deduplicated escape scheme pool indexed by [`FramingPlan::escape_scheme_id`].
    ///
    /// Populated only for terms with an active `dfdl:escapeSchemeRef`; unescaped terms store
    /// `None` on `FramingPlan` (`u16` index space).
    pub(crate) escape_schemes: Vec<CompiledEscapeScheme>,
    /// Deduplicated nil representation plan pool indexed by [`FramingPlan::nil_plan_id`].
    ///
    /// Shared across terms declaring identical `nilKind`/`nilValue` behavior (`u16` index space).
    pub(crate) nil_plans: Vec<NilPlan>,
    /// Deduplicated lowered calendar plans indexed by [`CalendarPlanId`].
    ///
    /// Shared across date/time/dateTime terms with matching pattern, timezone, and binary rep
    /// (`u16` index space).
    pub(crate) calendars: Vec<CalendarPlan>,
    /// Deduplicated text formatting plans indexed by [`FramingPlan::text_format_id`].
    ///
    /// Stores non-default text padding, trimming, justification, and text number/boolean
    /// configuration (`u16` index space).
    pub(crate) text_formats: Vec<TextFormatPlan>,
    /// Deduplicated binary formatting plans indexed by [`FramingPlan::binary_format_id`].
    ///
    /// Stores non-default binary signedness/float/packed formatting metadata (`u16` index space).
    pub(crate) binary_formats: Vec<BinaryFormatPlan>,
    /// Deduplicated precompiled static delimiter specifications indexed by [`StaticDelimId`].
    ///
    /// Precompiles `%NL;`, `%WSP*;`, `%ES;`, and multi-character literals once per distinct pattern
    /// (`u16` index space).
    pub(crate) static_delims: Vec<CompiledStaticDelimiter>,
    /// Deduplicated rare operational framing plans indexed by [`FramingPlan::extended_framing_id`].
    ///
    /// Offloads cold layer, empty-value-delimiter policy, and raw IVC/OVC fallback strings from
    /// hot `FramingPlan` fields (`u16` index space).
    pub(crate) extended_framing: Vec<ExtendedFramingPlan>,
    /// Deduplicated cold `dfdl:property()` introspection pool indexed by `term_introspection_ids`.
    ///
    /// Avoids bloating `SemanticTerm` when `dfdl:property($node, $prop)` is never invoked.
    pub(crate) property_introspection: Vec<PropertyIntrospectionPlan>,
    /// Per-`NodeId` cold introspection handle (kept off [`SemanticTerm`] to minimize hot-path footprint).
    ///
    /// Indexed by `term_id.0 as usize`; `None` indicates either an unused slot or empty introspection.
    pub(crate) term_introspection_ids: Vec<Option<PropertyIntrospectionId>>,
    /// Pooled per-term statement payloads indexed by [`SemanticTerm::statement_plan_id`].
    ///
    /// Deduplicated via `u16` indices; statement-free terms use `None` and resolve to
    /// `&EMPTY_STATEMENT_PLAN`.
    pub(crate) statement_plans: Vec<StatementPlan>,
    /// Pooled per-term expression plans indexed by [`SemanticTerm::expr_plan_id`].
    ///
    /// Uses dense `u32` indices directly without linear scanning; expression-free terms store
    /// `None` and resolve to `&EMPTY_TERM_EXPR_PLAN`.
    pub(crate) expr_plans: Vec<TermExprPlan>,
    /// Pooled per-term suspension plans indexed by [`SemanticTerm::suspension_plan_id`].
    ///
    /// Uses `u32` indices with bounded (`< 128`) deduplication; default constant-length terms
    /// store `None` and resolve to `&DEFAULT_SUSPENSION_PLAN`.
    pub(crate) suspension_plans: Vec<SuspensionPlan>,
    /// Schema-wide static capabilities enabling O(1) runtime fast-path bypasses.
    ///
    /// Sound over-approximation checked by `verify_capabilities` after lowering.
    pub(crate) capabilities: SchemaCapabilities,
    /// Deduplicated in-scope XML namespace environment pool indexed by [`SemanticTerm::ns_env_id`].
    ///
    /// Slot `0` (`NamespaceEnvId::EMPTY`) is always the empty binding vector `&[]`.
    pub(crate) namespace_envs: Vec<Vec<(alloc::string::String, alloc::string::String)>>,
    /// Per-property namespace binding overrides (only populated when imported/merged formats differ).
    ///
    /// Sorted by `NodeId.0` after lowering so `lookup_prop_ns_override` can binary-search via
    /// `partition_point`.
    pub(crate) prop_ns_overrides: Vec<(NodeId, PropertyKeyName, NamespaceEnvId)>,
    /// Boxed cold precomputed tables (`P1`–`P5`) keeping `size_of::<SemanticSchema>() <= 600`.
    pub(crate) cold_tables: Option<alloc::boxed::Box<SemanticColdTables>>,
}

impl SemanticSchema {
    /// Constructs a [`SemanticSchema`] from lowered [`SemanticSchemaParts`].
    ///
    /// # Arguments
    ///
    /// - `parts`: Owned lowered tables, pools, metadata, and baseline capability flags.
    ///
    /// # Returns
    ///
    /// Finalized [`SemanticSchema`].
    #[must_use]
    pub fn from_parts(parts: SemanticSchemaParts) -> Self {
        let has_cold = !parts.encoded_delims.is_empty()
            || !parts.encoded_unparse_delims.is_empty()
            || !parts.term_reachable_qnames.is_empty()
            || !parts.term_deferred_sdes.is_empty();
        let cold_tables = has_cold.then(|| {
            alloc::boxed::Box::new(SemanticColdTables {
                encoded_delims: parts.encoded_delims,
                encoded_unparse_delims: parts.encoded_unparse_delims,
                term_reachable_qnames: parts.term_reachable_qnames,
                term_deferred_sdes: parts.term_deferred_sdes,
            })
        });
        Self {
            schema_uid: SchemaUid::next(),
            root_element_id: parts.root_element_id,
            terms: parts.terms,
            expr_inventory: parts.expr_inventory,
            unparsed_start_bits_req: parts.unparsed_start_bits_req,
            variable_defs: parts.variable_defs,
            has_runtime_variables: parts.has_runtime_variables,
            tunables: parts.tunables,
            warnings: parts.warnings,
            source_name: parts.source_name,
            encodings: parts.encodings,
            escape_schemes: parts.escape_schemes,
            nil_plans: parts.nil_plans,
            calendars: parts.calendars,
            text_formats: parts.text_formats,
            binary_formats: parts.binary_formats,
            static_delims: parts.static_delims,
            extended_framing: parts.extended_framing,
            property_introspection: parts.property_introspection,
            term_introspection_ids: parts.term_introspection_ids,
            statement_plans: parts.statement_plans,
            expr_plans: parts.expr_plans,
            suspension_plans: parts.suspension_plans,
            capabilities: parts.capabilities,
            namespace_envs: parts.namespace_envs,
            prop_ns_overrides: parts.prop_ns_overrides,
            cold_tables,
        }
    }

    /// Consumes this [`SemanticSchema`] and returns its owned [`SemanticSchemaParts`].
    ///
    /// Mirrors [`SemanticSchema::from_parts`] 1:1 so downstream crates (such as
    /// schema-rewriting or transformation passes) can derive a new validated schema from an immutable compiled baseline.
    #[must_use]
    pub fn into_parts(self) -> SemanticSchemaParts {
        let (encoded_delims, encoded_unparse_delims, term_reachable_qnames, term_deferred_sdes) =
            match self.cold_tables {
                Some(ct) => (
                    ct.encoded_delims,
                    ct.encoded_unparse_delims,
                    ct.term_reachable_qnames,
                    ct.term_deferred_sdes,
                ),
                None => (Vec::new(), Vec::new(), Vec::new(), Vec::new()),
            };
        SemanticSchemaParts {
            root_element_id: self.root_element_id,
            terms: self.terms,
            expr_inventory: self.expr_inventory,
            unparsed_start_bits_req: self.unparsed_start_bits_req,
            variable_defs: self.variable_defs,
            has_runtime_variables: self.has_runtime_variables,
            tunables: self.tunables,
            warnings: self.warnings,
            source_name: self.source_name,
            encodings: self.encodings,
            escape_schemes: self.escape_schemes,
            nil_plans: self.nil_plans,
            calendars: self.calendars,
            text_formats: self.text_formats,
            binary_formats: self.binary_formats,
            static_delims: self.static_delims,
            encoded_delims,
            encoded_unparse_delims,
            extended_framing: self.extended_framing,
            property_introspection: self.property_introspection,
            term_introspection_ids: self.term_introspection_ids,
            statement_plans: self.statement_plans,
            expr_plans: self.expr_plans,
            suspension_plans: self.suspension_plans,
            capabilities: self.capabilities,
            namespace_envs: self.namespace_envs,
            prop_ns_overrides: self.prop_ns_overrides,
            term_reachable_qnames,
            term_deferred_sdes,
        }
    }

    /// Returns this schema's non-zero identity token for `InfosetArena` `QName` table binding (`O1`).
    ///
    /// Returns `0` only for uninitialized `SemanticSchema::default()` shells.
    #[inline]
    #[must_use]
    pub const fn schema_uid(&self) -> usize {
        self.schema_uid.raw()
    }

    /// Returns the number of `NodeId`-indexed term slots in this schema (including empty slots).
    #[inline]
    #[must_use]
    pub fn term_slot_count(&self) -> usize {
        self.terms.len()
    }

    /// Returns the `QName` stored at `NodeId` slot `slot`, or `None` if the slot is empty or out of range.
    #[inline]
    #[must_use]
    pub fn term_qname(&self, slot: usize) -> Option<&QName> {
        self.terms
            .get(slot)
            .and_then(|o| o.as_ref())
            .map(|t| &t.name)
    }
}

// Compile-time guarantee that lowered `SemanticSchema` is `Send + Sync` (`AUD-H01`).
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SemanticSchema>();
};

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
            .map_err(|_| DFDLError::limit_static(dfdl_types::LimitKind::General, overflow_msg));
    }
    // Guard against `u16` index overflow before pushing a new entry.
    let idx = u16::try_from(pool.len())
        .map_err(|_| DFDLError::limit_static(dfdl_types::LimitKind::TunableLimit, overflow_msg))?;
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
pub fn expr_ast_uses_length_fn(ast: &dfdl_core::expr::ast::ExprAst) -> bool {
    use dfdl_core::expr::ast::ExprAst;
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
pub fn expr_ast_references_variable(ast: &dfdl_core::expr::ast::ExprAst) -> bool {
    use dfdl_core::expr::ast::ExprAst;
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

/// Conservatively checks whether `ast` contains any path step whose bare local name
/// matches `ovc_local_names`, or contains a wildcard/unparsed predicate that could match any node.
#[doc(hidden)]
pub fn expr_ast_may_read_any_local_name(
    ast: &dfdl_core::expr::ast::ExprAst,
    ovc_local_names: &[&str],
) -> bool {
    expr_ast_may_read_any_local_name_or_self(ast, ovc_local_names, false)
}

/// Conservatively checks whether `ast` may read any node in `ovc_local_names` or, when
/// `match_self` is `true`, references the current node via `.` (`StepTarget::SelfNode`).
///
/// Used when computing `HAS_OVC_READERS` so post-OVC statements attached to an OVC element
/// (such as `dfdl:setVariable` reading `{ . }`) trigger `ovc_values` caching during unparse.
#[doc(hidden)]
pub fn expr_ast_may_read_any_local_name_or_self(
    ast: &dfdl_core::expr::ast::ExprAst,
    ovc_local_names: &[&str],
    match_self: bool,
) -> bool {
    use dfdl_core::expr::ast::ExprAst;
    use dfdl_core::types::StepTarget;
    match ast {
        ExprAst::Literal(_) | ExprAst::Variable(_) => false,
        ExprAst::Path(path) => path.steps().iter().any(|step| {
            let target_hit = match &step.target {
                StepTarget::SelfNode => match_self,
                StepTarget::ParentNode => false,
                StepTarget::Unprefixed(s) => {
                    let local = s.rsplit(':').next().unwrap_or(s.as_str());
                    local == "*" || ovc_local_names.contains(&local)
                }
                StepTarget::QName(q) => {
                    let local = q
                        .local_name
                        .rsplit(':')
                        .next()
                        .unwrap_or(q.local_name.as_str());
                    local == "*" || ovc_local_names.contains(&local)
                }
                StepTarget::Clark { local, .. } | StepTarget::Prefixed { local, .. } => {
                    local == "*" || ovc_local_names.contains(&local.as_str())
                }
                StepTarget::Wildcard => true,
            };
            target_hit
                || step.predicate_ast.as_ref().is_some_and(|p| {
                    expr_ast_may_read_any_local_name_or_self(p, ovc_local_names, match_self)
                })
                || (step.predicate_ast.is_none() && step.predicate_expr.is_some())
        }),
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            expr_ast_may_read_any_local_name_or_self(cond, ovc_local_names, match_self)
                || expr_ast_may_read_any_local_name_or_self(then_expr, ovc_local_names, match_self)
                || expr_ast_may_read_any_local_name_or_self(else_expr, ovc_local_names, match_self)
        }
        ExprAst::Unary { expr, .. } => {
            expr_ast_may_read_any_local_name_or_self(expr, ovc_local_names, match_self)
        }
        ExprAst::Binary { left, right, .. } => {
            expr_ast_may_read_any_local_name_or_self(left, ovc_local_names, match_self)
                || expr_ast_may_read_any_local_name_or_self(right, ovc_local_names, match_self)
        }
        ExprAst::FnCall { args, .. } => args
            .iter()
            .any(|a| expr_ast_may_read_any_local_name_or_self(a, ovc_local_names, match_self)),
    }
}

#[cfg(test)]
mod semantic_schema_parts_tests {
    use super::{SemanticSchema, SemanticSchemaParts};
    use alloc::string::String;

    /// Verifies `SemanticSchema::from_parts` construction and warning/inventory accessors.
    #[test]
    fn test_semantic_schema_from_parts_and_accessors() {
        let parts = SemanticSchemaParts {
            warnings: alloc::vec![String::from("w1")],
            ..SemanticSchemaParts::default()
        };
        let mut schema = SemanticSchema::from_parts(parts);
        assert!(schema.expr_inventory().is_empty());
        assert_eq!(schema.warnings(), &[String::from("w1")]);
        schema.push_warning(String::from("w2"));
        assert_eq!(
            schema.into_warnings(),
            alloc::vec![String::from("w1"), String::from("w2")]
        );
    }

    /// Verifies `into_parts` -> `from_parts` roundtrips fields and pool tables identically.
    #[test]
    fn test_semantic_schema_into_parts_roundtrip() {
        let orig = SemanticSchema::from_parts(SemanticSchemaParts {
            warnings: alloc::vec![String::from("warn-a")],
            source_name: Some(String::from("test.dfdl.xsd")),
            ..SemanticSchemaParts::default()
        });
        let rebuilt = SemanticSchema::from_parts(orig.clone().into_parts());
        assert_eq!(rebuilt.root_element_id(), orig.root_element_id());
        assert_eq!(rebuilt.warnings(), orig.warnings());
        assert_eq!(rebuilt.source_name(), orig.source_name());
        assert_eq!(rebuilt.term_slot_count(), orig.term_slot_count());
        assert_eq!(rebuilt.expr_inventory().len(), orig.expr_inventory().len());
        assert_ne!(rebuilt.schema_uid(), orig.schema_uid());
    }
}
