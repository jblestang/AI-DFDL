//! Compile-time collection of lazily raised static Schema Definition Errors (`P5`).
//!
//! Records purely static `textNumberRep="zoned"`, binary number length/representation,
//! and binary calendar framing SDEs in a sorted cold table on `SemanticSchema` so unreached
//! choice branches never abort whole-schema compilation eagerly while reached branches fail
//! in O(log k) with the exact `SdeKind` and message substring.

use crate::ir::{CompiledTerm, CompiledType, TermKind};
use alloc::vec::Vec;
use dfdl_core::encoding::EncodingKind;
use dfdl_core::error::{DFDLError, DFDLErrorKind};
use dfdl_infoset::DfdlSimpleType;
use dfdl_sir::semantic::{
    validate_binary_calendar_framing, validate_binary_length_constraints_core,
    validate_zoned_encoding, BinaryCalendarFramingInput, BinaryFormatPlan,
    BinaryLengthConstraintInput, CalendarPlan, DeferredExprError, DeferredSdeScope, SemanticTerm,
    TextFormatPlan,
};
use dfdl_sir::types::{
    BinaryNumberRep, LengthKind, LengthUnits, NodeId, Representation, TextNumberCheckPolicy,
    TextNumberRep,
};

/// Context bundling lowered pools needed to collect static deferred SDEs (`P5`).
pub(crate) struct DeferredSdeCtx<'a> {
    /// Original HIR terms (consulted for dynamic expression flags).
    pub(crate) hir_terms: &'a [CompiledTerm],
    /// Lowered SIR term slots aligned by `NodeId`.
    pub(crate) semantic_terms: &'a [Option<SemanticTerm>],
    /// Interned encoding pool.
    pub(crate) encodings: &'a [EncodingKind],
    /// Interned text format pool.
    pub(crate) text_formats: &'a [TextFormatPlan],
    /// Interned binary format pool.
    pub(crate) binary_formats: &'a [BinaryFormatPlan],
    /// Interned calendar pool.
    pub(crate) calendars: &'a [CalendarPlan],
}

/// Collects purely static SDEs across all lowered simple elements, sorted by `NodeId.0`.
#[must_use]
pub(crate) fn collect_deferred_sdes(
    ctx: &DeferredSdeCtx<'_>,
) -> Vec<(NodeId, DeferredSdeScope, DeferredExprError)> {
    let mut out: Vec<(NodeId, DeferredSdeScope, DeferredExprError)> = Vec::new();
    for hir_term in ctx.hir_terms {
        let TermKind::Element(ref elem) = hir_term.kind else {
            continue;
        };
        let CompiledType::Simple(simple_type) = elem.type_ir else {
            continue;
        };
        let Some(sem_term) = ctx
            .semantic_terms
            .get(hir_term.id.0 as usize)
            .and_then(|o| o.as_ref())
        else {
            continue;
        };
        let props = &hir_term.properties;

        if sem_term.framing.representation == Representation::Text {
            check_static_zoned_sde(ctx, hir_term, sem_term, simple_type, &mut out);
        } else {
            let has_dyn_len = sem_term.framing.has_dynamic_length
                || props
                    .length_prop
                    .as_ref()
                    .is_some_and(|p| p.is_expression());
            if sem_term.framing.length_kind != LengthKind::Prefixed && !has_dyn_len {
                let scope = if matches!(
                    sem_term.framing.length_kind,
                    LengthKind::Delimited | LengthKind::EndOfParent | LengthKind::Pattern
                ) {
                    DeferredSdeScope::ParseOnly
                } else {
                    DeferredSdeScope::Both
                };
                let target = BinarySdeTarget {
                    hir_term,
                    sem_term,
                    simple_type,
                    scope,
                };
                if matches!(
                    simple_type,
                    DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
                ) {
                    check_static_binary_calendar_sde(ctx, &target, &mut out);
                } else {
                    check_static_binary_length_sde(ctx, &target, &mut out);
                }
            }
        }
    }
    out.sort_by_key(|(nid, _, _)| nid.0);
    out
}

/// Records static `textNumberRep="zoned"` SDEs when encoding and type are statically known.
fn check_static_zoned_sde(
    ctx: &DeferredSdeCtx<'_>,
    hir_term: &CompiledTerm,
    sem_term: &SemanticTerm,
    simple_type: DfdlSimpleType,
    out: &mut Vec<(NodeId, DeferredSdeScope, DeferredExprError)>,
) {
    let tf = sem_term
        .framing
        .text_format_id
        .and_then(|id| ctx.text_formats.get(id.as_usize()));
    if !tf.is_some_and(|t| t.text_number_rep == TextNumberRep::Zoned) {
        return;
    }
    if !simple_type.is_numeric() {
        return;
    }
    if hir_term.properties.encoding_prop.is_expression() {
        return;
    }
    let Some(enc) = ctx.encodings.get(sem_term.framing.encoding_id.0 as usize) else {
        return;
    };
    if matches!(simple_type, DfdlSimpleType::Float | DfdlSimpleType::Double) {
        let err = DFDLError::sde(
            dfdl_types::SdeKind::InvalidZonedConfig,
            &alloc::format!(
                "Schema Definition Error: textNumberRep=\"zoned\" is not allowed for {:?}",
                simple_type
            ),
        );
        out.push((
            sem_term.id,
            DeferredSdeScope::Both,
            DeferredExprError::from_dfdl_error(&err, dfdl_types::SdeKind::InvalidZonedConfig),
        ));
        return;
    }
    let sign_style = tf.map_or_else(Default::default, |t| t.text_zoned_sign_style);
    if let Err(err) = validate_zoned_encoding(enc, sign_style) {
        out.push((
            sem_term.id,
            DeferredSdeScope::Both,
            DeferredExprError::from_dfdl_error(&err, dfdl_types::SdeKind::InvalidZonedConfig),
        ));
        return;
    }
    let decimal_signed = tf.is_none_or(|t| t.decimal_signed);
    let effective_signed = dfdl_core::util::effective_binary_signed(simple_type, decimal_signed);
    let check_policy = tf.map_or(TextNumberCheckPolicy::Lax, |t| t.text_number_check_policy);
    if !effective_signed && check_policy == TextNumberCheckPolicy::Lax {
        if let Some(pat) = tf.and_then(|t| t.text_number_pattern.as_deref()) {
            if !pat.starts_with('+') && !pat.ends_with('+') {
                let err = DFDLError::sde_static(
                    dfdl_types::SdeKind::InvalidNumberPattern,
                    "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for unsigned numbers with textNumberRep='zoned' when textNumberCheckPolicy='lax'",
                );
                out.push((
                    sem_term.id,
                    DeferredSdeScope::Both,
                    DeferredExprError::from_dfdl_error(
                        &err,
                        dfdl_types::SdeKind::InvalidNumberPattern,
                    ),
                ));
            }
        }
    }
}

/// Target element context shared by static binary length and calendar SDE checks.
struct BinarySdeTarget<'a> {
    hir_term: &'a CompiledTerm,
    sem_term: &'a SemanticTerm,
    simple_type: DfdlSimpleType,
    scope: DeferredSdeScope,
}

/// Records static binary length/representation SDEs (tunable-dependent 1-bit checks remain runtime).
fn check_static_binary_length_sde(
    ctx: &DeferredSdeCtx<'_>,
    target: &BinarySdeTarget<'_>,
    out: &mut Vec<(NodeId, DeferredSdeScope, DeferredExprError)>,
) {
    let BinarySdeTarget {
        hir_term,
        sem_term,
        simple_type,
        scope,
    } = *target;
    let bf = sem_term
        .framing
        .binary_format_id
        .and_then(|id| ctx.binary_formats.get(id.as_usize()));
    let bin_num_rep = bf.map_or_else(Default::default, |b| b.binary_number_rep);
    let decimal_signed = bf.is_none_or(|b| b.decimal_signed);
    let is_bin_num = dfdl_core::util::is_binary_number_type(simple_type);
    let is_float_or_bool = matches!(
        simple_type,
        DfdlSimpleType::Float | DfdlSimpleType::Double | DfdlSimpleType::Boolean
    );
    let eff_signed = dfdl_core::util::effective_binary_signed(simple_type, decimal_signed);
    let requested_bits_opt = if sem_term.framing.length_kind == LengthKind::Explicit {
        hir_term
            .properties
            .length
            .map(|l| match sem_term.framing.length_units {
                LengthUnits::Bits => l,
                LengthUnits::Bytes => l.saturating_mul(8),
                LengthUnits::Characters => l.saturating_mul(8),
            })
    } else {
        None
    };
    if bin_num_rep == BinaryNumberRep::Binary
        && requested_bits_opt == Some(1)
        && eff_signed
        && is_bin_num
    {
        // Keep 1-bit signed integer checks at runtime because tunables attach after lowering.
        return;
    }
    let input = BinaryLengthConstraintInput {
        simple_type: Some(simple_type),
        is_string_type: simple_type == DfdlSimpleType::String,
        is_hex_binary: simple_type == DfdlSimpleType::HexBinary,
        is_binary_num: is_bin_num,
        is_float_or_bool,
        eff_len_kind: sem_term.framing.length_kind,
        length_units: sem_term.framing.length_units,
        binary_number_rep: bin_num_rep,
        requested_bits_opt,
        eff_signed,
        disallow_signed_1bit: false,
        rt_len_err_kind: DFDLErrorKind::SchemaDefinition,
        rt_len_prefix: "Schema Definition Error",
    };
    if let Err(err) = validate_binary_length_constraints_core(&input) {
        let fallback_kind = match err.class() {
            dfdl_types::ErrorClass::SchemaDefinition(k) => k,
            _ => dfdl_types::SdeKind::InvalidPropertyValue,
        };
        out.push((
            sem_term.id,
            scope,
            DeferredExprError::from_dfdl_error(&err, fallback_kind),
        ));
    }
}

/// Records static binary calendar framing SDEs for non-prefixed, constant-length calendar elements.
fn check_static_binary_calendar_sde(
    ctx: &DeferredSdeCtx<'_>,
    target: &BinarySdeTarget<'_>,
    out: &mut Vec<(NodeId, DeferredSdeScope, DeferredExprError)>,
) {
    let BinarySdeTarget {
        hir_term,
        sem_term,
        simple_type,
        scope,
    } = *target;
    let cal_opt = sem_term
        .framing
        .calendar_plan_id
        .and_then(|id| ctx.calendars.get(id.0 as usize));
    let cal_rep = cal_opt.map_or_else(Default::default, |c| c.binary_rep);
    let eff_units = if sem_term.framing.length_kind == LengthKind::EndOfParent {
        LengthUnits::Bits
    } else {
        sem_term.framing.length_units
    };
    let explicit_len_opt = if sem_term.framing.length_kind == LengthKind::Explicit {
        hir_term.properties.length
    } else {
        None
    };
    let input = BinaryCalendarFramingInput {
        cal_opt,
        cal_rep,
        simple_type: Some(simple_type),
        eff_len_kind: sem_term.framing.length_kind,
        length_units: sem_term.framing.length_units,
        eff_units,
        explicit_len_opt,
        rt_len_err_kind: DFDLErrorKind::SchemaDefinition,
        rt_len_prefix: "Schema Definition Error",
    };
    if let Err(err) = validate_binary_calendar_framing(&input) {
        let fallback_kind = match err.class() {
            dfdl_types::ErrorClass::SchemaDefinition(k) => k,
            _ => dfdl_types::SdeKind::InvalidCalendarConfig,
        };
        out.push((
            sem_term.id,
            scope,
            DeferredExprError::from_dfdl_error(&err, fallback_kind),
        ));
    }
}
