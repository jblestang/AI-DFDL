//! Evaluation of `dfdl:valueLength` and `dfdl:contentLength` functions (§18.5.3).
//!
//! Normative reference: [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150), [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225).

extern crate alloc;
use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::ast::ExprAst;
use crate::infoset::state::ElementState;
use crate::infoset::tree::InfosetElement;
use crate::infoset::value::DfdlValue;
use crate::schema::semantic::{
    EffectFlags, SemanticSchema, SemanticTerm, SemanticTermKind,
};
use crate::schema::types::{
    EscapeKind, GenerateEscapeBlock, LengthKind, LengthUnits, Representation, TextPadKind,
    TextTrimKind, Utf16Width,
};
use crate::types::{InfosetPath, QName};

use super::navigation::{calc_elem_value_length_bits, eval_ovc_for_path};
use super::{bits_to_requested_units, eval_expr, navigation, unwrap_node_target, ExprContext};

struct LengthTarget<'a> {
    fn_name: &'a str,
    req_units: LengthUnits,
    elem: &'a InfosetElement,
    term: Option<&'a SemanticTerm>,
    norm: &'a InfosetPath,
    enc: crate::encoding::EncodingKind,
    is_self_ref: bool,
    is_var_width: bool,
    is_complex: bool,
}

/// Evaluates `dfdl:valueLength(node, units)` or `dfdl:contentLength(node, units)`.
pub(super) fn eval_value_or_content_length<'a>(
    fn_name: &str,
    args: &[ExprAst],
    ctx: &mut ExprContext<'a>,
) -> DFDLResult<Option<DfdlValue>> {
    if args.len() != 2 {
        let msg = alloc::format!(
            "Schema Definition Error: dfdl:{} requires 2 arguments (node, lengthUnits)",
            fn_name
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }

    let req_units = parse_requested_units(fn_name, crate::util::get_checked(args, 1)?, ctx)?;
    let target_arg = args.first().map(|a| unwrap_node_target(a, ctx)).transpose()?;
    let Some(ExprAst::Path(path)) = target_arg else {
        return Ok(None);
    };

    let norm = normalize_target_path(path, ctx)?;
    let path_term_opt = lookup_target_term(ctx.schema, &norm);

    if let Some(val) = lookup_enclosing_explicit_length(path_term_opt, &norm, req_units, ctx) {
        return Ok(Some(val));
    }

    check_enclosing_length_circularity(fn_name, &norm, path.is_self_only(), ctx)?;
    navigation::check_truncate_length_circularity(ctx, &norm)?;

    let is_self_ref = path.is_self_only()
        || norm == *ctx.current_path
        || navigation::paths_refer_to_same_node(&norm, ctx.current_path, ctx);
    let val_opt = resolve_target_elem(path, &norm, is_self_ref, ctx)?;
    let synth_ovc_elem = if val_opt.is_none() {
        eval_ovc_for_path(ctx, &norm).map(|ovc_val| {
            let clean_name = norm.last_step().map(|s| s.local_name()).unwrap_or("");
            InfosetElement::simple(QName::local(clean_name), ElementState::Value(ovc_val))
        })
    } else {
        None
    };

    let eff_val_opt = val_opt.or(synth_ovc_elem.as_ref());
    if let Some(elem) = eff_val_opt {
        let elem_term_opt = ctx.schema.and_then(|sch| {
            sch.find_term_by_path(&norm).or_else(|| {
                sch.find_term_by_name(&elem.name.local_name)
                    .and_then(|id| sch.semantic_term(id))
            })
        });
        let is_complex = elem_term_opt
            .is_some_and(|t| matches!(&t.kind, SemanticTermKind::ComplexElement { .. }));
        let props_opt = ctx
            .schema
            .zip(elem_term_opt)
            .and_then(|(sch, t)| sch.cold_format_props(t.id));
        let enc = match (ctx.schema, elem_term_opt) {
            (Some(sch), Some(t))
                if !t.framing.has_dynamic_encoding && t.framing.unsignaled_utf_bits == 0 =>
            {
                sch.term_encoding(t.id).clone()
            }
            _ => props_opt
                .map(|p| navigation::resolve_term_encoding(p, Some(ctx), &norm))
                .unwrap_or(crate::encoding::EncodingKind::Utf8),
        };
        let is_var_width = elem_term_opt.map_or_else(
            || props_opt.is_some_and(|p| navigation::is_variable_width_for_props(&enc, p)),
            |t| {
                enc.is_variable_width()
                    || (matches!(
                        enc,
                        crate::encoding::EncodingKind::Utf16Be
                            | crate::encoding::EncodingKind::Utf16Le
                    ) && t.framing.utf16_width == Utf16Width::Variable)
            },
        );
        if req_units == LengthUnits::Characters
            && elem_term_opt.is_some()
            && (!elem.children.is_empty() || is_complex)
            && is_var_width
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Runtime Schema Definition Error: Length in 'characters' is not supported for complex elements with variable-width encoding",
            ));
        }

        let target = LengthTarget {
            fn_name,
            req_units,
            elem,
            term: elem_term_opt,
            norm: &norm,
            enc,
            is_self_ref,
            is_var_width,
            is_complex,
        };
        if let Some(shortcut) = try_length_shortcut(&target, ctx) {
            return Ok(Some(shortcut));
        }
        if let Some(measured) = measure_dynamic_element_length(&target, ctx)? {
            return Ok(Some(measured));
        }
    }

    let fallback_term_opt = eff_val_opt
        .and_then(|elem| {
            ctx.schema.and_then(|sch| {
                sch.find_term_by_path(&norm).or_else(|| {
                    sch.find_term_by_name(&elem.name.local_name)
                        .and_then(|id| sch.semantic_term(id))
                })
            })
        })
        .or(path_term_opt);
    let unit_bits = match (ctx.schema, fallback_term_opt) {
        (Some(sch), Some(t))
            if !t.framing.has_dynamic_encoding && t.framing.unsignaled_utf_bits == 0 =>
        {
            crate::encoding::encoding_char_width_bits(sch.term_encoding(t.id))
        }
        (Some(sch), Some(t)) => sch.cold_format_props(t.id).map_or(8, |p| {
            let enc = navigation::resolve_term_encoding(p, Some(ctx), &norm);
            crate::encoding::encoding_char_width_bits(&enc)
        }),
        _ => 8,
    }
    .max(1);

    if let Some(elem) = eff_val_opt {
        let computed_bits_len = calc_elem_value_length_bits(elem, ctx.schema, &norm, Some(ctx));
        return Ok(Some(DfdlValue::Long(bits_to_requested_units(
            computed_bits_len,
            req_units,
            unit_bits,
            false,
        ))));
    }

    if !ctx.is_parsing && val_opt.is_none() {
        if let Some(bit_len) = synthetic_explicit_bits(ctx.schema, fallback_term_opt) {
            return Ok(Some(DfdlValue::Long(bits_to_requested_units(
                bit_len, req_units, unit_bits, false,
            ))));
        }
    }

    Ok(None)
}

fn synthetic_explicit_bits(
    _schema: Option<&SemanticSchema>,
    term_opt: Option<&SemanticTerm>,
) -> Option<usize> {
    term_opt.and_then(|t| {
        let use_nil_default = t.occurrence().is_some_and(|o| o.use_nil_for_default);
        let is_synth = t.is_element()
            && (t.analysis.local_effects.contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
                || (t.min_occurs() > 0
                    && (t.framing.is_hidden
                        || t.default_value().is_some()
                        || use_nil_default)));
        if is_synth
            && t.framing.representation == Representation::Binary
            && t.framing.length_kind == LengthKind::Explicit
            && t.framing.length_units == LengthUnits::Bits
            && !t.framing.has_dynamic_length
        {
            t.framing.explicit_length
        } else {
            None
        }
    })
}

fn parse_requested_units<'a>(
    fn_name: &str,
    unit_arg: &ExprAst,
    ctx: &mut ExprContext<'a>,
) -> DFDLResult<LengthUnits> {
    let u_val = eval_expr(unit_arg, ctx)?;
    let units_str = alloc::format!("{}", u_val);
    match units_str.as_str() {
        "bits" => Ok(LengthUnits::Bits),
        "bytes" => Ok(LengthUnits::Bytes),
        "characters" => Ok(LengthUnits::Characters),
        _ => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid lengthUnits '{}' for dfdl:{} (expected 'bits', 'bytes', or 'characters')",
                units_str, fn_name
            );
            Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
        }
    }
}

fn normalize_target_path<'a>(
    path: &InfosetPath,
    ctx: &ExprContext<'a>,
) -> DFDLResult<InfosetPath> {
    match navigation::normalize_infoset_path(path, ctx, ctx.doc) {
        Ok(n) => Ok(n),
        Err(e) if e.kind == DFDLErrorKind::SchemaDefinition || e.is_suspension_retryable() => {
            Err(e)
        }
        Err(_) => Ok(path.normalized_against(ctx.current_path)),
    }
}

fn lookup_target_term<'a>(
    schema: Option<&'a SemanticSchema>,
    norm: &InfosetPath,
) -> Option<&'a SemanticTerm> {
    schema.and_then(|sch| {
        sch.find_term_by_path(norm).or_else(|| {
            norm.last_step()
                .and_then(|s| sch.find_term_by_name(s.local_name()).and_then(|id| sch.semantic_term(id)))
        })
    })
}

fn lookup_enclosing_explicit_length(
    target_term_opt: Option<&SemanticTerm>,
    norm: &InfosetPath,
    req_units: LengthUnits,
    ctx: &ExprContext<'_>,
) -> Option<DfdlValue> {
    if target_term_opt.is_some_and(|t| t.framing.length_kind == LengthKind::Explicit) {
        return None;
    }
    let norm_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
    let norm_local = norm.last_step().map(|s| s.local_name()).unwrap_or("");
    let (_, len, len_units, enc) = ctx.enclosing_lengths.iter().rev().find(|(enc_name, _, _, _)| {
        if enc_name.starts_with('/') {
            let mut enc_steps = enc_name.split('/').filter(|s| !s.is_empty());
            let mut norm_steps = norm.steps().iter().map(|s| s.local_name());
            loop {
                match (enc_steps.next(), norm_steps.next()) {
                    (Some(a), Some(b)) => {
                        let a_clean = a.split('[').next().unwrap_or(a);
                        if a_clean != b {
                            return false;
                        }
                    }
                    (None, None) => return true,
                    _ => return false,
                }
            }
        } else {
            let enc_local = crate::types::QNameRef::parse(enc_name).local;
            enc_name == norm_name || enc_local == norm_local
        }
    })?;
    let bit_len = match len_units {
        LengthUnits::Bits => *len,
        LengthUnits::Bytes => len.saturating_mul(8),
        LengthUnits::Characters => len.saturating_mul(crate::encoding::encoding_char_width_bits(enc)),
    };
    let unit_bits = crate::encoding::encoding_char_width_bits(enc);
    Some(DfdlValue::Long(bits_to_requested_units(
        bit_len, req_units, unit_bits, false,
    )))
}

fn check_enclosing_length_circularity(
    fn_name: &str,
    norm: &InfosetPath,
    is_self_only: bool,
    ctx: &ExprContext<'_>,
) -> DFDLResult<()> {
    let is_enclosing = if navigation::is_ancestor_path(norm, ctx.current_path, ctx) {
        true
    } else if norm == ctx.current_path
        || navigation::paths_refer_to_same_node(norm, ctx.current_path, ctx)
    {
        let is_self_length_calc = lookup_target_term(ctx.schema, norm)
            .is_some_and(|term| term.framing.has_dynamic_length || term.framing.truncate_specified_length_string);
        let is_completed = ctx
            .find_element_with_context(norm, ctx.occurs_index)
            .or_else(|| {
                if is_self_only || matches!(norm.steps(), [s] if s.is_self()) {
                    ctx.builder.and_then(|b| b.last_child_element())
                } else {
                    None
                }
            })
            .is_some_and(|elem| {
                elem.location.is_some()
                    || matches!(&elem.state, ElementState::Value(_) | ElementState::Nil)
                    || !elem.children.is_empty()
            });
        if ctx.evaluating_length_expr || (!is_completed && is_self_length_calc) {
            let current_name = ctx.current_path.last_step().map(|s| s.local_name()).unwrap_or("");
            let msg = alloc::format!(
                "Runtime Schema Definition Error: Value length unknown: cannot evaluate dfdl:valueLength for element '{}' while evaluating its length expression",
                current_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
                .into_suspension_retryable());
        }
        !is_completed
    } else {
        false
    };

    if is_enclosing {
        let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
        let qname = if elem_name.contains(':') {
            String::from(elem_name)
        } else {
            alloc::format!("ex:{}", elem_name)
        };
        let current_name = ctx.current_path.last_step().map(|s| s.local_name()).unwrap_or("");
        let kind_label = if fn_name == "contentLength" {
            "Content length unknown - Content Length"
        } else {
            "Value length unknown - Value Length"
        };
        let msg = alloc::format!(
            "Runtime Schema Definition Error: Expression Evaluation Error in '{}': {} cannot be computed for enclosing element '{}'",
            current_name, kind_label, qname
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
            .into_suspension_retryable());
    }
    Ok(())
}

fn resolve_target_elem<'a>(
    path: &InfosetPath,
    norm: &InfosetPath,
    is_self_ref: bool,
    ctx: &ExprContext<'a>,
) -> DFDLResult<Option<&'a InfosetElement>> {
    let val_opt = match ctx.find_element_with_policy_checked(norm, ctx.occurs_index, is_self_ref) {
        Ok(v) => v,
        Err(e)
            if e.kind == DFDLErrorKind::SchemaDefinition
                || e.code == Some(crate::error::DFDLErrorCode::ArrayIndexOutOfRange) =>
        {
            return Err(e);
        }
        Err(_) => None,
    }
    .or_else(|| ctx.find_element_with_context(norm, ctx.occurs_index))
    .or_else(|| {
        if path.is_self_only() || matches!(norm.steps(), [s] if s.is_self()) {
            ctx.builder.and_then(|b| b.last_child_element())
        } else {
            None
        }
    })
    .filter(|elem| {
        matches!(
            &elem.state,
            ElementState::Value(_) | ElementState::Nil | ElementState::Empty
        ) || !elem.children.is_empty()
            || elem.location.is_some()
            || (!ctx.is_parsing
                && ctx.schema.is_some_and(|sch| {
                    sch.find_term_by_path(norm)
                        .or_else(|| {
                            sch.find_term_by_name(&elem.name.local_name)
                                .and_then(|id| sch.semantic_term(id))
                        })
                        .is_some_and(|t| matches!(&t.kind, SemanticTermKind::ComplexElement { .. }))
                }))
    });
    Ok(val_opt)
}

fn try_length_shortcut(target: &LengthTarget<'_>, ctx: &ExprContext<'_>) -> Option<DfdlValue> {
    let elem = target.elem;
    let props = ctx
        .schema
        .zip(target.term)
        .and_then(|(s, t)| s.cold_format_props(t.id));
    let has_ovc_or_default = target.term.is_some_and(|t| {
        t.analysis
            .local_effects
            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
            || t.default_value().is_some()
    });
    let has_always_esc_block = props.is_some_and(|p| {
        p.escape_scheme.as_ref().is_some_and(|s| {
            s.escape_kind == EscapeKind::EscapeBlock
                && s.generate_escape_block == GenerateEscapeBlock::Always
        })
    });
    if target.fn_name == "valueLength"
        && !target.is_complex
        && elem.children.is_empty()
        && !matches!(elem.state, ElementState::Nil)
        && matches!(elem.state, ElementState::Empty)
        && !has_ovc_or_default
        && !has_always_esc_block
    {
        return Some(DfdlValue::Long(0));
    }

    let needs_trunc_measure = target.fn_name == "valueLength"
        && elem.location.is_none()
        && target.term.is_some_and(|t| {
            t.framing.truncate_specified_length_string
                && matches!(
                    t.framing.length_kind,
                    LengthKind::Explicit | LengthKind::Implicit
                )
        });
    if target.req_units == LengthUnits::Characters
        && target.fn_name == "valueLength"
        && !needs_trunc_measure
    {
        if let ElementState::Value(DfdlValue::String(ref s)) = elem.state {
            let text = if elem.location.is_some() {
                s.clone()
            } else if let Some(t) = target.term {
                navigation::apply_escape_scheme_for_elem(s, ctx.schema, t, target.norm, Some(ctx))
            } else {
                s.clone()
            };
            let utf16_fixed = target.term.map_or_else(
                || {
                    props.is_some_and(|p| {
                        matches!(
                            target.enc,
                            crate::encoding::EncodingKind::Utf16Be
                                | crate::encoding::EncodingKind::Utf16Le
                        ) && p.utf16_width() == Utf16Width::Fixed
                    })
                },
                |t| {
                    matches!(
                        target.enc,
                        crate::encoding::EncodingKind::Utf16Be
                            | crate::encoding::EncodingKind::Utf16Le
                    ) && t.framing.utf16_width == Utf16Width::Fixed
                },
            );
            let char_count = if utf16_fixed {
                text.encode_utf16().count()
            } else {
                text.chars().count()
            };
            return Some(DfdlValue::Long(char_count as i64));
        }
    }

    let skip_location_shortcut = target.fn_name == "valueLength"
        && matches!(&elem.state, ElementState::Value(_))
        && props.is_some_and(|p| {
            p.text_trim_kind != TextTrimKind::None || p.text_pad_kind != TextPadKind::None
        });
    if skip_location_shortcut {
        return None;
    }

    let (elem_start, bit_len) = elem.location?;
    let unit_bits = crate::encoding::encoding_char_width_bits(&target.enc).max(1);
    let is_explicit_complex =
        target.term.is_some_and(|t| t.framing.length_kind == LengthKind::Explicit);
    if target.req_units == LengthUnits::Characters && target.is_var_width && !target.is_complex {
        return Some(DfdlValue::Long(measure_var_width_scalar_chars(target, bit_len, ctx)));
    }

    let eff_bits = if target.fn_name == "valueLength" && is_explicit_complex && target.is_complex {
        if elem.children.is_empty() {
            if matches!(elem.state, ElementState::Nil) {
                bit_len
            } else {
                0
            }
        } else if let Some(max_end) = max_child_end_bit(&elem.children) {
            if max_end >= elem_start && max_end <= elem_start.saturating_add(bit_len) {
                max_end.saturating_sub(elem_start)
            } else {
                bit_len
            }
        } else {
            bit_len
        }
    } else {
        bit_len
    };
    let round_up = is_explicit_complex && !elem.children.is_empty();
    Some(DfdlValue::Long(bits_to_requested_units(
        eff_bits,
        target.req_units,
        unit_bits,
        round_up,
    )))
}

fn measure_var_width_scalar_chars(
    target: &LengthTarget<'_>,
    bit_len: usize,
    ctx: &ExprContext<'_>,
) -> i64 {
    let val_bits = calc_elem_value_length_bits(target.elem, ctx.schema, target.norm, Some(ctx));
    let props = ctx
        .schema
        .zip(target.term)
        .and_then(|(s, t)| s.cold_format_props(t.id));
    let val_chars = match &target.elem.state {
        ElementState::Value(DfdlValue::String(s)) => s.chars().count(),
        ElementState::Value(v) => alloc::format!("{}", v).chars().count(),
        ElementState::Nil => props
            .and_then(|p| p.nil_value_str())
            .and_then(|raw| raw.split_whitespace().next())
            .map(|tok| {
                crate::expr::properties::decode_dfdl_character_entities(tok)
                    .chars()
                    .count()
            })
            .unwrap_or(0),
        _ => 0,
    };
    let total_chars = if target.fn_name == "contentLength"
        && bit_len > val_bits
        && props.is_some_and(|p| p.text_pad_kind != TextPadKind::None)
    {
        let pad_byte_len = props
            .map(|p| navigation::encoded_text_byte_len(&p.text_pad_char, &target.enc).max(1))
            .unwrap_or(1);
        let extra_bytes = (bit_len.saturating_sub(val_bits)) / 8;
        val_chars.saturating_add(extra_bytes.checked_div(pad_byte_len).unwrap_or(0))
    } else {
        val_chars
    };
    total_chars as i64
}

fn max_child_end_bit(children: &[crate::infoset::InfosetNode]) -> Option<usize> {
    let mut max_end: Option<usize> = None;
    for crate::infoset::InfosetNode::Element(c) in children {
        if let Some((s, l)) = c.location {
            let end = s.saturating_add(l);
            max_end = Some(max_end.map_or(end, |m| m.max(end)));
        }
        if let Some(sub) = max_child_end_bit(&c.children) {
            max_end = Some(max_end.map_or(sub, |m| m.max(sub)));
        }
    }
    max_end
}

fn measure_dynamic_element_length(
    target: &LengthTarget<'_>,
    ctx: &ExprContext<'_>,
) -> DFDLResult<Option<DfdlValue>> {
    let elem = target.elem;
    let start_bit_off_opt = if let Some((s, _)) = elem.location {
        Some(s)
    } else if target.is_self_ref {
        ctx.current_bit_pos
    } else if let Some(usb) = ctx.unparsed_start_bits {
        navigation::lookup_path_map(usb, target.norm, ctx).copied()
    } else {
        None
    };
    if start_bit_off_opt.is_none()
        && !ctx.is_parsing
        && ctx.unparsed_start_bits.is_some()
        && target.is_complex
    {
        if let (Some(sch), Some(t)) = (ctx.schema, target.term) {
            if sch.term_content_depends_on_bit_offset(t.id) {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    "Unparse Error: Forward contentLength/valueLength awaits target element start bit offset",
                )
                .into_suspension_retryable());
            }
        }
    }
    let start_bit_off = start_bit_off_opt.unwrap_or(0);
    let (target_occurs_idx, target_in_array) = if target.is_self_ref {
        (ctx.occurs_index, ctx.in_array_context)
    } else if let Some(idx) = target.norm.last_step().and_then(|s| s.index_predicate) {
        (idx, true)
    } else {
        (1, false)
    };
    let include_unused = target.fn_name == "contentLength";
    let use_char_measure =
        target.req_units == LengthUnits::Characters && target.is_var_width && !target.is_complex;
    let unit_bits = crate::encoding::encoding_char_width_bits(&target.enc).max(1);

    if !elem.children.is_empty() || target.is_complex {
        if let Some(sch) = ctx.schema {
            match crate::kernel::unparser::element::measure_element_content_bits_ex(
                &crate::kernel::unparser::measure::MeasurementRequest {
                    schema: sch,
                    doc: ctx.doc,
                    elem,
                    path: target.norm,
                    vmap: ctx.variable_map,
                    cache: ctx.content_length_cache,
                    include_element_unused: include_unused,
                    start_bit_offset: start_bit_off,
                    occurs_index: target_occurs_idx,
                    in_array_context: target_in_array,
                    ovc_values: ctx.ovc_values,
                    unparsed_start_bits: ctx.unparsed_start_bits,
                    in_scope_namespaces: ctx.in_scope_namespaces,
                    function_registry: ctx.function_registry,
                    layer_registry: ctx.layer_registry,
                },
            ) {
                Ok(bits) => {
                    return Ok(Some(DfdlValue::Long(bits_to_requested_units(
                        bits,
                        target.req_units,
                        unit_bits,
                        false,
                    ))));
                }
                Err(e) if e.is_suspension_retryable() || !ctx.is_parsing => return Err(e),
                Err(_) => {}
            }
        }
    }

    let props = ctx
        .schema
        .zip(target.term)
        .and_then(|(s, t)| s.cold_format_props(t.id));
    let needs_trunc_measure = target.fn_name == "valueLength"
        && elem.location.is_none()
        && target.term.is_some_and(|t| {
            props.is_some_and(|p| p.truncate_specified_length_string)
                && matches!(
                    t.framing.length_kind,
                    LengthKind::Explicit | LengthKind::Implicit
                )
        });
    let has_always_esc_block = props.is_some_and(|p| {
        p.escape_scheme.as_ref().is_some_and(|s| {
            s.escape_kind == EscapeKind::EscapeBlock
                && s.generate_escape_block == GenerateEscapeBlock::Always
        })
    });
    let target_has_ovc = target.term.is_some_and(|t| {
        t.analysis
            .local_effects
            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
    });

    if target.fn_name == "contentLength"
        || use_char_measure
        || needs_trunc_measure
        || target_has_ovc
        || has_always_esc_block
    {
        if let (Some(sch), Some(t), Some(props)) = (ctx.schema, target.term, props) {
            let is_hex_padded = t.simple_type() == Some(crate::infoset::DfdlSimpleType::HexBinary)
                && (props.facets.min_length.is_some() || props.facets.length.is_some());
            let should_measure = use_char_measure
                || needs_trunc_measure
                || t.analysis
                    .local_effects
                    .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
                || props.text_output_min_length > 0
                || t.framing.length_kind == LengthKind::Explicit
                || t.framing.length_kind == LengthKind::Prefixed
                || t.framing.length_kind == LengthKind::Implicit
                || props.text_pad_kind != TextPadKind::None
                || is_hex_padded
                || has_always_esc_block
                || matches!(elem.state, ElementState::Empty | ElementState::Nil);
            if should_measure {
                let meas_req = crate::kernel::unparser::measure::MeasurementRequest {
                    schema: sch,
                    doc: ctx.doc,
                    elem,
                    path: target.norm,
                    vmap: ctx.variable_map,
                    cache: ctx.content_length_cache,
                    include_element_unused: include_unused,
                    start_bit_offset: start_bit_off,
                    occurs_index: target_occurs_idx,
                    in_array_context: target_in_array,
                    ovc_values: ctx.ovc_values,
                    unparsed_start_bits: ctx.unparsed_start_bits,
                    in_scope_namespaces: ctx.in_scope_namespaces,
                    function_registry: ctx.function_registry,
                    layer_registry: ctx.layer_registry,
                };
                let meas_res = if use_char_measure {
                    crate::kernel::unparser::element::measure_element_content_chars_ex(&meas_req)
                        .map(|c| c as i64)
                } else {
                    crate::kernel::unparser::element::measure_element_content_bits_ex(&meas_req)
                        .map(|bits| bits_to_requested_units(bits, target.req_units, unit_bits, false))
                };
                match meas_res {
                    Ok(res_len) => return Ok(Some(DfdlValue::Long(res_len))),
                    Err(e) if e.is_suspension_retryable() || !ctx.is_parsing => return Err(e),
                    Err(_) => {}
                }
            }
        }
    }

    Ok(None)
}
