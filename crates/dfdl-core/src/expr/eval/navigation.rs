//! XPath path resolution and infoset navigation.
//!
//! Normative reference: [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221), [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225), [XPath 2.0](https://www.w3.org/TR/xpath20/).

extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::ast::ExprAst;
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use crate::infoset::value::DfdlValue;
use crate::types::InfosetPath;
use super::context::ExprContext;
use super::{eval_dfdl_prop_str, eval_prop_str_with_ctx};
use super::eval_expr;

/// Resolves effective encoding for `props` under `ctx` (honoring dynamic `encoding` & `byteOrder`).
pub(crate) fn resolve_term_encoding(
    props: &crate::schema::ir::ResolvedProperties,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> crate::encoding::EncodingKind {
    if props.encoding_prop.is_expression() || props.unsignaled_utf_bits() != 0 {
        if let Some(c) = ctx {
            if c.depth < super::context::MAX_EVAL_DEPTH {
                let mut bo = props.byte_order;
                if props.byte_order_prop.is_expression() {
                    if let Some(ast) = props.byte_order_prop.expr_ast() {
                        let mut sub_ctx = c.derive_for_path(current_path);
                        if let Ok(v) = eval_expr(ast, &mut sub_ctx) {
                            let s = alloc::format!("{}", v);
                            if let Ok(parsed_bo) = crate::expr::properties::parse_byte_order(&s) {
                                bo = parsed_bo;
                            }
                        }
                    }
                }
                if let Some(ast) = props.encoding_prop.expr_ast() {
                    let mut sub_ctx = c.derive_for_path(current_path);
                    if let Ok(v) = eval_expr(ast, &mut sub_ctx) {
                        let s = alloc::format!("{}", v);
                        return crate::encoding::EncodingKind::parse_name_with_byte_order(&s, bo);
                    }
                } else if props.unsignaled_utf_bits() != 0 {
                    return match (props.unsignaled_utf_bits(), bo) {
                        (16, crate::io::traits::ByteOrder::LittleEndian) => {
                            crate::encoding::EncodingKind::Utf16Le
                        }
                        (16, crate::io::traits::ByteOrder::BigEndian) => {
                            crate::encoding::EncodingKind::Utf16Be
                        }
                        (32, crate::io::traits::ByteOrder::LittleEndian) => {
                            crate::encoding::EncodingKind::Utf32Le
                        }
                        (32, crate::io::traits::ByteOrder::BigEndian) => {
                            crate::encoding::EncodingKind::Utf32Be
                        }
                        _ => props.encoding.clone(),
                    };
                }
            }
        }
    }
    props.encoding.clone()
}

/// Returns `true` if `enc` is variable-width under `props` (including UTF-16 when `utf16Width="variable"`).
#[inline]
pub(crate) fn is_variable_width_for_props(
    enc: &crate::encoding::EncodingKind,
    props: &crate::schema::ir::ResolvedProperties,
) -> bool {
    enc.is_variable_width()
        || (matches!(
            enc,
            crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le
        ) && props.utf16_width() == crate::schema::ir::Utf16Width::Variable)
}

/// Computes the encoded byte length of `text` under DFDL encoding `enc`.
#[inline]
pub(crate) fn encoded_text_byte_len(text: &str, enc: &crate::encoding::EncodingKind) -> usize {
    if matches!(
        enc,
        crate::encoding::EncodingKind::Utf8 | crate::encoding::EncodingKind::Ascii
    ) {
        return text.len();
    }
    crate::encoding::encode_text_string(text, enc.as_str()).len()
}

/// Computes the encoded bit length of `text` under DFDL encoding `enc` (supports sub-byte charsets).
#[inline]
pub(crate) fn encoded_text_bit_len(text: &str, enc: &crate::encoding::EncodingKind) -> usize {
    if let Some(cb) = enc.char_bits() {
        text.chars().count().saturating_mul(cb)
    } else {
        encoded_text_byte_len(text, enc).saturating_mul(8)
    }
}

/// Applies `term`'s escape scheme to string `s` for unparsed value-length calculation (excluding initiator).
pub(crate) fn apply_escape_scheme_for_elem(
    s: &str,
    sch: Option<&crate::schema::ir::CompiledSchema>,
    term: &crate::schema::ir::CompiledTerm,
    current_path: &InfosetPath,
    ctx: Option<&ExprContext>,
) -> String {
    let Some(ref scheme) = term.properties.escape_scheme else {
        return s.to_string();
    };
    let eval_ec = scheme.escape_character.as_deref().map(|raw| {
        if crate::expr::is_expression(raw) {
            let v = eval_prop_str_with_ctx(raw, ctx, current_path).unwrap_or_else(|| raw.to_string());
            crate::expr::properties::decode_dfdl_character_entities(&v)
        } else {
            raw.to_string()
        }
    });
    let eval_eec = scheme.escape_escape_character.as_deref().map(|raw| {
        if crate::expr::is_expression(raw) {
            let v = eval_prop_str_with_ctx(raw, ctx, current_path).unwrap_or_else(|| raw.to_string());
            crate::expr::properties::decode_dfdl_character_entities(&v)
        } else {
            raw.to_string()
        }
    });
    let eval_bs = scheme.escape_block_start.as_deref();
    let eval_be = scheme.escape_block_end.as_deref();
    let mut delims: Vec<(String, bool)> = Vec::new();
    let push_delim_alts = |prop: Option<&crate::schema::ir::DfdlProp<String>>,
                           ignore_case: bool,
                           target_path: &InfosetPath,
                           term_props: &crate::schema::ir::ResolvedProperties,
                           out: &mut Vec<(String, bool)>| {
        let Some(prop) = prop else {
            return;
        };
        let evaluated = match prop {
            crate::schema::ir::DfdlProp::Constant(c) => {
                if c.is_empty() {
                    return;
                }
                c.clone()
            }
            crate::schema::ir::DfdlProp::Expression(expr) => {
                let sub_ctx_storage = ctx.map(|c| {
                    let mut sc = c.derive_for_path(target_path).with_current_props(term_props);
                    if !term_props.in_scope_namespaces.is_empty() {
                        sc = sc.with_namespaces(&term_props.in_scope_namespaces);
                    }
                    sc
                });
                match eval_prop_str_with_ctx(expr.raw.as_str(), sub_ctx_storage.as_ref(), target_path) {
                    Some(v) if !v.is_empty() => v,
                    _ => return,
                }
            }
        };
        for alt in crate::kernel::shared::delimiters::split_delimiter_alternatives(&evaluated) {
            if !alt.is_empty() {
                out.push((alt, ignore_case));
            }
        }
    };
    if term.properties.length_kind == crate::schema::ir::LengthKind::Delimited {
        push_delim_alts(
            term.properties.terminator_prop.as_ref(),
            term.properties.ignore_case,
            current_path,
            &term.properties,
            &mut delims,
        );
        push_delim_alts(
            term.properties.separator_prop.as_ref(),
            term.properties.ignore_case,
            current_path,
            &term.properties,
            &mut delims,
        );
        if let Some(sch) = sch {
            let mut child_id = term.id;
            let mut child_path = current_path.clone();
            while let Some(anc_path) = child_path.parent_path() {
                let Some(anc_term) = sch.find_term_by_path(&anc_path) else {
                    break;
                };
                let mut stopped_at_bounded = false;
                if let crate::schema::ir::TermKind::Element(ref pe) = anc_term.kind {
                    if let crate::schema::ir::CompiledType::Complex(group_id) = pe.type_ir {
                        let mut visited = Vec::new();
                        let mut chain = Vec::new();
                        if crate::kernel::unparser::element::collect_enclosing_group_chain(
                            sch,
                            group_id,
                            child_id,
                            &mut visited,
                            &mut chain,
                        ) {
                            // `chain` is ordered innermost -> outermost; stop at bounded explicit choice.
                            for &g_id in &chain {
                                if let Some(g_term) = sch.get_term(g_id) {
                                    if matches!(
                                        g_term.kind,
                                        crate::schema::ir::TermKind::Choice(_)
                                    ) && g_term.properties.choice_length_kind
                                        == crate::schema::ir::LengthKind::Explicit
                                    {
                                        stopped_at_bounded = true;
                                        break;
                                    }
                                    push_delim_alts(
                                        g_term.properties.separator_prop.as_ref(),
                                        g_term.properties.ignore_case,
                                        &anc_path,
                                        &g_term.properties,
                                        &mut delims,
                                    );
                                    push_delim_alts(
                                        g_term.properties.terminator_prop.as_ref(),
                                        g_term.properties.ignore_case,
                                        &anc_path,
                                        &g_term.properties,
                                        &mut delims,
                                    );
                                }
                            }
                        }
                    }
                }
                if stopped_at_bounded {
                    break;
                }
                if matches!(
                    anc_term.properties.length_kind,
                    crate::schema::ir::LengthKind::Delimited
                        | crate::schema::ir::LengthKind::Implicit
                        | crate::schema::ir::LengthKind::EndOfParent
                ) {
                    push_delim_alts(
                        anc_term.properties.terminator_prop.as_ref(),
                        anc_term.properties.ignore_case,
                        &anc_path,
                        &anc_term.properties,
                        &mut delims,
                    );
                    child_id = anc_term.id;
                    child_path = anc_path;
                } else {
                    // Bounded ancestor shields outer delimiters (DFDL §12.2).
                    break;
                }
            }
        }
    }
    let delim_pairs: Vec<(&str, bool)> = delims.iter().map(|(d, ic)| (d.as_str(), *ic)).collect();
    let eff_enc = resolve_term_encoding(&term.properties, ctx, current_path);
    scheme
        .escape_text_with_encoding(
            s,
            eval_ec.as_deref(),
            eval_eec.as_deref(),
            eval_bs,
            eval_be,
            &delim_pairs,
            Some(&eff_enc),
        )
        .unwrap_or_else(|_| s.to_string())
}

/// Evaluates `DfdlProp<usize>` against `ctx` if dynamic, or returns its constant/legacy `length`.
fn resolve_prop_usize(
    prop: Option<&crate::schema::ir::DfdlProp<usize>>,
    legacy: Option<usize>,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> Option<usize> {
    match prop {
        Some(crate::schema::ir::DfdlProp::Constant(n)) => Some(*n),
        Some(crate::schema::ir::DfdlProp::Expression(expr)) => {
            let c = ctx?;
            if c.depth >= super::context::MAX_EVAL_DEPTH {
                return None;
            }
            let mut sub_ctx = c.derive_for_path(current_path);
            let val = eval_expr(&expr.ast, &mut sub_ctx).ok()?;
            match val {
                DfdlValue::Int(v) if v >= 0 => usize::try_from(v).ok(),
                DfdlValue::Long(v) if v >= 0 => usize::try_from(v).ok(),
                DfdlValue::UnsignedInt(v) => usize::try_from(v).ok(),
                DfdlValue::UnsignedLong(v) => usize::try_from(v).ok(),
                DfdlValue::UnsignedShort(v) => Some(usize::from(v)),
                DfdlValue::UnsignedByte(v) => Some(usize::from(v)),
                DfdlValue::Short(v) if v >= 0 => usize::try_from(v).ok(),
                DfdlValue::Byte(v) if v >= 0 => usize::try_from(v).ok(),
                DfdlValue::Decimal(ref s) => crate::util::parse_non_neg_integral_decimal(s),
                DfdlValue::String(ref s) => s.trim().parse::<usize>().ok(),
                _ => None,
            }
        }
        None => legacy,
    }
}

pub(crate) fn calc_elem_value_length_bits(
    elem: &InfosetElement,
    schema: Option<&crate::schema::ir::CompiledSchema>,
    current_path: &InfosetPath,
    ctx: Option<&ExprContext>,
) -> usize {
    match &elem.state {
        ElementState::Empty if elem.children.is_empty() => {
            if let Some(sch) = schema {
                if let Some(term) = sch.find_term_by_path(current_path).or_else(|| {
                    sch.find_term_by_name(&elem.name.local_name)
                        .and_then(|id| sch.get_term(id))
                }) {
                    if let Some(ref scheme) = term.properties.escape_scheme {
                        if scheme.escape_kind == crate::schema::ir::EscapeKind::EscapeBlock
                            && scheme.generate_escape_block
                                == crate::schema::ir::GenerateEscapeBlock::Always
                        {
                            let eff_enc = resolve_term_encoding(&term.properties, ctx, current_path);
                            let bs = scheme.escape_block_start.as_deref().unwrap_or("");
                            let be = scheme.escape_block_end.as_deref().unwrap_or("");
                            return encoded_text_bit_len(bs, &eff_enc)
                                .saturating_add(encoded_text_bit_len(be, &eff_enc));
                        }
                    }
                }
            }
            0
        }
        ElementState::Nil => {
            if let Some(sch) = schema {
                if let Some(term) = sch.find_term_by_path(current_path).or_else(|| {
                    sch.find_term_by_name(&elem.name.local_name)
                        .and_then(|id| sch.get_term(id))
                }) {
                    let eff_enc = resolve_term_encoding(&term.properties, ctx, current_path);
                    if term.properties.nil_kind == crate::schema::ir::NilKind::LiteralValue {
                        if let Some(nil_raw) = term.properties.nil_value_str() {
                            let eval_raw = eval_prop_str_with_ctx(nil_raw, ctx, current_path);
                            let src = eval_raw.as_deref().unwrap_or(nil_raw);
                            if let Some(first_nil) = src.split_whitespace().next() {
                                let decoded =
                                    crate::expr::properties::decode_dfdl_character_entities(
                                        first_nil,
                                    );
                                return encoded_text_bit_len(&decoded, &eff_enc);
                            }
                        }
                    } else if term.properties.nil_kind
                        == crate::schema::ir::NilKind::LiteralCharacter
                    {
                        if let Some(len) = resolve_prop_usize(
                            term.properties.length_prop.as_ref(),
                            term.properties.length,
                            ctx,
                            current_path,
                        ) {
                            return match term.properties.length_units {
                                crate::schema::ir::LengthUnits::Bits => len,
                                crate::schema::ir::LengthUnits::Bytes => len.saturating_mul(8),
                                crate::schema::ir::LengthUnits::Characters => len.saturating_mul(
                                    crate::encoding::encoding_char_width_bits(&eff_enc),
                                ),
                            };
                        }
                    } else if term.properties.nil_kind
                        == crate::schema::ir::NilKind::LogicalValue
                    {
                        if let (
                            crate::schema::ir::TermKind::Element(el),
                            Some(nil_raw),
                        ) = (&term.kind, term.properties.nil_value_str())
                        {
                            if let crate::schema::ir::CompiledType::Simple(ref st) = el.type_ir {
                                let eval_raw = eval_prop_str_with_ctx(nil_raw, ctx, current_path);
                                let src = eval_raw.as_deref().unwrap_or(nil_raw);
                                if let Some(first_nil) = src.split_whitespace().next() {
                                    let decoded =
                                        crate::expr::properties::decode_dfdl_character_entities(
                                            first_nil,
                                        );
                                    let coerced =
                                        crate::kernel::shared::coercion::coerce_and_validate_ivc_value(
                                            &DfdlValue::String(decoded),
                                            st,
                                            &term.properties,
                                        )
                                        .unwrap_or(DfdlValue::String(String::new()));
                                    let synth = InfosetElement::simple(
                                        elem.name.clone(),
                                        ElementState::Value(coerced),
                                    );
                                    return calc_elem_value_length_bits(
                                        &synth,
                                        schema,
                                        current_path,
                                        ctx,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            0
        }
        ElementState::Value(v) => {
            if let Some(sch) = schema {
                if let Some(term) = sch.find_term_by_path(current_path).or_else(|| {
                    sch.find_term_by_name(&elem.name.local_name)
                        .and_then(|id| sch.get_term(id))
                }) {
                    let eff_enc = resolve_term_encoding(&term.properties, ctx, current_path);
                    let elem_simple_type = if let crate::schema::ir::TermKind::Element(ref el) = term.kind {
                        if let crate::schema::ir::CompiledType::Simple(ref st) = el.type_ir {
                            Some(*st)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    let coerced_val;
                    let v = if let Some(ref st) = elem_simple_type {
                        coerced_val =
                            crate::kernel::shared::coercion::coerce_and_validate_ivc_value(
                                v,
                                st,
                                &term.properties,
                            )
                            .unwrap_or_else(|_| v.clone());
                        &coerced_val
                    } else {
                        v
                    };
                    if let Some(ref st) = elem_simple_type {
                        if let DfdlValue::HexBinary(b) = v {
                            return b.len().saturating_mul(8);
                        }
                        if *st == crate::infoset::DfdlSimpleType::String {
                            let s = alloc::format!("{}", v);
                            let text = if elem.location.is_some() {
                                // Parsed elements already store the unescaped, trimmed logical value.
                                s
                            } else {
                                apply_escape_scheme_for_elem(
                                    &s,
                                    schema,
                                    term,
                                    current_path,
                                    ctx,
                                )
                            };
                            return encoded_text_bit_len(&text, &eff_enc);
                        }
                        if *st == crate::infoset::DfdlSimpleType::HexBinary {
                            let bytes = match v {
                                DfdlValue::HexBinary(b) => b.len(),
                                _ => {
                                    let s = alloc::format!("{}", v);
                                    s.trim().len() / 2
                                }
                            };
                            return bytes.saturating_mul(8);
                        }
                    }
                    if term.properties.representation == crate::schema::ir::Representation::Text {
                        let is_numeric = matches!(
                            v,
                            DfdlValue::Float(_)
                                | DfdlValue::Double(_)
                                | DfdlValue::Decimal(_)
                                | DfdlValue::Int(_)
                                | DfdlValue::Long(_)
                                | DfdlValue::Short(_)
                                | DfdlValue::Byte(_)
                                | DfdlValue::UnsignedInt(_)
                                | DfdlValue::UnsignedLong(_)
                                | DfdlValue::UnsignedShort(_)
                                | DfdlValue::UnsignedByte(_)
                        );
                        if is_numeric {
                            if term.properties.text_number_rep
                                == crate::schema::ir::TextNumberRep::Zoned
                            {
                                let eff_st = elem_simple_type.unwrap_or_else(|| v.simple_type());
                                let eff_signed = crate::util::effective_binary_signed(
                                    eff_st,
                                    term.properties.decimal_signed,
                                );
                                let is_ebcdic = eff_enc == crate::encoding::EncodingKind::Ebcdic;
                                if let Ok(s) = crate::kernel::shared::numbers::encode_zoned_number_with_compiled(
                                    v,
                                    term.properties.compiled_number_pattern(),
                                    term.properties.text_number_pattern(),
                                    term.properties.text_zoned_sign_style(),
                                    is_ebcdic,
                                    eff_signed,
                                    crate::kernel::shared::rounding::NumberRounding::from_props(
                                        &term.properties,
                                    ),
                                ) {
                                    return encoded_text_bit_len(&s, &eff_enc);
                                }
                            } else if term.properties.text_standard_base != 10 {
                                let formatted_radix = if let Some(n) = v.as_i128().filter(|&n| n >= 0) {
                                    match term.properties.text_standard_base {
                                        2 => Some(alloc::format!("{:b}", n)),
                                        8 => Some(alloc::format!("{:o}", n)),
                                        16 => Some(alloc::format!("{:x}", n)),
                                        _ => None,
                                    }
                                } else if let DfdlValue::Decimal(dec_str) = v {
                                    let trimmed = dec_str.trim().strip_prefix('+').unwrap_or(dec_str.trim());
                                    if !trimmed.starts_with('-') {
                                        let int_part = trimmed.split('.').next().unwrap_or(trimmed);
                                        Some(crate::kernel::unparser::element::convert_big_dec_to_radix(
                                            int_part,
                                            term.properties.text_standard_base,
                                        ))
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                };
                                if let Some(s) = formatted_radix {
                                    return encoded_text_bit_len(&s, &eff_enc);
                                }
                            }
                            let zero_rep_opt = if term.properties.text_number_rep
                                != crate::schema::ir::TextNumberRep::Zoned
                                && crate::kernel::shared::numbers::is_numeric_zero(v)
                            {
                                term.properties.text_standard_zero_rep().and_then(|raw_zero| {
                                    raw_zero
                                        .split_whitespace()
                                        .next()
                                        .filter(|first| !first.is_empty())
                                        .map(crate::expr::properties::decode_dfdl_character_entities)
                                })
                            } else {
                                None
                            };
                            if let Some(z) = zero_rep_opt {
                                return encoded_text_bit_len(&z, &eff_enc);
                            }
                            let dec = term
                                .properties
                                .text_standard_decimal_separator_prop()
                                .and_then(|p| eval_dfdl_prop_str(p, ctx, current_path))
                                .unwrap_or_else(|| {
                                    term.properties
                                        .text_standard_decimal_separator_str()
                                        .to_string()
                                });
                            let grp = term
                                .properties
                                .text_standard_grouping_separator_prop()
                                .and_then(|p| eval_dfdl_prop_str(p, ctx, current_path))
                                .unwrap_or_else(|| {
                                    term.properties
                                        .text_standard_grouping_separator_str()
                                        .to_string()
                                });
                            let exp = term
                                .properties
                                .text_standard_exponent_rep_prop()
                                .and_then(|p| eval_dfdl_prop_str(p, ctx, current_path));
                            let dec_first =
                                crate::kernel::shared::numbers::first_decimal_sep(&dec);
                            let s = crate::kernel::shared::numbers::format_text_number_with_compiled(
                                v,
                                term.properties.text_number_pattern(),
                                term.properties.compiled_number_pattern(),
                                &dec_first,
                                &grp,
                                exp.as_deref(),
                                crate::kernel::shared::rounding::NumberRounding::from_props(
                                    &term.properties,
                                ),
                            );
                            return encoded_text_bit_len(&s, &eff_enc);
                        }
                        if let DfdlValue::Boolean(b) = v {
                            let raw_prop = if *b {
                                term.properties.text_boolean_true_rep_prop()
                            } else {
                                term.properties.text_boolean_false_rep_prop()
                            };
                            let text_rep = if let Some(prop) = raw_prop {
                                let eval = eval_dfdl_prop_str(prop, ctx, current_path)
                                    .unwrap_or_else(|| prop.as_str().to_string());
                                let first = eval.split_whitespace().next().unwrap_or("");
                                crate::expr::properties::decode_dfdl_character_entities(first)
                            } else {
                                alloc::format!("{}", v)
                            };
                            return encoded_text_bit_len(&text_rep, &eff_enc);
                        }
                        // Calendar types (Date, Time, DateTime) formatted with text representation:
                        // apply calendarPattern, calendarLanguage, and calendarTimeZone with encoding width.
                        let is_calendar = matches!(
                            v,
                            DfdlValue::Date(_) | DfdlValue::Time(_) | DfdlValue::DateTime(_)
                        );
                        if is_calendar {
                            if let Some(pat) = term.properties.calendar_pattern_str() {
                                let s_val = alloc::format!("{}", v);
                                let eval_lang = term
                                    .properties
                                    .calendar_language_prop()
                                    .and_then(|p| eval_dfdl_prop_str(p, ctx, current_path));
                                let eval_tz = term
                                    .properties
                                    .calendar_time_zone_prop()
                                    .and_then(|p| eval_dfdl_prop_str(p, ctx, current_path));
                                if let Ok(formatted) =
                                    crate::kernel::shared::calendar::format_calendar_with_compiled_opts(
                                        &s_val,
                                        pat,
                                        term.properties.compiled_calendar_pattern(),
                                        eval_lang.as_deref(),
                                        eval_tz.as_deref(),
                                        term.properties.calendar_first_day_of_week(),
                                        term.properties.calendar_days_in_first_week(),
                                        term.properties.calendar_observe_dst(),
                                    )
                                {
                                    return encoded_text_bit_len(&formatted, &eff_enc);
                                }
                            }
                        }
                        let raw_str = alloc::format!("{}", v);
                        return encoded_text_bit_len(&raw_str, &eff_enc);
                    }
                    // Binary representation
                    if term.properties.length_kind == crate::schema::ir::LengthKind::Explicit {
                        if let Some(len) = resolve_prop_usize(
                            term.properties.length_prop.as_ref(),
                            term.properties.length,
                            ctx,
                            current_path,
                        ) {
                            return match term.properties.length_units {
                                crate::schema::ir::LengthUnits::Bits => len,
                                crate::schema::ir::LengthUnits::Bytes => len.saturating_mul(8),
                                crate::schema::ir::LengthUnits::Characters => len.saturating_mul(
                                    crate::encoding::encoding_char_width_bits(&eff_enc),
                                ),
                            };
                        }
                    }
                    if matches!(v, DfdlValue::Boolean(_)) {
                        // DFDL §13.10: implicit binary xs:boolean length is 32 bits (4 bytes).
                        return 32;
                    }
                    if matches!(
                        term.properties.binary_number_rep,
                        crate::schema::ir::BinaryNumberRep::Packed
                            | crate::schema::ir::BinaryNumberRep::Bcd
                            | crate::schema::ir::BinaryNumberRep::Ibm4690Packed
                    ) {
                        let s = alloc::format!("{}", v);
                        let is_neg = s.trim_start().starts_with('-');
                        let digits = s.chars().filter(|c| c.is_ascii_digit()).count().max(1);
                        let bytes = match term.properties.binary_number_rep {
                            crate::schema::ir::BinaryNumberRep::Packed => {
                                digits.saturating_add(1).div_ceil(2)
                            }
                            crate::schema::ir::BinaryNumberRep::Bcd => digits.div_ceil(2),
                            crate::schema::ir::BinaryNumberRep::Ibm4690Packed => {
                                digits.saturating_add(usize::from(is_neg)).div_ceil(2)
                            }
                            crate::schema::ir::BinaryNumberRep::Binary => 0,
                        };
                        return bytes.saturating_mul(8);
                    }
                    if let DfdlValue::Decimal(s) = v {
                        let eff_st = elem_simple_type.unwrap_or(crate::infoset::DfdlSimpleType::Decimal);
                        let eff_vp = crate::util::effective_virtual_point(
                            eff_st,
                            term.properties.binary_decimal_virtual_point,
                        );
                        let eff_signed = crate::util::effective_binary_signed(
                            eff_st,
                            term.properties.decimal_signed,
                        );
                        if let Ok((is_neg, scaled)) =
                            crate::util::scale_decimal_string_exact(s, eff_vp)
                        {
                            if let Ok(bytes) =
                                crate::kernel::unparser::element::decimal_digits_to_twos_complement_bytes(
                                    is_neg,
                                    &scaled,
                                    None,
                                    eff_signed,
                                    true,
                                )
                            {
                                return bytes.len().saturating_mul(8);
                            }
                        }
                    }
                    if matches!(
                        v,
                        DfdlValue::Date(_) | DfdlValue::Time(_) | DfdlValue::DateTime(_)
                    ) {
                        return match term.properties.binary_calendar_rep() {
                            crate::schema::ir::BinaryCalendarRep::BinarySeconds => 32,
                            crate::schema::ir::BinaryCalendarRep::BinaryMilliseconds => 64,
                            _ => 32,
                        };
                    }
                }
            }
            let default_bytes = match v {
                DfdlValue::String(s) => s.len(),
                DfdlValue::HexBinary(b) => b.len(),
                DfdlValue::DateTime(s)
                | DfdlValue::Date(s)
                | DfdlValue::Time(s)
                | DfdlValue::Decimal(s) => s.len(),
                DfdlValue::Int(_) | DfdlValue::UnsignedInt(_) | DfdlValue::Float(_) => 4,
                DfdlValue::Long(_) | DfdlValue::UnsignedLong(_) | DfdlValue::Double(_) => 8,
                DfdlValue::Short(_) | DfdlValue::UnsignedShort(_) => 2,
                DfdlValue::Byte(_) | DfdlValue::UnsignedByte(_) | DfdlValue::Boolean(_) => 1,
            };
            default_bytes.saturating_mul(8)
        }
        _ => {
            let mut total = 0usize;
            for child in &elem.children {
                match child {
                    InfosetNode::Element(sub) => {
                        let mut sub_path = current_path.clone();
                        let _ = sub_path.try_push(&sub.name.local_name);
                        let sub_bits = calc_elem_value_length_bits(sub, schema, &sub_path, ctx);
                        total = total.saturating_add(sub_bits);
                        if let Some(sch) = schema {
                            if let Some(term) = sch.find_term_by_path(&sub_path) {
                                if term.properties.length_kind
                                    == crate::schema::ir::LengthKind::Prefixed
                                {
                                    let prefix_bytes = term
                                        .properties
                                        .prefix_length_type
                                        .as_ref()
                                        .map(|d| d.prefix_bytes())
                                        .unwrap_or(2);
                                    total = total.saturating_add(prefix_bytes.saturating_mul(8));
                                }
                                if let Some(term_str) = term.properties.terminator_str() {
                                    total = total.saturating_add(term_str.len().saturating_mul(8));
                                }
                                if let Some(init_str) = term.properties.initiator_str() {
                                    total = total.saturating_add(init_str.len().saturating_mul(8));
                                }
                            }
                        }
                    }
                }
            }
            total
        }
    }
}

#[cfg(test)]
pub(crate) fn calc_elem_value_length(
    elem: &InfosetElement,
    schema: Option<&crate::schema::ir::CompiledSchema>,
    current_path: &InfosetPath,
    ctx: Option<&ExprContext>,
) -> usize {
    calc_elem_value_length_bits(elem, schema, current_path, ctx) / 8
}

/// Formats `path` into canonical Clark-notation OVC map key using `ctx.in_scope_namespaces`
/// and `ctx.unqualified_path_step_policy` so `ovc_values` lookups match `UnparserEngine` keys.
fn format_ovc_lookup_key(
    path: &InfosetPath,
    ctx: &ExprContext,
    use_default_for_unprefixed: bool,
) -> alloc::string::String {
    use core::fmt::Write;
    let mut s = alloc::string::String::new();
    let default_ns = ctx
        .in_scope_namespaces
        .iter()
        .rev()
        .find(|(p, _)| p.is_empty())
        .map(|(_, u)| u.as_str());
    for step in path.steps() {
        s.push('/');
        match &step.target {
            crate::types::StepTarget::Clark { uri, local, .. } => {
                let _ = write!(s, "{{{}}}{}", uri, local);
            }
            crate::types::StepTarget::Prefixed { prefix, local, raw } => {
                if let Some((_, uri)) = ctx
                    .in_scope_namespaces
                    .iter()
                    .rev()
                    .find(|(p, _)| p == prefix)
                {
                    let _ = write!(s, "{{{}}}{}", uri, local);
                } else {
                    s.push_str(raw);
                }
            }
            crate::types::StepTarget::Unprefixed(local) => {
                if use_default_for_unprefixed {
                    if let Some(def_uri) = default_ns {
                        let _ = write!(s, "{{{}}}{}", def_uri, local);
                    } else {
                        s.push_str(local);
                    }
                } else {
                    s.push_str(local);
                }
            }
            _ => s.push_str(step.raw_target()),
        }
        if let Some(idx) = step.index_predicate {
            let _ = write!(s, "[{}]", idx);
        } else if let Some(ref pred) = step.predicate_expr {
            let _ = write!(s, "[{}]", pred);
        }
    }
    if s.is_empty() && path.is_absolute() {
        s.push('/');
    }
    s
}

/// Looks up `norm` in a canonical-path-keyed map (used for OVC values and element start bit offsets).
pub(crate) fn lookup_path_map<'a, V>(
    map: &'a alloc::collections::BTreeMap<alloc::string::String, V>,
    norm: &InfosetPath,
    ctx: &ExprContext,
) -> Option<&'a V> {
    let use_def = matches!(
        ctx.unqualified_path_step_policy,
        crate::types::UnqualifiedPathStepPolicy::DefaultNamespace
            | crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
    );
    let primary = format_ovc_lookup_key(norm, ctx, use_def);
    if let Some(v) = map.get(&primary) {
        return Some(v);
    }
    if ctx.unqualified_path_step_policy
        == crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
    {
        let fallback_unqual = format_ovc_lookup_key(norm, ctx, false);
        if let Some(v) = map.get(&fallback_unqual) {
            return Some(v);
        }
    }
    None
}

pub(crate) fn lookup_ovc_map<'a>(
    ovc_map: &'a alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    norm: &InfosetPath,
    ctx: &ExprContext,
) -> Option<&'a DfdlValue> {
    lookup_path_map(ovc_map, norm, ctx)
}

pub(crate) fn resolve_step_ns<'a>(
    step: &'a crate::types::PathStep,
    ns: &'a [(alloc::string::String, alloc::string::String)],
) -> Option<&'a str> {
    match &step.target {
        crate::types::StepTarget::Clark { uri, .. } => Some(uri.as_str()),
        crate::types::StepTarget::Prefixed { prefix, .. } => {
            ns.iter().rev().find(|(p, _)| p == prefix).map(|(_, u)| u.as_str())
        }
        crate::types::StepTarget::Unprefixed(_) => {
            ns.iter().rev().find(|(p, _)| p.is_empty()).map(|(_, u)| u.as_str())
        }
        _ => None,
    }
}

fn steps_match_node(
    a: &crate::types::PathStep,
    b: &crate::types::PathStep,
    ns: &[(alloc::string::String, alloc::string::String)],
    is_last_norm: bool,
    occurs_index: usize,
) -> bool {
    let a_local = a.local_name();
    let b_local = b.local_name();
    if a_local.is_empty() || a_local != b_local {
        return false;
    }
    if let (Some(ans), Some(bns)) = (resolve_step_ns(a, ns), resolve_step_ns(b, ns)) {
        if ans != bns {
            return false;
        }
    }
    if is_last_norm {
        if a.predicate_expr.is_some() {
            return false;
        }
        if let Some(ni) = a.index_predicate {
            let ci = b.index_predicate.unwrap_or_else(|| occurs_index.max(1));
            if ni != ci {
                return false;
            }
        }
        true
    } else {
        match (a.index_predicate, b.index_predicate) {
            (Some(ai), Some(bi)) => ai == bi,
            (Some(ai), None) => ai == 1,
            (None, Some(bi)) => bi <= 1,
            (None, None) => true,
        }
    }
}

/// Checks whether normalized expression path `norm` refers to the exact same element
/// instance as `curr` under explicit namespace bindings and `occurs_index` (§18.4).
pub(crate) fn paths_refer_to_same_node_with_ns(
    norm: &InfosetPath,
    curr: &InfosetPath,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    occurs_index: usize,
) -> bool {
    let n_steps = norm.steps();
    let c_steps = curr.steps();
    if n_steps.is_empty() || n_steps.len() != c_steps.len() {
        return false;
    }
    let last_idx = n_steps.len().saturating_sub(1);
    n_steps
        .iter()
        .zip(c_steps.iter())
        .enumerate()
        .all(|(i, (a, b))| steps_match_node(a, b, in_scope_namespaces, i == last_idx, occurs_index))
}

/// Returns `true` when normalized expression path `norm` refers to the exact same element
/// instance as `curr` under active namespace bindings and `occurs_index` (§18.4).
pub(crate) fn paths_refer_to_same_node(
    norm: &InfosetPath,
    curr: &InfosetPath,
    ctx: &ExprContext,
) -> bool {
    paths_refer_to_same_node_with_ns(norm, curr, ctx.in_scope_namespaces, ctx.occurs_index)
}

/// Returns `true` when `norm` names a strict ancestor of `curr`.
pub(crate) fn is_ancestor_path(norm: &InfosetPath, curr: &InfosetPath, ctx: &ExprContext) -> bool {
    let n_steps = norm.steps();
    let c_steps = curr.steps();
    if n_steps.is_empty() || n_steps.len() >= c_steps.len() {
        return false;
    }
    n_steps
        .iter()
        .zip(c_steps.iter())
        .all(|(a, b)| steps_match_node(a, b, ctx.in_scope_namespaces, false, ctx.occurs_index))
}

pub(crate) fn strip_path_namespaces(path: &InfosetPath) -> alloc::string::String {
    let mut s = alloc::string::String::new();
    for step in path.steps() {
        s.push('/');
        s.push_str(step.local_name());
        if let Some(idx) = step.index_predicate {
            let _ = core::fmt::write(&mut s, format_args!("[{}]", idx));
        } else if let Some(ref pred) = step.predicate_expr {
            let _ = core::fmt::write(&mut s, format_args!("[{}]", pred));
        }
    }
    if s.is_empty() {
        s.push('/');
    }
    s
}

/// Evaluates the `dfdl:outputValueCalc` of the schema element addressed by `norm`, if any.
pub(crate) fn eval_ovc_for_path(ctx: &ExprContext, norm: &InfosetPath) -> Option<DfdlValue> {
    if ctx.is_parsing || ctx.depth >= super::context::MAX_EVAL_DEPTH {
        return None;
    }
    if let Some(ovc_map) = ctx.ovc_values {
        if !ovc_map.is_empty() {
            if let Some(val) = lookup_ovc_map(ovc_map, norm, ctx) {
                return Some(val.clone());
            }
        }
    }
    let schema = ctx.schema?;
    let term = schema.find_term_by_path(norm).or_else(|| {
        if norm.steps().len() <= 1 {
            let clean_seg = norm.last_step()?.local_name();
            schema.get_term(schema.find_term_by_name(clean_seg)?)
        } else {
            None
        }
    })?;
    let ast_cow = if let Some(sir_ast) = schema.term_expr_ast(
        term.id,
        crate::schema::semantic::ExprOrigin::OutputValueCalc,
    ) {
        Some(alloc::borrow::Cow::Borrowed(sir_ast))
    } else {
        match term.properties.output_value_calc_prop.as_ref() {
            Some(crate::schema::ir::DfdlProp::Constant(c)) => {
                match crate::expr::PropertySyntax::parse(c) {
                    crate::expr::PropertySyntax::Expression(body) => {
                        Some(alloc::borrow::Cow::Owned(crate::expr::parse_expr(body).ok()?))
                    }
                    crate::expr::PropertySyntax::UnterminatedExpression(_) => None,
                    crate::expr::PropertySyntax::Literal(_) => Some(alloc::borrow::Cow::Owned(
                        crate::expr::ast::ExprAst::Literal(
                            crate::infoset::value::DfdlValue::String(c.clone()),
                        ),
                    )),
                }
            }
            Some(crate::schema::ir::DfdlProp::Expression(expr)) => {
                Some(alloc::borrow::Cow::Borrowed(&expr.ast))
            }
            None => None,
        }
    };
    let ast = ast_cow?;
    if ctx.unparsed_start_bits.is_some() {
        let mut anc_has_nvi = !term.properties.new_variable_instances_compiled.is_empty();
        if !anc_has_nvi {
            let mut cur = norm.clone();
            while let Some(p) = cur.parent_path() {
                if let Some(t) = schema.find_term_by_path(&p) {
                    if !t.properties.new_variable_instances_compiled.is_empty() {
                        anc_has_nvi = true;
                        break;
                    }
                }
                cur = p;
            }
        }
        if anc_has_nvi || ast.has_variable_or_property_ref() {
            return None;
        }
    }
    let (sub_occurs_index, sub_in_array) =
        if let Some(idx) = norm.last_step().and_then(|s| s.index_predicate) {
            (idx, true)
        } else if paths_refer_to_same_node(norm, ctx.current_path, ctx) {
            (ctx.occurs_index, ctx.in_array_context)
        } else {
            let is_arr = matches!(
                &term.kind,
                crate::schema::ir::TermKind::Element(el)
                    if el.max_occurs.is_none() || el.max_occurs > Some(1)
            );
            (1, is_arr)
        };
    let namespaces = if !term.properties.in_scope_namespaces.is_empty() {
        &term.properties.in_scope_namespaces
    } else {
        ctx.in_scope_namespaces
    };
    let mut sub_ctx = ctx
        .derive_for_path(norm)
        .with_occurs_index(sub_occurs_index)
        .with_in_array(sub_in_array)
        .with_namespaces(namespaces)
        .with_current_props(&term.properties);
    let raw_val = eval_expr(&ast, &mut sub_ctx).ok()?;
    if let crate::schema::ir::TermKind::Element(ref el) = term.kind {
        if let crate::schema::ir::CompiledType::Simple(ref st) = el.type_ir {
            if let Ok(coerced) =
                crate::kernel::shared::coercion::coerce_and_validate_ivc_value(
                    &raw_val,
                    st,
                    &term.properties,
                )
            {
                return Some(coerced);
            }
        }
    }
    Some(raw_val)
}

fn axis_step_ns_mismatch_with_ns(
    expected_step: &crate::types::PathStep,
    curr_step: &crate::types::PathStep,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    unqualified_path_step_policy: crate::types::UnqualifiedPathStepPolicy,
) -> bool {
    match (
        &expected_step.target,
        resolve_step_ns(curr_step, in_scope_namespaces),
    ) {
        (crate::types::StepTarget::Clark { uri, .. }, Some(cu)) => uri.as_str() != cu,
        (crate::types::StepTarget::Clark { .. }, None) => true,
        (crate::types::StepTarget::Prefixed { prefix, .. }, curr_ns) => {
            let exp_ns = in_scope_namespaces
                .iter()
                .rev()
                .find(|(p, _)| p == prefix)
                .map(|(_, u)| u.as_str());
            exp_ns.is_some() && exp_ns != curr_ns
        }
        (crate::types::StepTarget::Unprefixed(_), Some(cu)) => {
            let def_ns = in_scope_namespaces
                .iter()
                .rev()
                .find(|(p, _)| p.is_empty())
                .map(|(_, u)| u.as_str());
            match unqualified_path_step_policy {
                crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace => {
                    def_ns.is_some_and(|du| du != cu)
                }
                crate::types::UnqualifiedPathStepPolicy::DefaultNamespace => def_ns != Some(cu),
                crate::types::UnqualifiedPathStepPolicy::NoNamespace => true,
            }
        }
        (crate::types::StepTarget::Unprefixed(_), None) => {
            unqualified_path_step_policy
                == crate::types::UnqualifiedPathStepPolicy::DefaultNamespace
                && in_scope_namespaces
                    .iter()
                    .rev()
                    .any(|(p, u)| p.is_empty() && !u.is_empty())
        }
        _ => false,
    }
}

/// Validates and applies a `self::` or `parent::` axis step against `norm`.
fn normalize_axis_step(
    path: &InfosetPath,
    step: &crate::types::PathStep,
    norm: &mut InfosetPath,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    unqualified_path_step_policy: crate::types::UnqualifiedPathStepPolicy,
) -> DFDLResult<()> {
    if step.index_predicate.is_some() || step.predicate_expr.is_some() {
        let msg = alloc::format!(
            "Schema Definition Error: Indexing is only allowed on arrays. Invalid index expression '{}'",
            step.to_segment_string()
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    if step.is_parent() {
        if norm.steps().len() <= 1 {
            let msg = alloc::format!(
                "Schema Definition Error: Relative path step '..' navigates past root element in path '{}'",
                path
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
                .with_code(crate::error::DFDLErrorCode::PastRootNavigation));
        }
        norm.pop();
    }
    let clean_expected = step.local_name();
    if clean_expected != "." && clean_expected != ".." && !clean_expected.is_empty() {
        let curr_step = norm.last_step();
        let clean_curr_head = curr_step.map(|s| s.local_name()).unwrap_or("");
        let ns_mismatch = curr_step.is_some_and(|cs| {
            (!step.is_self() || !clean_curr_head.is_empty())
                && axis_step_ns_mismatch_with_ns(
                    step,
                    cs,
                    in_scope_namespaces,
                    unqualified_path_step_policy,
                )
        });
        let name_mismatch = if step.is_self() {
            !clean_curr_head.is_empty() && clean_curr_head != clean_expected
        } else {
            clean_curr_head != clean_expected
        };
        if name_mismatch || ns_mismatch {
            let axis_kind = if step.is_self() { "self" } else { "parent" };
            let noun = if step.is_self() { "current" } else { "parent" };
            let msg = alloc::format!(
                "Schema Definition Error: {}::{} does not match {} element '{}'",
                axis_kind,
                step.raw_target(),
                noun,
                clean_curr_head
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }
    Ok(())
}

/// Normalizes a predicate-free [`InfosetPath`] against `current_path` with identical axis
/// validation and past-root checks as [`normalize_infoset_path`].
pub(crate) fn normalize_plain_infoset_path(
    path: &InfosetPath,
    current_path: &InfosetPath,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    unqualified_path_step_policy: crate::types::UnqualifiedPathStepPolicy,
) -> DFDLResult<InfosetPath> {
    let mut norm = if path.is_absolute() {
        InfosetPath::root()
    } else {
        current_path.clone()
    };
    for step in path.steps() {
        if step.is_self() || step.is_parent() {
            normalize_axis_step(
                path,
                step,
                &mut norm,
                in_scope_namespaces,
                unqualified_path_step_policy,
            )?;
        } else {
            if step.index_predicate.is_some() || step.predicate_expr.is_some() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Predicated path step requires full expression evaluation",
                ));
            }
            norm.try_push_step(step.clone())?;
        }
    }
    Ok(norm)
}

pub(crate) fn normalize_infoset_path(
    path: &InfosetPath,
    ctx: &ExprContext,
    _doc: Option<&InfosetDocument>,
) -> DFDLResult<InfosetPath> {
    let mut norm = if path.is_absolute() {
        InfosetPath::root()
    } else {
        ctx.current_path.clone()
    };

    for step in path.steps() {
        if step.is_self() || step.is_parent() {
            normalize_axis_step(
                path,
                step,
                &mut norm,
                ctx.in_scope_namespaces,
                ctx.unqualified_path_step_policy,
            )?;
            continue;
        } else {
            let clean_head = step.local_name();
            let pred_opt = step.predicate_expr.as_deref();
            if step.index_predicate.is_some() || pred_opt.is_some() {
                let pred_display = if let Some(pred_str) = pred_opt {
                    let has_attr_axis = if let Some(pred_ast) = step.predicate_ast.as_deref() {
                        ast_has_attribute_axis(pred_ast)
                    } else {
                        pred_str.contains('@') || pred_str.contains("attribute::")
                    };
                    if has_attr_axis {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: The 'attribute' axis is an unsupported axis",
                        ));
                    }
                    alloc::string::ToString::to_string(pred_str)
                } else {
                    alloc::format!("{}", step.index_predicate.unwrap_or(0))
                };
                if clean_head == "." || clean_head == ".." {
                    let msg = alloc::format!(
                        "Schema Definition Error: Indexing is only allowed on arrays. Invalid index expression '{}'",
                        step.to_segment_string()
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if let Some(schema) = ctx.schema {
                    let mut candidate_path = norm.clone();
                    let _ = candidate_path.try_push(clean_head);
                    let term_opt = schema.find_term_by_path(&candidate_path).or_else(|| {
                        schema
                            .find_term_by_name(clean_head)
                            .and_then(|id| schema.get_term(id))
                    });
                    if let Some(term) = term_opt {
                        if let crate::schema::ir::TermKind::Element(ref elem) = term.kind {
                            let is_scalar = elem.min_occurs == 1 && elem.max_occurs == Some(1);
                            // DFDL §16.1.4: When dfdl:occursCountKind is 'parsed'/'expression'/'stopValue'
                            // on non-scalar particles (minOccurs=0 or maxOccurs>1), indexing is permitted.
                            let is_array = elem.max_occurs.is_none()
                                || elem.max_occurs > Some(1)
                                || (!is_scalar
                                    && matches!(
                                        term.properties.occurs_count_kind,
                                        crate::schema::ir::OccursCountKind::Parsed
                                            | crate::schema::ir::OccursCountKind::Expression
                                            | crate::schema::ir::OccursCountKind::StopValue
                                    ));
                            if !is_array {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Indexing is only allowed on arrays. Invalid index expression '{}[{}]' for non-array element '{}'",
                                    step.raw_target(),
                                    pred_display,
                                    clean_head
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                    }
                }
            }
            if let Some(idx) = step.index_predicate {
                let mut new_step = step.clone();
                new_step.index_predicate = Some(idx);
                new_step.predicate_expr = None;
                new_step.predicate_ast = None;
                norm.try_push_step(new_step)?;
            } else if let Some(pred_str) = pred_opt {
                if ctx.depth >= super::context::MAX_EVAL_DEPTH {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::ExpressionError,
                        "Expression evaluation depth limit exceeded",
                    ));
                }
                let parsed_fallback;
                let ast = if let Some(cached) = step.predicate_ast.as_deref() {
                    cached
                } else {
                    parsed_fallback = crate::expr::parse_expr(pred_str)?;
                    &parsed_fallback
                };
                let mut sub_ctx = ctx.derive_for_path(ctx.current_path);
                let val = eval_expr(ast, &mut sub_ctx)?;
                let pred_overflow = |v_str: alloc::string::String| {
                    DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Path predicate '[{}]' index '{}' exceeds addressable usize range",
                            pred_str, v_str
                        ),
                    )
                };
                let evaluated_index = match val {
                    DfdlValue::Int(i) if i > 0 => (
                        Some(usize::try_from(i).map_err(|_| pred_overflow(alloc::format!("{}", i)))?),
                        None,
                    ),
                    DfdlValue::Int(i) => (None, Some(alloc::format!("{}", i))),
                    DfdlValue::Long(i) if i > 0 => (
                        Some(usize::try_from(i).map_err(|_| pred_overflow(alloc::format!("{}", i)))?),
                        None,
                    ),
                    DfdlValue::Long(i) => (None, Some(alloc::format!("{}", i))),
                    DfdlValue::Short(i) if i > 0 => (
                        Some(usize::try_from(i).map_err(|_| pred_overflow(alloc::format!("{}", i)))?),
                        None,
                    ),
                    DfdlValue::Short(i) => (None, Some(alloc::format!("{}", i))),
                    DfdlValue::Byte(i) if i > 0 => (
                        Some(usize::try_from(i).map_err(|_| pred_overflow(alloc::format!("{}", i)))?),
                        None,
                    ),
                    DfdlValue::Byte(i) => (None, Some(alloc::format!("{}", i))),
                    DfdlValue::UnsignedInt(u) if u > 0 => (
                        Some(usize::try_from(u).map_err(|_| pred_overflow(alloc::format!("{}", u)))?),
                        None,
                    ),
                    DfdlValue::UnsignedInt(0) => (None, Some(alloc::string::String::from("0"))),
                    DfdlValue::UnsignedLong(u) if u > 0 => (
                        Some(usize::try_from(u).map_err(|_| pred_overflow(alloc::format!("{}", u)))?),
                        None,
                    ),
                    DfdlValue::UnsignedLong(0) => (None, Some(alloc::string::String::from("0"))),
                    DfdlValue::UnsignedShort(u) if u > 0 => (Some(usize::from(u)), None),
                    DfdlValue::UnsignedShort(0) => (None, Some(alloc::string::String::from("0"))),
                    DfdlValue::UnsignedByte(u) if u > 0 => (Some(usize::from(u)), None),
                    DfdlValue::UnsignedByte(0) => (None, Some(alloc::string::String::from("0"))),
                    DfdlValue::Decimal(ref s) => {
                        let trimmed = s.trim();
                        if let Some((neg, int_part, frac_part)) =
                            super::helpers::parse_decimal_lexical(trimmed)
                        {
                            if !frac_part.bytes().all(|b| b == b'0') {
                                return Err(DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Schema Definition Error: Non-integer path predicate '[{}]' evaluated to fractional decimal '{}'",
                                        pred_str, s
                                    ),
                                ));
                            }
                            let digits = int_part.trim_start_matches('0');
                            let int_norm = if digits.is_empty() {
                                alloc::string::String::from("0")
                            } else if neg {
                                alloc::format!("-{}", digits)
                            } else {
                                alloc::string::String::from(digits)
                            };
                            if let Ok(i) = int_norm.parse::<i64>() {
                                if i > 0 {
                                    (
                                        Some(usize::try_from(i).map_err(|_| {
                                            DFDLError::new(
                                                DFDLErrorKind::SchemaDefinition,
                                                &alloc::format!(
                                                    "Schema Definition Error: Path predicate '[{}]' integer '{}' out of range",
                                                    pred_str, s
                                                ),
                                            )
                                        })?),
                                        None,
                                    )
                                } else {
                                    (None, Some(int_norm))
                                }
                            } else {
                                return Err(DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Schema Definition Error: Path predicate '[{}]' integer '{}' out of range",
                                        pred_str, s
                                    ),
                                ));
                            }
                        } else {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Non-integer path predicate '[{}]' evaluated to '{}'",
                                    pred_str, s
                                ),
                            ));
                        }
                    }
                    other => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: Non-integer path predicate '[{}]' evaluated to {:?}",
                                pred_str,
                                other.simple_type()
                            ),
                        ));
                    }
                };
                let mut new_step = step.clone();
                if let Some(idx) = evaluated_index.0 {
                    new_step.index_predicate = Some(idx);
                    new_step.predicate_expr = None;
                    new_step.predicate_ast = None;
                } else if let Some(neg_pred) = evaluated_index.1 {
                    new_step.index_predicate = None;
                    new_step.predicate_expr = Some(neg_pred);
                    new_step.predicate_ast = None;
                }
                norm.try_push_step(new_step)?;
            } else {
                norm.try_push_step(step.clone())?;
            }
        }
    }

    Ok(norm)
}

/// Returns `true` if compiled expression `ast` structurally references an element step named `target_local`.
fn ast_has_attribute_axis(ast: &ExprAst) -> bool {
    match ast {
        ExprAst::Literal(_) | ExprAst::Variable(_) => false,
        ExprAst::Path(p) => p.steps().iter().any(|s| {
            let raw = s.raw_target();
            raw.starts_with('@')
                || raw.starts_with("attribute::")
                || s.predicate_ast.as_deref().is_some_and(ast_has_attribute_axis)
        }),
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            ast_has_attribute_axis(cond)
                || ast_has_attribute_axis(then_expr)
                || ast_has_attribute_axis(else_expr)
        }
        ExprAst::Unary { expr, .. } => ast_has_attribute_axis(expr),
        ExprAst::Binary { left, right, .. } => {
            ast_has_attribute_axis(left) || ast_has_attribute_axis(right)
        }
        ExprAst::FnCall { args, .. } => args.iter().any(ast_has_attribute_axis),
    }
}

fn ast_references_local_name(ast: &ExprAst, target_local: &str) -> bool {
    match ast {
        ExprAst::Literal(_) | ExprAst::Variable(_) => false,
        ExprAst::Path(p) => p.steps().iter().any(|s| {
            s.local_name() == target_local
                || if let Some(sub) = s.predicate_ast.as_deref() {
                    ast_references_local_name(sub, target_local)
                } else {
                    s.predicate_expr.as_deref().is_some_and(|pe| {
                        crate::expr::parse_expr(pe)
                            .is_ok_and(|sub| ast_references_local_name(&sub, target_local))
                    })
                }
        }),
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            ast_references_local_name(cond, target_local)
                || ast_references_local_name(then_expr, target_local)
                || ast_references_local_name(else_expr, target_local)
        }
        ExprAst::Unary { expr, .. } => ast_references_local_name(expr, target_local),
        ExprAst::Binary { left, right, .. } => {
            ast_references_local_name(left, target_local)
                || ast_references_local_name(right, target_local)
        }
        ExprAst::FnCall { args, .. } => {
            args.iter().any(|a| ast_references_local_name(a, target_local))
        }
    }
}

/// Checks for circular length dependencies on `truncateSpecifiedLengthString="yes"` targets (§18.4, §18.6).
pub(crate) fn check_truncate_length_circularity(
    ctx: &ExprContext,
    norm: &InfosetPath,
) -> DFDLResult<()> {
    let Some(sch) = ctx.schema else {
        return Ok(());
    };
    let clean_target = norm.last_step().map(|s| s.local_name()).unwrap_or("");
    let clean_curr = ctx
        .current_path
        .last_step()
        .map(|s| s.local_name())
        .unwrap_or("");
    if clean_curr.is_empty() || clean_target == clean_curr {
        return Ok(());
    }
    let Some(target_term) = sch
        .find_term_by_path(norm)
        .or_else(|| {
            sch.find_term_by_name(clean_target)
                .and_then(|id| sch.get_term(id))
        })
    else {
        return Ok(());
    };
    if target_term.properties.truncate_specified_length_string {
        if let Some(crate::schema::ir::DfdlProp::Expression(expr)) =
            target_term.properties.length_prop.as_ref()
        {
            if ast_references_local_name(&expr.ast, clean_curr) {
                let msg = alloc::format!(
                    "Expression Evaluation Error: Circular reference / circular dependency: element '{}' does not have a value because its length depends on '{}'",
                    clean_target, clean_curr
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                    .with_code(crate::error::DFDLErrorCode::CircularReference)
                    .into_suspension_retryable());
            }
        }
    }
    Ok(())
}

/// Counts `base_key` (scalar) and `base_key[digits]` (array occurrences) via O(log N + K) range scan.
fn count_ovc_key_matches(
    ovc_map: &alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    base_key: &str,
) -> usize {
    let mut count = usize::from(ovc_map.contains_key(base_key));
    let mut bracket_prefix = alloc::string::String::with_capacity(base_key.len().saturating_add(1));
    bracket_prefix.push_str(base_key);
    bracket_prefix.push('[');
    for (key, _) in ovc_map.range::<str, _>((
        core::ops::Bound::Included(bracket_prefix.as_str()),
        core::ops::Bound::Unbounded,
    )) {
        let Some(rest) = key.strip_prefix(bracket_prefix.as_str()) else {
            break;
        };
        if rest
            .strip_suffix(']')
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        {
            count = count.saturating_add(1);
        }
    }
    count
}

/// Counts OVC values matching `norm` (supporting array entries `[1..N]` when unindexed).
pub(crate) fn count_ovc_matches(
    ovc_map: &alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    norm: &InfosetPath,
    ctx: &ExprContext,
) -> usize {
    if ovc_map.is_empty() || norm.steps().is_empty() {
        return 0;
    }
    if norm.last_step().is_some_and(|s| s.index_predicate.is_some()) {
        return usize::from(lookup_ovc_map(ovc_map, norm, ctx).is_some());
    }
    let use_def = matches!(
        ctx.unqualified_path_step_policy,
        crate::types::UnqualifiedPathStepPolicy::DefaultNamespace
            | crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
    );
    let primary = format_ovc_lookup_key(norm, ctx, use_def);
    let cnt = count_ovc_key_matches(ovc_map, &primary);
    if cnt > 0 {
        return cnt;
    }
    if ctx.unqualified_path_step_policy
        == crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
    {
        let fallback_unqual = format_ovc_lookup_key(norm, ctx, false);
        if fallback_unqual != primary {
            let cnt = count_ovc_key_matches(ovc_map, &fallback_unqual);
            if cnt > 0 {
                return cnt;
            }
        }
    }
    0
}

pub(crate) fn path_node_exists(path: &InfosetPath, ctx: &ExprContext) -> DFDLResult<bool> {
    if ctx.doc.is_none() && ctx.builder.is_none() && ctx.ovc_values.is_none() {
        return Ok(false);
    }
    let norm = match normalize_infoset_path(path, ctx, ctx.doc) {
        Ok(n) => n,
        Err(e)
            if e.kind == DFDLErrorKind::SchemaDefinition || e.is_suspension_retryable() =>
        {
            return Err(e);
        }
        Err(_) => return Ok(false),
    };

    let in_ovc = || {
        ctx.ovc_values
            .is_some_and(|m| count_ovc_matches(m, &norm, ctx) > 0)
    };
    match ctx.find_elements_sequence(&norm) {
        Ok(elems) => Ok(elems
            .iter()
            .any(|elem| !matches!(elem.state, ElementState::Absent))
            || in_ovc()),
        Err(e)
            if e.kind == DFDLErrorKind::SchemaDefinition || e.is_suspension_retryable() =>
        {
            Err(e)
        }
        Err(_) => Ok(in_ovc()),
    }
}

/// Resolves an [`InfosetPath`] expression against the current [`ExprContext`].
pub fn resolve_path(path: &InfosetPath, ctx: &ExprContext) -> DFDLResult<DfdlValue> {
    if ctx.doc.is_none() && ctx.builder.is_none() {
        let msg = format!(
            "No Infoset document provided for path resolution: '{}'",
            path
        );
        return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg));
    }

    // Fast path: direct self `.` resolution in active InfosetBuilder (never bypass for sibling names).
    if ctx.ovc_values.is_none() && !path.is_absolute() {
        if let [step] = path.steps() {
            if matches!(step.target, crate::types::StepTarget::SelfNode)
                && step.index_predicate.is_none()
                && step.predicate_expr.is_none()
            {
                if let Some(builder) = ctx.builder {
                    if let Some(last) = builder.last_child_element() {
                        let clean_last = last
                            .name
                            .local_name
                            .split(':')
                            .next_back()
                            .unwrap_or(&last.name.local_name);
                        let curr_name = ctx.current_path.last_step().map(|s| s.local_name()).unwrap_or("");
                        if curr_name.is_empty() || clean_last == curr_name {
                            if let ElementState::Value(ref val) = last.state {
                                return Ok(val.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    let norm = normalize_infoset_path(path, ctx, ctx.doc)?;

    if let Some(ovc_map) = ctx.ovc_values {
        if let Some(val) = lookup_ovc_map(ovc_map, &norm, ctx) {
            return Ok(val.clone());
        }
    }

    let is_self_ref = path.is_self_only()
        || norm == *ctx.current_path
        || paths_refer_to_same_node(&norm, ctx.current_path, ctx);

    let target_elem = match ctx.find_element_with_policy_checked(
        &norm,
        ctx.occurs_index,
        is_self_ref,
    )? {
        Some(elem) => elem,
        None => {
            if is_self_ref {
                let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                let msg = alloc::format!(
                    "Expression Evaluation Error: Self referencing element '{}' does not have a value",
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                    .with_code(crate::error::DFDLErrorCode::NodeHasNoValue)
                    .into_suspension_retryable());
            }
            if let Some(val) = eval_ovc_for_path(ctx, &norm) {
                return Ok(val);
            }
            let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
            let qname = match norm.last_step().map(|s| &s.target) {
                Some(crate::types::StepTarget::Prefixed { raw, .. }) => raw.clone(),
                Some(crate::types::StepTarget::Clark { raw, .. }) => raw.clone(),
                Some(crate::types::StepTarget::Unprefixed(name)) => alloc::format!("{{}}{}", name),
                _ => alloc::format!("{{}}{}", elem_name),
            };
            let msg = format!(
                "Expression Evaluation Error (expression evaluation error) in '{}': Child element '{}' does not exist in Infoset document (No element corresponding to step {} found; Path not found in Infoset document: '{}')",
                ctx.current_path, qname, elem_name, path
            );
            return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                .with_code(crate::error::DFDLErrorCode::MissingNode)
                .into_suspension_retryable());
        }
    };

    match &target_elem.state {
        ElementState::Value(val) => {
            check_truncate_length_circularity(ctx, &norm)?;
            if !ctx.is_parsing {
                if let DfdlValue::String(s) = val {
                    if let Some(sch) = ctx.schema {
                        let clean_target = norm.last_step().map(|st| st.local_name()).unwrap_or("");
                        let term_opt = sch.find_term_by_path(&norm).or_else(|| {
                            sch.find_term_by_name(clean_target)
                                .and_then(|id| sch.get_term(id))
                        });
                        if let Some(term) = term_opt {
                            if let crate::schema::ir::TermKind::Element(ref el) = term.kind {
                                if let crate::schema::ir::CompiledType::Simple(ref st) = el.type_ir
                                {
                                    match st {
                                        crate::infoset::DfdlSimpleType::Date => {
                                            return Ok(DfdlValue::Date(s.clone()));
                                        }
                                        crate::infoset::DfdlSimpleType::Time => {
                                            return Ok(DfdlValue::Time(s.clone()));
                                        }
                                        crate::infoset::DfdlSimpleType::DateTime => {
                                            return Ok(DfdlValue::DateTime(s.clone()));
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(val.clone())
        }
        ElementState::Empty => {
            if let Some(val) = eval_ovc_for_path(ctx, &norm) {
                return Ok(val);
            }
            if !target_elem.children.is_empty() {
                let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                let msg = alloc::format!(
                    "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                    .with_code(crate::error::DFDLErrorCode::NotSimpleValue));
            }
            match ctx.schema.and_then(|s| s.find_term_by_path(&norm)) {
                Some(t) => match &t.kind {
                    crate::schema::ir::TermKind::Element(el) => match el.type_ir {
                        crate::schema::ir::CompiledType::Complex(_) => {
                            let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                            let msg = alloc::format!(
                                "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                                elem_name
                            );
                            Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                                .with_code(crate::error::DFDLErrorCode::NotSimpleValue))
                        }
                        crate::schema::ir::CompiledType::Simple(
                            crate::infoset::DfdlSimpleType::HexBinary,
                        ) => Ok(DfdlValue::HexBinary(alloc::vec![])),
                        crate::schema::ir::CompiledType::Simple(
                            crate::infoset::DfdlSimpleType::String,
                        ) => Ok(DfdlValue::String(String::new())),
                        crate::schema::ir::CompiledType::Simple(_) => {
                            let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                            let msg = alloc::format!(
                                "Expression Evaluation Error: Empty non-string element '{}' has no value",
                                elem_name
                            );
                            Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg))
                        }
                    },
                    _ => Ok(DfdlValue::String(String::new())),
                },
                None => Ok(DfdlValue::String(String::new())),
            }
        }
        ElementState::NoValue | ElementState::Absent => {
            let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
            if is_self_ref || is_ancestor_path(&norm, ctx.current_path, ctx) {
                let msg = alloc::format!(
                    "Expression Evaluation Error: Circular reference: element '{}' refers to itself or an enclosing ancestor '{}'",
                    ctx.current_path.last_step().map(|s| s.local_name()).unwrap_or(""),
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                    .with_code(crate::error::DFDLErrorCode::CircularReference));
            }
            if let Some(val) = eval_ovc_for_path(ctx, &norm) {
                return Ok(val);
            }
            if !target_elem.children.is_empty() {
                let msg = alloc::format!(
                    "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                    .with_code(crate::error::DFDLErrorCode::NotSimpleValue));
            }
            let msg = alloc::format!(
                "Expression Evaluation Error: Element '{}' does not have a value",
                elem_name
            );
            Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                .with_code(crate::error::DFDLErrorCode::NodeHasNoValue)
                .into_suspension_retryable())
        }
        ElementState::Nil => {
            let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
            if is_self_ref || is_ancestor_path(&norm, ctx.current_path, ctx) {
                let msg = alloc::format!(
                    "Expression Evaluation Error: Circular reference: element '{}' refers to itself or an enclosing ancestor '{}'",
                    ctx.current_path.last_step().map(|s| s.local_name()).unwrap_or(""),
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                    .with_code(crate::error::DFDLErrorCode::CircularReference));
            }
            if let Some(val) = eval_ovc_for_path(ctx, &norm) {
                return Ok(val);
            }
            if !target_elem.children.is_empty() {
                let msg = alloc::format!(
                    "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                    .with_code(crate::error::DFDLErrorCode::NotSimpleValue));
            }
            let msg = alloc::format!(
                "Expression Evaluation Error: Element '{}' does not have a value",
                elem_name
            );
            Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                .with_code(crate::error::DFDLErrorCode::NodeHasNoValue))
        }
    }
}
