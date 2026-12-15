//! Shared Semantic IR backend capability contract (`BackendProfile`, `CapabilityReport`).
//!
//! Centralizes static eligibility analysis over lowered SIR plans so `ParserEngine`,
//! `UnparserEngine`, `dfdl-jit`, and the portable streaming validator share one explicit
//! capability boundary without duplicating ad-hoc feature checks.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::encoding::EncodingKind;
use crate::infoset::DfdlSimpleType;
use crate::io::traits::BitOrder;
use crate::limits::MAX_COMPILE_GRAPH_DEPTH;
use crate::schema::ir::{
    BinaryFloatRep, CompiledSchema, CompiledTerm, CompiledType, DfdlProp, LengthKind, NodeId,
    OccursCountKind, ParseUnparsePolicy, Representation, SequenceKind, TermKind,
};

use super::analysis::EffectFlags;
use super::choice::{ChoiceParseDispatch, ChoicePlan};
use super::codec::PhysicalCodecPlan;
use super::expr_plan::ExprOrigin;
use super::framing::{ContentBoundary, DelimiterKind, FramingPlan};

/// Maximum fixed element occurrences permitted by the native Cranelift JIT backend.
const JIT_MAX_SCALAR_ARRAY: usize = 65_536;
const JIT_MAX_COMPLEX_ARRAY: usize = 64;

/// Target execution backend profile evaluated by [`analyze_capability`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendProfile {
    /// Complete-buffer or streaming portable fixed-binary validator (`kernel::validator`).
    PortableBinaryValidator,
    /// Native Cranelift JIT decoder (`dfdl-jit`).
    NativeJitDecoder,
    /// Native Cranelift JIT encoder (`dfdl-jit`).
    NativeJitEncoder,
    /// Full general-purpose DFDL 1.0 interpreter (`ParserEngine` / `UnparserEngine`).
    FullInterpreter,
}

/// Overall capability outcome returned for a schema or subtree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityStatus {
    /// Entire analyzed subtree satisfies all requirements of the requested profile.
    Supported,
    /// Subtree is executable on the profile under runtime bounds/guard checks (e.g. partial JIT choice filtering).
    SupportedWithGuards,
    /// One or more terms require features unavailable on the requested backend profile.
    Unsupported,
}

/// Typed reason explaining why a specific schema term cannot execute on a [`BackendProfile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsupportedReason {
    /// Referenced term `NodeId` does not exist in the compiled schema arena.
    MissingTerm(NodeId),
    /// Required lowered Semantic IR plan was absent for term `NodeId`.
    MissingSemanticPlan(NodeId),
    /// Schema graph exceeded `MAX_COMPILE_GRAPH_DEPTH` or contains an illegal cycle.
    GraphCycleOrDepth,
    /// Term uses non-binary representation outside plain fixed ASCII text.
    NonBinaryRepresentation,
    /// Simple type or physical wire codec is outside the profile's supported subset.
    UnsupportedSimpleType(DfdlSimpleType),
    /// Term uses an unsupported `dfdl:lengthKind` or dynamic length boundary.
    UnsupportedLengthKind(LengthKind),
    /// Term relies on a runtime expression or dynamic property evaluation.
    DynamicPropertyOrExpression(&'static str),
    /// Nillable elements are unsupported by the restricted profile.
    NillableUnsupported,
    /// Element multiplicity or `occursCountKind` is dynamic or unsupported.
    VariableOrDynamicOccurs,
    /// `dfdl:sequenceKind="unordered"` is outside the profile's supported subset.
    UnorderedSequenceUnsupported,
    /// Statement or execution policy (variables, hidden group, assert/discriminator, policy) is unsupported.
    UnsupportedStatement(&'static str),
    /// Choice dispatch strategy or branch keys are unsupported.
    UnsupportedChoiceDispatch,
    /// Byte order or bit order combination is unsupported.
    UnsupportedByteOrBitOrder,
    /// Delimiters, skips, or alignment requirements exceed the profile's fixed-layout model.
    UnalignedFramingOrSkip,
    /// Term applies a `dfdlx:layer` transform.
    LayerTransformUnsupported,
    /// Term applies a `dfdl:escapeSchemeRef`.
    EscapeSchemeUnsupported,
}

/// Single term-level capability diagnostic with source node identity and typed reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityDiagnostic {
    /// Schema term identifier where the capability violation occurred.
    pub term_id: NodeId,
    /// Human-readable term name.
    pub term_name: String,
    /// Specific reason the term is unsupported on the analyzed profile.
    pub reason: UnsupportedReason,
}

/// Explicit runtime guard obligation required when [`CapabilityStatus::SupportedWithGuards`]
/// is returned for a schema or subtree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityGuard {
    /// Choice contains one or more unsupported branches skipped on the target backend
    /// (`dfdl-jit` partial choice filtering; incompatible tags fall back to interpreter).
    PartialChoiceBranchFiltering {
        /// Owning choice term identifier.
        choice_term_id: NodeId,
        /// Number of choice branches declined for specialized execution.
        skipped_branches: usize,
    },
}

/// Structured backend eligibility report produced by [`analyze_capability`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityReport {
    /// Requested target backend profile.
    pub profile: BackendProfile,
    /// Subtree root term identifier.
    pub root_term_id: NodeId,
    /// Aggregate compatibility status.
    pub status: CapabilityStatus,
    /// Number of terms in the subtree that satisfied the profile checks.
    pub supported_term_count: usize,
    /// Explicit typed runtime guards required to execute this subtree safely.
    pub guards: Vec<CapabilityGuard>,
    /// Ordered diagnostics describing unsupported constructs (empty when `Supported`).
    pub reasons: Vec<CapabilityDiagnostic>,
}

impl CapabilityReport {
    /// Returns `true` when the subtree can execute on [`Self::profile`].
    #[inline]
    #[must_use]
    pub const fn is_supported(&self) -> bool {
        !matches!(self.status, CapabilityStatus::Unsupported)
    }

    /// Returns the first recorded unsupported diagnostic, if any.
    #[inline]
    #[must_use]
    pub fn first_reason(&self) -> Option<&CapabilityDiagnostic> {
        self.reasons.first()
    }
}

impl core::fmt::Display for CapabilityDiagnostic {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match &self.reason {
            UnsupportedReason::UnsupportedChoiceDispatch => write!(
                f,
                "term '{}' uses unsupported choiceDispatchKey or explicit choiceLength",
                self.term_name
            ),
            other => write!(f, "term '{}' unsupported: {:?}", self.term_name, other),
        }
    }
}

/// Evaluates whether the schema subtree rooted at `root_id` satisfies `profile` contracts.
///
/// For [`BackendProfile::FullInterpreter`], `Supported` indicates verified structural
/// and lowered SIR completeness across terms reachable from `root_id` (not a claim of
/// exhaustive DFDL 1.0 runtime coverage).
#[must_use]
pub fn analyze_capability(
    schema: &CompiledSchema,
    root_id: NodeId,
    profile: BackendProfile,
) -> CapabilityReport {
    let mut report = CapabilityReport {
        profile,
        root_term_id: root_id,
        status: CapabilityStatus::Supported,
        supported_term_count: 0,
        guards: Vec::new(),
        reasons: Vec::new(),
    };

    let Some(root_term) = schema.get_term(root_id) else {
        report.status = CapabilityStatus::Unsupported;
        report.reasons.push(CapabilityDiagnostic {
            term_id: root_id,
            term_name: String::from("<missing>"),
            reason: UnsupportedReason::MissingTerm(root_id),
        });
        return report;
    };

    if matches!(profile, BackendProfile::FullInterpreter) {
        if schema.verify_sir_invariants().is_err() {
            report.status = CapabilityStatus::Unsupported;
            report.reasons.push(CapabilityDiagnostic {
                term_id: root_id,
                term_name: root_term.name.local_name.clone(),
                reason: UnsupportedReason::MissingSemanticPlan(root_id),
            });
        } else {
            report.supported_term_count = count_reachable_terms(schema, root_id);
        }
        return report;
    }

    match &root_term.kind {
        TermKind::Element(elem) if matches!(elem.type_ir, CompiledType::Complex(_)) => {}
        TermKind::Element(_) => {
            let root_len_kind = schema
                .framing_plan(root_id)
                .map_or(crate::schema::ir::LengthKind::Implicit, |f| f.length_kind);
            report.status = CapabilityStatus::Unsupported;
            report.reasons.push(CapabilityDiagnostic {
                term_id: root_id,
                term_name: root_term.name.local_name.clone(),
                reason: UnsupportedReason::UnsupportedLengthKind(root_len_kind),
            });
            return report;
        }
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

    report.reasons = reasons;
    report.guards = guards;
    report.supported_term_count = supported_term_count;
    report.status = if !report.reasons.is_empty() {
        CapabilityStatus::Unsupported
    } else if !report.guards.is_empty() {
        CapabilityStatus::SupportedWithGuards
    } else {
        CapabilityStatus::Supported
    };
    report
}

/// Evaluates whether a single direct choice branch `branch_id` satisfies `profile` contracts
/// (used by `dfdl-jit` partial choice filtering without duplicating common property checks).
#[must_use]
pub fn analyze_choice_branch_capability(
    schema: &CompiledSchema,
    branch_id: NodeId,
    profile: BackendProfile,
) -> CapabilityReport {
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
        walk_subtree(branch_id, 0, false, true, &mut visiting, &mut ctx);
    }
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

fn count_reachable_terms(schema: &CompiledSchema, root_id: NodeId) -> usize {
    let mut seen = alloc::vec![false; schema.terms().len()];
    let mut count = 0usize;
    let mut worklist = alloc::vec![root_id];
    while let Some(nid) = worklist.pop() {
        let idx = nid.0 as usize;
        if seen.get(idx).copied().unwrap_or(true) {
            continue;
        }
        let Some(term) = schema.get_term(nid) else {
            continue;
        };
        if let Some(flag) = seen.get_mut(idx) {
            *flag = true;
        }
        count = count.saturating_add(1);
        match &term.kind {
            TermKind::Element(el) => {
                if let CompiledType::Complex(cid) = el.type_ir {
                    worklist.push(cid);
                }
            }
            TermKind::Sequence(seq) => worklist.extend_from_slice(&seq.members),
            TermKind::Choice(ch) => worklist.extend_from_slice(&ch.branches),
            TermKind::GroupRef(tid) => worklist.push(*tid),
        }
    }
    count
}

struct WalkState<'a> {
    schema: &'a CompiledSchema,
    profile: BackendProfile,
    reasons: &'a mut Vec<CapabilityDiagnostic>,
    guards: &'a mut Vec<CapabilityGuard>,
    supported_term_count: &'a mut usize,
}

impl WalkState<'_> {
    fn is_jit(&self) -> bool {
        matches!(
            self.profile,
            BackendProfile::NativeJitDecoder | BackendProfile::NativeJitEncoder
        )
    }

    fn push_reason(&mut self, term_id: NodeId, name: &str, reason: UnsupportedReason) {
        self.reasons.push(CapabilityDiagnostic {
            term_id,
            term_name: String::from(name),
            reason,
        });
    }
}

fn check_common_term(
    term: &CompiledTerm,
    allow_framing: bool,
    is_choice_branch_root: bool,
    state: &mut WalkState<'_>,
) -> bool {
    let label = term.name.local_name.as_str();
    let Some(analysis) = state.schema.term_analysis(term.id) else {
        state.push_reason(term.id, label, UnsupportedReason::MissingSemanticPlan(term.id));
        return false;
    };
    let Some(framing) = state.schema.framing_plan(term.id) else {
        state.push_reason(term.id, label, UnsupportedReason::MissingSemanticPlan(term.id));
        return false;
    };
    let sp = state.schema.statement_plan(term.id);

    if framing.has_dynamic_byte_order {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::DynamicPropertyOrExpression("byteOrder"),
        );
        return false;
    }
    if framing.has_dynamic_encoding {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::DynamicPropertyOrExpression("encoding"),
        );
        return false;
    }
    if framing.has_dynamic_length {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::DynamicPropertyOrExpression("length"),
        );
        return false;
    }
    if analysis.local_effects.contains(EffectFlags::HAS_LAYER) {
        state.push_reason(term.id, label, UnsupportedReason::LayerTransformUnsupported);
        return false;
    }
    if framing.has_escape_scheme {
        state.push_reason(term.id, label, UnsupportedReason::EscapeSchemeUnsupported);
        return false;
    }
    if sp.is_some_and(|s| {
        s.has_pattern_asserts
            || s.has_expr_asserts
            || s.has_pattern_discriminator
            || s.has_expr_discriminator
    }) || analysis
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
    if sp.is_some_and(|s| s.has_set_variables || s.has_new_variable_instances)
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
    if framing.trailing_skip_bits > 0 || !framing.terminator.is_none() {
        state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
        return false;
    }
    if framing.is_hidden {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::UnsupportedStatement("hiddenGroupRef"),
        );
        return false;
    }
    if framing.parse_unparse_policy != ParseUnparsePolicy::Both {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::UnsupportedStatement("parseUnparsePolicy"),
        );
        return false;
    }
    if state.is_jit() && analysis.local_effects.contains(EffectFlags::HAS_REP_TYPE) {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::UnsupportedStatement("repType"),
        );
        return false;
    }
    if !allow_framing {
        if !framing.separator.is_none() || !framing.initiator.is_none() || framing.leading_skip_bits > 0 {
            state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
            return false;
        }
    } else if !framing.separator.is_none() {
        state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
        return false;
    }

    if !state.is_jit() {
        if let TermKind::Element(elem) = &term.kind {
            if let CompiledType::Simple(st) = elem.type_ir {
                let has_unsupported_facets = state
                    .schema
                    .validation_plan(term.id)
                    .and_then(|vp| vp.constraints.as_deref())
                    .is_some_and(super::validation::LoweredValidationConstraints::has_unsupported_simple_facets);
                if has_unsupported_facets {
                    state.push_reason(
                        term.id,
                        label,
                        UnsupportedReason::UnsupportedSimpleType(st),
                    );
                    return false;
                }
            }
        }
    }

    if let TermKind::Element(elem) = &term.kind {
        let count_ok = if let Some(occ) = state.schema.occurrence_plan(term.id) {
            if occ.min_occurs == 1 && occ.max_occurs == Some(1) {
                Some(1usize)
            } else if occ.min_occurs > 1
                && occ.max_occurs == Some(occ.min_occurs)
                && matches!(
                    occ.occurs_count_kind,
                    OccursCountKind::Fixed | OccursCountKind::Implicit
                )
            {
                Some(occ.min_occurs)
            } else {
                None
            }
        } else if elem.min_occurs == 1 && elem.max_occurs == Some(1) {
            Some(1usize)
        } else {
            None
        };
        if elem.is_nillable {
            state.push_reason(term.id, label, UnsupportedReason::NillableUnsupported);
            return false;
        }
        let Some(count) = count_ok else {
            state.push_reason(term.id, label, UnsupportedReason::VariableOrDynamicOccurs);
            return false;
        };
        if state.is_jit() {
            let cap = if matches!(elem.type_ir, CompiledType::Complex(_)) {
                JIT_MAX_COMPLEX_ARRAY
            } else {
                JIT_MAX_SCALAR_ARRAY
            };
            if count > cap {
                state.push_reason(term.id, label, UnsupportedReason::VariableOrDynamicOccurs);
                return false;
            }
            if count > 1 && matches!(elem.type_ir, CompiledType::Simple(_)) && framing.leading_skip_bits > 0 {
                state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
                return false;
            }
        } else if count > 1 && is_choice_branch_root {
            state.push_reason(term.id, label, UnsupportedReason::VariableOrDynamicOccurs);
            return false;
        }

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
        if state.is_jit() && framing.bit_order != BitOrder::MostSignificantBitFirst {
            state.push_reason(term.id, label, UnsupportedReason::UnsupportedByteOrBitOrder);
            return false;
        }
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
        let init_ok = match framing.initiator {
            DelimiterKind::None => true,
            DelimiterKind::Static { byte_len } => {
                if state.is_jit() {
                    count == 1 && is_choice_branch_root && byte_len == 1
                } else {
                    false
                }
            }
            DelimiterKind::Dynamic => false,
        };
        if !init_ok {
            state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
            return false;
        }
    }

    true
}

fn check_simple_codec(
    term: &CompiledTerm,
    simple_type: DfdlSimpleType,
    framing: &FramingPlan,
    codec: &PhysicalCodecPlan,
    state: &mut WalkState<'_>,
) -> bool {
    let label = term.name.local_name.as_str();
    let is_jit = state.is_jit();

    match codec {
        PhysicalCodecPlan::BinaryStandardInt {
            explicit_bits,
            dynamic_length,
            bit_order,
            byte_order,
            ..
        } => {
            if *dynamic_length || !byte_order.is_constant() {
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
            let default_bits = match simple_type {
                DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => 8,
                DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => 16,
                DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => 32,
                DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => 64,
                _ => {
                    state.push_reason(term.id, label, UnsupportedReason::UnsupportedSimpleType(simple_type));
                    return false;
                }
            };
            let bits = explicit_bits.unwrap_or(default_bits);
            if bits == 0 || bits > 64 {
                state.push_reason(term.id, label, UnsupportedReason::UnsupportedSimpleType(simple_type));
                return false;
            }
            true
        }
        PhysicalCodecPlan::BinaryFloat {
            float_rep,
            dynamic_length,
            bit_order,
            byte_order,
            ..
        } => {
            if !matches!(float_rep, DfdlProp::Constant(BinaryFloatRep::Ieee))
                || *dynamic_length
                || !byte_order.is_constant()
            {
                state.push_reason(term.id, label, UnsupportedReason::UnsupportedSimpleType(simple_type));
                return false;
            }
            if is_jit && *bit_order != BitOrder::MostSignificantBitFirst {
                state.push_reason(term.id, label, UnsupportedReason::UnsupportedByteOrBitOrder);
                return false;
            }
            if framing.alignment_bits > 8 && is_jit {
                state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
                return false;
            }
            matches!(simple_type, DfdlSimpleType::Float | DfdlSimpleType::Double)
        }
        PhysicalCodecPlan::BinaryBoolean {
            explicit_bits,
            dynamic_length,
            bit_order,
            byte_order,
            ..
        } => {
            if *dynamic_length || !byte_order.is_constant() {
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
            let bits = explicit_bits.unwrap_or(32);
            bits > 0 && bits <= 64
        }
        PhysicalCodecPlan::BinaryHex {
            explicit_bits,
            dynamic_length,
            ..
        } => {
            if *dynamic_length || explicit_bits.is_none() {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
                );
                return false;
            }
            if explicit_bits.is_some_and(|b| !b.is_multiple_of(8)) {
                state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
                return false;
            }
            true
        }
        PhysicalCodecPlan::TextString {
            encoding,
            fixed_bit_length,
            is_plain_raw_text,
            ..
        } => {
            if !*is_plain_raw_text || !encoding.is_constant() || fixed_bit_length.is_none() {
                state.push_reason(term.id, label, UnsupportedReason::NonBinaryRepresentation);
                return false;
            }
            if !is_jit && !matches!(encoding, DfdlProp::Constant(EncodingKind::Ascii)) {
                state.push_reason(term.id, label, UnsupportedReason::NonBinaryRepresentation);
                return false;
            }
            if fixed_bit_length.is_some_and(|b| !b.is_multiple_of(8)) {
                state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
                return false;
            }
            true
        }
        PhysicalCodecPlan::RepType {
            rep_simple_type,
            wire_plan,
            ..
        } => {
            if is_jit {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::UnsupportedStatement("repType"),
                );
                return false;
            }
            if framing.representation != Representation::Binary {
                state.push_reason(term.id, label, UnsupportedReason::NonBinaryRepresentation);
                return false;
            }
            let wire_st = rep_simple_type.unwrap_or(simple_type);
            check_simple_codec(term, wire_st, framing, wire_plan, state)
        }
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

fn check_choice_dispatch_validator(
    term_id: NodeId,
    choice_plan: &ChoicePlan,
    state: &mut WalkState<'_>,
) -> bool {
    match &choice_plan.parse_dispatch {
        ChoiceParseDispatch::Direct {
            exact_keys,
            is_constant_dispatch_key,
            is_jit_single_byte_lookahead,
            ..
        } => {
            if *is_constant_dispatch_key {
                return false;
            }
            if !exact_keys.keys().all(|k| k.trim().parse::<i128>().is_ok()) {
                return false;
            }
            if *is_jit_single_byte_lookahead {
                return true;
            }
            state
                .schema
                .expr_plan(term_id)
                .into_iter()
                .flat_map(|ep| ep.expr_ids.iter().copied())
                .filter_map(|eid| state.schema.expr_entry(eid))
                .find(|entry| entry.origin == ExprOrigin::ChoiceDispatchKey)
                .is_some_and(|entry| {
                    let deps = &entry.deps;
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
        ChoiceParseDispatch::Sequential { .. } => false,
    }
}

fn walk_subtree(
    node_id: NodeId,
    depth: usize,
    is_root_elem: bool,
    is_choice_branch_root: bool,
    visiting: &mut Vec<NodeId>,
    state: &mut WalkState<'_>,
) -> bool {
    if depth > MAX_COMPILE_GRAPH_DEPTH || visiting.contains(&node_id) {
        state.push_reason(node_id, "<cycle>", UnsupportedReason::GraphCycleOrDepth);
        return false;
    }
    let Some(term) = state.schema.get_term(node_id) else {
        state.push_reason(node_id, "<missing>", UnsupportedReason::MissingTerm(node_id));
        return false;
    };

    if !check_common_term(
        term,
        matches!(term.kind, TermKind::Element(_)),
        is_choice_branch_root,
        state,
    ) {
        return false;
    }

    let Some(framing) = state.schema.framing_plan(node_id) else {
        state.push_reason(
            node_id,
            &term.name.local_name,
            UnsupportedReason::MissingSemanticPlan(node_id),
        );
        return false;
    };

    visiting.push(node_id);
    let next_depth = depth.saturating_add(1);
    let ok = match &term.kind {
        TermKind::Element(elem) => match &elem.type_ir {
            CompiledType::Complex(cid) => {
                if !is_root_elem && is_choice_branch_root && state.is_jit() {
                    // Valid choice branch complex element root.
                }
                walk_subtree(*cid, next_depth, false, false, visiting, state)
            }
            CompiledType::Simple(st) => {
                if let Some(codec) = state.schema.codec_plan(node_id) {
                    check_simple_codec(term, *st, framing, codec, state)
                } else {
                    state.push_reason(
                        node_id,
                        &elem.name.local_name,
                        UnsupportedReason::MissingSemanticPlan(node_id),
                    );
                    false
                }
            }
        },
        TermKind::Sequence(seq) => {
            let seq_kind = state
                .schema
                .sequence_plan(node_id)
                .map_or(SequenceKind::Ordered, |sp| sp.kind);
            let mut all_ok = if seq_kind != SequenceKind::Ordered {
                state.push_reason(
                    node_id,
                    &term.name.local_name,
                    UnsupportedReason::UnorderedSequenceUnsupported,
                );
                false
            } else {
                true
            };
            for &member_id in &seq.members {
                if !walk_subtree(member_id, next_depth, false, false, visiting, state) {
                    all_ok = false;
                }
            }
            all_ok
        }
        TermKind::Choice(_) => {
            let Some(choice_plan) = state.schema.choice_plan(node_id) else {
                state.push_reason(
                    node_id,
                    &term.name.local_name,
                    UnsupportedReason::MissingSemanticPlan(node_id),
                );
                visiting.pop();
                return false;
            };
            if framing.explicit_bits().is_some() {
                state.push_reason(
                    node_id,
                    &term.name.local_name,
                    UnsupportedReason::UnsupportedChoiceDispatch,
                );
                visiting.pop();
                return false;
            }
            if state.is_jit() {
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
                        if b.has_key_ranges || b.single_byte_tag.is_none() {
                            skipped_branches = skipped_branches.saturating_add(1);
                            continue;
                        }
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
                        if walk_subtree(b.branch_id, next_depth, false, true, visiting, &mut trial_state) {
                            any_branch_ok = true;
                            *state.supported_term_count =
                                state.supported_term_count.saturating_add(trial_count);
                            state.guards.extend(trial_guards);
                        } else {
                            skipped_branches = skipped_branches.saturating_add(1);
                            if first_branch_reasons.is_empty() {
                                first_branch_reasons = trial_reasons;
                            }
                        }
                    }
                    if any_branch_ok && skipped_branches > 0 {
                        state.guards.push(CapabilityGuard::PartialChoiceBranchFiltering {
                            choice_term_id: node_id,
                            skipped_branches,
                        });
                    }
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
                state.push_reason(
                    node_id,
                    &term.name.local_name,
                    UnsupportedReason::UnsupportedChoiceDispatch,
                );
                false
            } else {
                let mut all_ok = !choice_plan.branches.is_empty();
                for b in &choice_plan.branches {
                    if !walk_subtree(b.branch_id, next_depth, false, true, visiting, state) {
                        all_ok = false;
                    }
                }
                all_ok
            }
        }
        TermKind::GroupRef(target_id) => {
            let eff_target = state
                .schema
                .group_ref_plan(node_id)
                .filter(|g| g.is_transparent)
                .map_or(*target_id, |g| g.ultimate_target);
            walk_subtree(eff_target, next_depth, false, is_choice_branch_root, visiting, state)
        }
    };
    visiting.pop();
    if ok {
        *state.supported_term_count = state.supported_term_count.saturating_add(1);
    }
    ok
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{
        AlignmentKind, AlignmentUnits, CompiledAssert, CompiledElement, CompiledSequence,
        FailureType, ResolvedProperties, TestKind,
    };
    use crate::types::QName;

    #[test]
    fn test_capability_profiles_fixed_binary_vs_unsupported_features() {
        let bin_props = ResolvedProperties {
            representation: Representation::Binary,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            alignment_kind: AlignmentKind::Manual,
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };

        // 1. Clean fixed-binary packet: Supported by FullInterpreter, NativeJitDecoder, PortableBinaryValidator.
        let mut b = SchemaBuilder::new();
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
        let seq_id = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![f_id],
                }),
                bin_props.clone(),
            )
            .unwrap();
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
        b.set_root(root_id);
        let schema = b.build().unwrap();

        assert_eq!(
            schema.check_capability(BackendProfile::FullInterpreter).status,
            CapabilityStatus::Supported
        );
        assert_eq!(
            schema.check_capability(BackendProfile::NativeJitDecoder).status,
            CapabilityStatus::Supported
        );
        let val_rep = schema.check_capability(BackendProfile::PortableBinaryValidator);
        assert_eq!(val_rep.status, CapabilityStatus::Supported);
        assert_eq!(val_rep.supported_term_count, 3);

        // 2. Assert + unordered sequence rejected with structured diagnostics.
        let mut b2 = SchemaBuilder::new();
        let mut bad_props = bin_props.clone();
        bad_props.asserts.push(CompiledAssert {
            test_kind: TestKind::Expression,
            test_expr: String::from("{ . gt 0 }"),
            test_ast: crate::expr::parse_expr(". gt 0").ok(),
            compiled_regex: None,
            message: None,
            failure_type: FailureType::ProcessingError,
        });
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
        let bad_schema = b2.build().unwrap();
        let bad_rep = bad_schema.check_capability(BackendProfile::PortableBinaryValidator);
        assert_eq!(bad_rep.status, CapabilityStatus::Unsupported);
        assert!(bad_rep
            .reasons
            .iter()
            .any(|r| matches!(r.reason, UnsupportedReason::UnsupportedStatement("assert/discriminator"))));
        assert!(bad_rep
            .reasons
            .iter()
            .any(|r| r.reason == UnsupportedReason::UnorderedSequenceUnsupported));
    }

    #[test]
    fn test_capability_full_interpreter_subtree_count_and_choice_guards() {
        use crate::schema::ir::{CompiledChoice, LengthKind, Representation};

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
        let _detached_seq = b
            .add_term_with_props(
                QName::local("detachedSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![_detached_leaf],
                }),
                bin_props.clone(),
            )
            .unwrap();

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

        let mut assert_props = ResolvedProperties {
            choice_branch_key: Some(String::from("2")),
            ..bin_props.clone()
        };
        assert_props.asserts.push(CompiledAssert {
            test_kind: TestKind::Expression,
            test_expr: String::from("{ . gt 0 }"),
            test_ast: crate::expr::parse_expr(". gt 0").ok(),
            compiled_regex: None,
            message: None,
            failure_type: FailureType::ProcessingError,
        });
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

        let ch_id = b
            .add_term_with_props(
                QName::local("pktChoice"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![good_branch, bad_branch],
                }),
                bin_props.clone(),
            )
            .unwrap();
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
        let schema = b.build().unwrap();

        // 1. FullInterpreter subtree check must count only the 4 reachable terms (root, choice, 2 branches),
        // ignoring the 2 detached terms in `schema.terms()`.
        let full_rep = schema.check_subtree_capability(root_id, BackendProfile::FullInterpreter);
        assert_eq!(full_rep.status, CapabilityStatus::Supported);
        assert_eq!(full_rep.supported_term_count, 4);
        assert!(full_rep.guards.is_empty());

        // 2. NativeJitDecoder supports the choice with an explicit PartialChoiceBranchFiltering guard
        // because 1 branch is JIT-eligible while 1 branch carries an assert.
        let jit_rep = schema.check_subtree_capability(root_id, BackendProfile::NativeJitDecoder);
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

    #[test]
    fn test_count_reachable_terms_shared_dag_and_detached() {
        use crate::schema::ir::{LengthKind, Representation};

        let bin_props = ResolvedProperties {
            representation: Representation::Binary,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            alignment_kind: AlignmentKind::Manual,
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };

        let mut b = SchemaBuilder::new();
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
        let shared_seq = b
            .add_term_with_props(
                QName::local("sharedSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![leaf],
                }),
                bin_props.clone(),
            )
            .unwrap();
        let gref_a = b
            .add_term_with_props(
                QName::local("grefA"),
                TermKind::GroupRef(shared_seq),
                bin_props.clone(),
            )
            .unwrap();
        let gref_b = b
            .add_term_with_props(
                QName::local("grefB"),
                TermKind::GroupRef(shared_seq),
                bin_props.clone(),
            )
            .unwrap();
        let outer_seq = b
            .add_term_with_props(
                QName::local("outerSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![gref_a, gref_b],
                }),
                bin_props.clone(),
            )
            .unwrap();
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
        let schema = b.build().unwrap();

        // Reachable DAG nodes: root, outerSeq, grefA, grefB, sharedSeq, leaf = 6 unique nodes
        // (sharedSeq and leaf visited once despite 2 incoming GroupRefs; detached excluded).
        let rep = schema.check_subtree_capability(root_id, BackendProfile::FullInterpreter);
        assert_eq!(rep.status, CapabilityStatus::Supported);
        assert_eq!(rep.supported_term_count, 6);
    }
}
