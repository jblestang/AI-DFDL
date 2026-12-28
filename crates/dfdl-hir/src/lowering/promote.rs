//! Promotes constant-folded `BoundExprOp::Literal` property expressions into static HIR
//! `DfdlProp::Constant` entries prior to Phases 2–10 of SIR lowering (Lot S1).
//!
//! Preserves original `terms` untouched for `dfdl:property()` introspection while letting
//! framing, codec, delimiter, format, calendar, occurrence, sequence, `FixedBinarySequencePlan`,
//! `DirectFramePlan`, and `SchemaCapabilities` all benefit from promoted static constants.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use dfdl_core::encoding::EncodingKind;
use dfdl_core::infoset::DfdlValue;
use dfdl_core::io::{BitOrder, ByteOrder};
use dfdl_core::properties::entities::{
    decode_and_validate_runtime_number_prop, validate_dfdl_property_entities_evaluated,
};
use dfdl_core::properties::parse_byte_order;
use dfdl_sir::common::parse_binary_float_rep;
use dfdl_sir::semantic::{
    BoundExprOp, CompiledExprEntry, DynamicPropMask, DynamicPropertyKey, ExprOrigin, TermExprPlan,
};
use dfdl_sir::types::DfdlProp;

use crate::ir::CompiledTerm;
use crate::ResolvedProperties;

/// Coerces a folded [`DfdlValue`] to a non-negative `usize` for `length` / `occursCount`.
fn value_as_nonneg_usize(val: &DfdlValue) -> Option<usize> {
    match val {
        DfdlValue::Byte(n) => usize::try_from(*n).ok(),
        DfdlValue::Short(n) => usize::try_from(*n).ok(),
        DfdlValue::Int(n) => usize::try_from(*n).ok(),
        DfdlValue::Long(n) => usize::try_from(*n).ok(),
        DfdlValue::UnsignedByte(n) => Some(usize::from(*n)),
        DfdlValue::UnsignedShort(n) => Some(usize::from(*n)),
        DfdlValue::UnsignedInt(n) => usize::try_from(*n).ok(),
        DfdlValue::UnsignedLong(n) => usize::try_from(*n).ok(),
        DfdlValue::Decimal(s) => s.trim().parse::<usize>().ok(),
        _ => None,
    }
}

/// Validates a static `dfdl:outputNewLine` literal against the 5 DFDL §12.2 values.
fn is_valid_output_new_line(raw: &str) -> bool {
    matches!(
        raw,
        "%LF;"
            | "\n"
            | "%CR;%LF;"
            | "\r\n"
            | "%CR;"
            | "\r"
            | "%NEL;"
            | "\u{0085}"
            | "%LS;"
            | "\u{2028}"
    )
}

/// Converts a folded [`DfdlValue`] to its lexical string representation.
#[inline]
fn value_to_string(val: &DfdlValue) -> String {
    match val {
        DfdlValue::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Re-encodes a static character `dfdl:fillByte` for a promoted dynamic `dfdl:encoding`.
///
/// Returns `None` when the character cannot be mapped or encodes to != 1 byte so the
/// caller leaves `Encoding` dynamic and preserves lazy DFDL §2.3 / §12.1 Runtime SDEs.
/// Returns `Some(None)` when `fillByte` is unset, raw-byte (`%#rXX;`), or not a single char.
fn reencode_static_fill_byte_for_encoding(
    props: &ResolvedProperties,
    enc: EncodingKind,
) -> Option<Option<u8>> {
    if !props.fill_byte_defined {
        return Some(None);
    }
    let Some(raw) = props.fill_byte_raw() else {
        return Some(None);
    };
    let is_raw = raw.starts_with("%#r") && raw.ends_with(';') && raw.matches(';').count() == 1;
    if is_raw {
        return Some(None);
    }
    let decoded = dfdl_core::properties::decode_dfdl_character_entities(raw);
    let mut chars = decoded.chars();
    let (Some(_), None) = (chars.next(), chars.next()) else {
        return Some(None);
    };
    if dfdl_core::encoding::find_unmappable_char(&decoded, enc).is_some() {
        return None;
    }
    let encoded = dfdl_core::encoding::try_encode_text_string(&decoded, enc).ok()?;
    if encoded.len() != 1 {
        return None;
    }
    Some(encoded.first().copied())
}

/// Lazily clones `term` into `lc` and returns a mutable reference to its resolved properties.
fn ensure_props<'a>(
    lc: &'a mut Option<CompiledTerm>,
    term: &CompiledTerm,
) -> &'a mut ResolvedProperties {
    let tc = lc.get_or_insert_with(|| term.clone());
    alloc::sync::Arc::make_mut(&mut tc.properties)
}

/// Output of [`promote_folded_terms`].
pub(super) struct PromotedTerms {
    /// Cloned term slice with folded properties promoted to `DfdlProp::Constant`,
    /// or `None` when no term had any promotable folded property (zero allocation).
    pub(super) terms: Option<Vec<CompiledTerm>>,
    /// Per-slot bitmask of `DynamicPropertyKey`s that were promoted into static constants.
    /// These bits are omitted from `FramingPlan::dynamic_props` so runtime skips expression lookup.
    pub(super) promoted_keys: Vec<DynamicPropMask>,
}

/// Scans lowered expression plans for folded `BoundExprOp::Literal` property expressions and
/// returns a promoted term slice only when at least one valid static promotion occurs.
///
/// Invalid constant values (e.g., unknown encoding, `LSBF` + `bigEndian`, invalid delimiter
/// entity syntax, invalid `outputNewLine`, invalid number separator) are intentionally left
/// dynamic so DFDL §2.3 lazy SDE timing is preserved.
pub(super) fn promote_folded_terms(
    terms: &[CompiledTerm],
    expr_plans: &[TermExprPlan],
    expr_inventory: &[CompiledExprEntry],
    slot_len: usize,
) -> PromotedTerms {
    let mut promoted_keys = alloc::vec![DynamicPropMask::EMPTY; slot_len];
    let mut out_terms: Option<Vec<CompiledTerm>> = None;

    for (t_idx, term) in terms.iter().enumerate() {
        let slot = term.id.0 as usize;
        let Some(ep) = expr_plans.get(slot) else {
            continue;
        };
        if ep.expr_ids.is_empty() {
            continue;
        }
        let mut pmask = DynamicPropMask::EMPTY;
        let mut local_clone: Option<CompiledTerm> = None;

        for &eid in &ep.expr_ids {
            let Some(entry) = expr_inventory.get(eid.0 as usize) else {
                continue;
            };
            let Some(BoundExprOp::Literal(ref lit)) = entry.bound_op else {
                continue;
            };
            match entry.origin {
                ExprOrigin::Length => {
                    if term
                        .properties
                        .length_prop
                        .as_ref()
                        .is_some_and(|p| !p.is_constant())
                    {
                        if let Some(n) = value_as_nonneg_usize(lit) {
                            let props = ensure_props(&mut local_clone, term);
                            props.length = Some(n);
                            props.length_prop = Some(DfdlProp::constant(n));
                        }
                    }
                }
                ExprOrigin::OccursCount => {
                    if term
                        .properties
                        .occurs_count_prop
                        .as_ref()
                        .is_some_and(|p| !p.is_constant())
                    {
                        if let Some(n) = value_as_nonneg_usize(lit) {
                            let props = ensure_props(&mut local_clone, term);
                            props.occurs_count_prop = Some(DfdlProp::constant(n));
                        }
                    }
                }
                ExprOrigin::DynamicProperty(key) => match key {
                    DynamicPropertyKey::Encoding => {
                        if !term.properties.encoding_prop.is_constant() {
                            let s = value_to_string(lit);
                            if let Ok(enc) = EncodingKind::parse_name(&s) {
                                // DFDL §11.1 / §11.2: sub-byte encodings cannot be computed via
                                // expressions; keep dynamic so runtime raises the normative SDE.
                                if !enc.is_sub_byte() {
                                    if let Some(new_fill) = reencode_static_fill_byte_for_encoding(
                                        &term.properties,
                                        enc,
                                    ) {
                                        let props = ensure_props(&mut local_clone, term);
                                        props.encoding = enc;
                                        props.encoding_prop = DfdlProp::constant(enc);
                                        props.encoding_char_bits =
                                            dfdl_core::encoding::encoding_char_bits(enc);
                                        props.encoding_unit_bits =
                                            dfdl_core::encoding::encoding_unit_bits(enc);
                                        if let Some(b) = new_fill {
                                            props.fill_byte = b;
                                        }
                                        pmask.insert(key);
                                    }
                                }
                            }
                        }
                    }
                    DynamicPropertyKey::ByteOrder => {
                        if !term.properties.byte_order_prop.is_constant() {
                            let s = value_to_string(lit);
                            if let Ok(bo) = parse_byte_order(&s) {
                                // DFDL §11.3: keep LSBF + bigEndian dynamic for lazy SDE.
                                if !(term.properties.bit_order
                                    == BitOrder::LeastSignificantBitFirst
                                    && bo == ByteOrder::BigEndian)
                                {
                                    let props = ensure_props(&mut local_clone, term);
                                    props.byte_order = bo;
                                    props.byte_order_prop = DfdlProp::constant(bo);
                                    pmask.insert(key);
                                }
                            }
                        }
                    }
                    DynamicPropertyKey::BinaryFloatRep => {
                        if term
                            .properties
                            .binary_float_rep_prop()
                            .is_some_and(|p| !p.is_constant())
                        {
                            let s = value_to_string(lit);
                            if let Ok(bfr) = parse_binary_float_rep(&s) {
                                let props = ensure_props(&mut local_clone, term);
                                if let Some(ref mut ext) = props.ext {
                                    ext.binary_float_rep = bfr;
                                    ext.binary_float_rep_prop = Some(DfdlProp::constant(bfr));
                                }
                                pmask.insert(key);
                            }
                        }
                    }
                    DynamicPropertyKey::Initiator
                    | DynamicPropertyKey::Terminator
                    | DynamicPropertyKey::Separator => {
                        let s = value_to_string(lit);
                        if validate_dfdl_property_entities_evaluated(key.as_dfdl_name(), &s).is_ok()
                        {
                            let props = ensure_props(&mut local_clone, term);
                            match key {
                                DynamicPropertyKey::Initiator => {
                                    props.initiator_prop = Some(DfdlProp::constant(s));
                                }
                                DynamicPropertyKey::Terminator => {
                                    props.terminator_prop = Some(DfdlProp::constant(s));
                                }
                                DynamicPropertyKey::Separator => {
                                    props.separator_prop = Some(DfdlProp::constant(s));
                                }
                                _ => {}
                            }
                            pmask.insert(key);
                        }
                    }
                    DynamicPropertyKey::OutputNewLine => {
                        let s = value_to_string(lit);
                        if is_valid_output_new_line(&s) {
                            let props = ensure_props(&mut local_clone, term);
                            if let Some(ref mut ext) = props.ext {
                                ext.output_new_line_prop = Some(DfdlProp::constant(s));
                            }
                            pmask.insert(key);
                        }
                    }
                    DynamicPropertyKey::TextBooleanTrueRep
                    | DynamicPropertyKey::TextBooleanFalseRep => {
                        let s = value_to_string(lit);
                        if !s.is_empty()
                            && validate_dfdl_property_entities_evaluated(key.as_dfdl_name(), &s)
                                .is_ok()
                        {
                            let props = ensure_props(&mut local_clone, term);
                            if let Some(ref mut bp) = props.boolean {
                                match key {
                                    DynamicPropertyKey::TextBooleanTrueRep => {
                                        bp.text_boolean_true_rep_prop = Some(DfdlProp::constant(s));
                                    }
                                    DynamicPropertyKey::TextBooleanFalseRep => {
                                        bp.text_boolean_false_rep_prop =
                                            Some(DfdlProp::constant(s));
                                    }
                                    _ => {}
                                }
                                pmask.insert(key);
                            }
                        }
                    }
                    DynamicPropertyKey::TextStandardDecimalSeparator
                    | DynamicPropertyKey::TextStandardGroupingSeparator
                    | DynamicPropertyKey::TextStandardExponentRep => {
                        let raw = value_to_string(lit);
                        let req_single = key != DynamicPropertyKey::TextStandardExponentRep;
                        if let Ok(decoded) = decode_and_validate_runtime_number_prop(
                            key.as_dfdl_name(),
                            &raw,
                            req_single,
                        ) {
                            let props = ensure_props(&mut local_clone, term);
                            if let Some(ref mut tne) = props.text_number_extras {
                                match key {
                                    DynamicPropertyKey::TextStandardDecimalSeparator => {
                                        tne.text_standard_decimal_separator_prop =
                                            DfdlProp::constant(decoded);
                                        tne.text_standard_decimal_separator_explicit = true;
                                    }
                                    DynamicPropertyKey::TextStandardGroupingSeparator => {
                                        tne.text_standard_grouping_separator_prop =
                                            DfdlProp::constant(decoded);
                                        tne.text_standard_grouping_separator_explicit = true;
                                    }
                                    DynamicPropertyKey::TextStandardExponentRep => {
                                        tne.text_standard_exponent_rep_prop =
                                            Some(DfdlProp::constant(decoded));
                                    }
                                    _ => {}
                                }
                                pmask.insert(key);
                            }
                        }
                    }
                    DynamicPropertyKey::CalendarLanguage => {
                        let s = value_to_string(lit);
                        if dfdl_sir::common::validate_calendar_language_syntax(&s).is_ok() {
                            let props = ensure_props(&mut local_clone, term);
                            if let Some(ref mut cal) = props.calendar {
                                cal.calendar_language_prop = Some(DfdlProp::constant(s));
                                pmask.insert(key);
                            }
                        }
                    }
                    DynamicPropertyKey::CalendarTimeZone => {
                        let s = value_to_string(lit);
                        if dfdl_sir::common::validate_calendar_time_zone(&s).is_ok() {
                            let props = ensure_props(&mut local_clone, term);
                            if let Some(ref mut cal) = props.calendar {
                                cal.calendar_time_zone_prop = Some(DfdlProp::constant(s));
                                pmask.insert(key);
                            }
                        }
                    }
                    DynamicPropertyKey::EscapeCharacter
                    | DynamicPropertyKey::EscapeEscapeCharacter => {
                        let s = value_to_string(lit);
                        let allow_empty = key == DynamicPropertyKey::EscapeEscapeCharacter;
                        if validate_dfdl_property_entities_evaluated(key.as_dfdl_name(), &s).is_ok()
                        {
                            let decoded = dfdl_core::properties::decode_dfdl_character_entities(&s);
                            let valid_len =
                                (allow_empty && decoded.is_empty()) || decoded.chars().count() == 1;
                            if valid_len {
                                let props = ensure_props(&mut local_clone, term);
                                if let Some(ref mut es) = props.escape_scheme {
                                    match key {
                                        DynamicPropertyKey::EscapeCharacter => {
                                            es.escape_character = Some(decoded);
                                            es.escape_character_ast = None;
                                        }
                                        DynamicPropertyKey::EscapeEscapeCharacter => {
                                            es.escape_escape_character =
                                                (!decoded.is_empty()).then_some(decoded);
                                            es.escape_escape_character_ast = None;
                                        }
                                        _ => {}
                                    }
                                    pmask.insert(key);
                                }
                            }
                        }
                    }
                },
                _ => {}
            }
        }

        if let Some(slot_mask) = promoted_keys.get_mut(slot) {
            *slot_mask = pmask;
        }
        if let Some(tc) = local_clone {
            let vec_ref = out_terms.get_or_insert_with(|| terms.to_vec());
            if let Some(dst) = vec_ref.get_mut(t_idx) {
                *dst = tc;
            }
        }
    }

    PromotedTerms {
        terms: out_terms,
        promoted_keys,
    }
}
