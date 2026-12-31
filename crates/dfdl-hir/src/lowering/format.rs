//! HIR-to-SIR lowering for format & property introspection plans.

use crate::ir::ResolvedProperties;
use alloc::boxed::Box;
use alloc::string::String;
use dfdl_sir::semantic::{
    BinaryFormatPlan, ExtendedFramingPlan, PrefixLengthExtras, PropertyIntrospectionPlan,
    StaticTextFormatExtras, StopValueAlt, StopValuePlan, TextFormatPlan,
};
use dfdl_sir::types::{
    LengthKind, OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind,
};

/// Lowers text-formatting fields from HIR `props`, returning `None` when all match defaults.
///
/// # Arguments
///
/// - `props`: Resolved HIR properties for a term, including optional `text_number_extras`,
///   `boolean`, and `ext` cold blocks.
///
/// # Returns
///
/// `Some(TextFormatPlan)` if at least one lowered field differs from `TextFormatPlan::default()`,
/// or `None` when the term relies exclusively on DFDL defaults.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text simple types)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text numbers)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Text booleans)
#[must_use]
pub fn text_format_plan_from_props(props: &ResolvedProperties) -> Option<TextFormatPlan> {
    // Borrow optional HIR extension blocks once to avoid repeated Option deref lookups.
    let extras = props.text_number_extras.as_deref();
    let boolean = props.boolean.as_deref();
    let text_bidi = props.ext.as_deref().and_then(|e| e.text_bidi.clone());
    let text_boolean_pad_character = boolean
        .and_then(|b| b.text_boolean_pad_character.as_deref())
        .map(Box::from);
    let text_standard_zero_rep = extras
        .and_then(|e| e.text_standard_zero_rep.as_deref())
        .map(Box::from);
    let text_boolean_true_rep = props.text_boolean_true_rep_str().map(Box::from);
    let text_boolean_false_rep = props.text_boolean_false_rep_str().map(Box::from);
    let static_extras = build_static_text_format_extras(
        props,
        RawTextFormatTokens {
            string_pad_raw: &props.text_pad_char,
            number_pad_raw: extras.and_then(|e| e.text_number_pad_character.as_deref()),
            boolean_pad_raw: boolean.and_then(|b| b.text_boolean_pad_character.as_deref()),
            zero_rep_raw: text_standard_zero_rep.as_deref(),
            bool_true_raw: text_boolean_true_rep.as_deref(),
            bool_false_raw: text_boolean_false_rep.as_deref(),
        },
    );
    // Construct the candidate plan, boxing heap-allocated pattern and literal fields.
    let plan = TextFormatPlan {
        text_pad_char: props.text_pad_char.clone(),
        text_string_justification: props.text_string_justification,
        text_number_rep: props.text_number_rep,
        text_number_check_policy: props.text_number_check_policy,
        text_number_justification: props.text_number_justification,
        text_standard_base: props.text_standard_base,
        decimal_signed: props.decimal_signed,
        text_number_pattern: extras
            .and_then(|e| e.text_number_pattern.as_deref())
            .map(Box::from),
        compiled_number_pattern: extras
            .and_then(|e| e.compiled_number_pattern.clone())
            .map(Box::new),
        text_standard_decimal_separator: String::from(props.text_standard_decimal_separator_str()),
        text_standard_decimal_separator_explicit: extras
            .is_some_and(|e| e.text_standard_decimal_separator_explicit),
        text_standard_grouping_separator: String::from(
            props.text_standard_grouping_separator_str(),
        ),
        text_standard_grouping_separator_explicit: extras
            .is_some_and(|e| e.text_standard_grouping_separator_explicit),
        text_standard_exponent_rep: props.text_standard_exponent_rep_str().map(Box::from),
        text_number_pad_character: extras
            .and_then(|e| e.text_number_pad_character.as_deref())
            .map(Box::from),
        text_standard_nan_rep: extras
            .and_then(|e| e.text_standard_nan_rep.as_deref())
            .map(Box::from),
        text_standard_infinity_rep: extras
            .and_then(|e| e.text_standard_infinity_rep.as_deref())
            .map(Box::from),
        text_standard_zero_rep,
        text_number_rounding_mode: props.text_number_rounding_mode(),
        text_number_rounding_explicit: props.text_number_rounding_explicit(),
        text_number_rounding_increment: extras
            .and_then(|e| e.text_number_rounding_increment.as_deref())
            .map(Box::from),
        text_zoned_sign_style: props.text_zoned_sign_style(),
        text_boolean_true_rep,
        text_boolean_false_rep,
        text_boolean_justification: props.text_boolean_justification(),
        text_boolean_pad_character,
        text_bidi,
        static_extras,
    };
    // Elide all-default plans so common terms do not allocate a pool slot.
    if plan == TextFormatPlan::default() {
        None
    } else {
        Some(plan)
    }
}

/// Lowers binary formatting fields from HIR `props`, returning `None` when all match defaults.
///
/// # Arguments
///
/// - `props`: Resolved HIR properties for a term.
///
/// # Returns
///
/// `Some(BinaryFormatPlan)` when at least one binary number or boolean property differs from
/// `BinaryFormatPlan::default()`, or `None` when all fields match defaults.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary numbers)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary floats)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary booleans)
#[must_use]
pub fn binary_format_plan_from_props(props: &ResolvedProperties) -> Option<BinaryFormatPlan> {
    // Preserve raw `{ expr }` text if `binaryFloatRep` is dynamically evaluated.
    let binary_float_rep_raw = props
        .binary_float_rep_prop()
        .and_then(|p| p.raw_expr())
        .map(String::from);
    let binary_packed_sign_codes = props.binary_packed_sign_codes().map(String::from);
    let packed_sign_nibbles = binary_packed_sign_codes
        .as_deref()
        .and_then(|s| {
            dfdl_core::util::parse_packed_sign_codes(Some(s))
                .ok()
                .flatten()
        })
        .map(|(p, n, u, z)| [p, n, u, z]);
    let plan = BinaryFormatPlan {
        binary_number_rep: props.binary_number_rep,
        binary_decimal_virtual_point: props.binary_decimal_virtual_point,
        decimal_signed: props.decimal_signed,
        binary_float_rep: props.binary_float_rep(),
        binary_float_rep_raw,
        binary_number_check_policy: props.binary_number_check_policy(),
        binary_packed_sign_codes,
        packed_sign_nibbles,
        binary_boolean_true_rep: props.binary_boolean_true_rep(),
        binary_boolean_false_rep: props.binary_boolean_false_rep(),
    };
    // Elide all-default plans so default terms consume no pool space.
    if plan == BinaryFormatPlan::default() {
        None
    } else {
        Some(plan)
    }
}

/// Compiles a raw `dfdl:occursStopValue` attribute string into an executable [`StopValuePlan`]
/// shared by both parser matching and unparser sentinel emission (`SIR-02`).
///
/// # Arguments
///
/// - `raw_stop`: Whitespace-separated `dfdl:occursStopValue` literal string.
/// - `simple_type`: Owning element's `DfdlSimpleType`, if simple and typed.
/// - `is_positive_integer`: `true` when the element carries `minExclusive="0"` (`xs:positiveInteger`).
///
/// # Returns
///
/// A [`StopValuePlan`] with pre-split, pre-decoded, and pre-coerced alternatives in order.
#[must_use]
pub fn compile_stop_value_plan(
    raw_stop: &str,
    simple_type: Option<dfdl_infoset::DfdlSimpleType>,
    is_positive_integer: bool,
) -> StopValuePlan {
    use dfdl_infoset::DfdlSimpleType;
    let alternatives = raw_stop
        .split_whitespace()
        .map(|tok| {
            let is_es = tok == "%ES;";
            let has_nl = !is_es && dfdl_sir::common::contains_unescaped_nl_entity(tok);
            let has_raw_byte = !is_es && dfdl_sir::common::delimiter_has_raw_byte_entity(tok);
            let decoded_text = if is_es {
                alloc::string::String::new()
            } else {
                dfdl_core::properties::decode_dfdl_character_entities(tok)
            };
            // Pre-parse typed values when no runtime `%NL;` expansion applies (`SIR-02`).
            // Keep `typed_value` populated even for `has_raw_byte` tokens so the parser can
            // compare decoded literals while the unparser checks `has_raw_byte` first.
            // Calendar `%ES;` stays `None` so parser matches `ElementState::Empty` directly
            // while unparser synthesizes an empty calendar placeholder.
            let typed_value = if has_nl {
                None
            } else {
                simple_type.and_then(|st| {
                    if is_es
                        && matches!(
                            st,
                            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
                        )
                    {
                        None
                    } else {
                        dfdl_sir::common::coercion::parse_typed_literal_token_with_positive(
                            &decoded_text,
                            st,
                            is_positive_integer,
                        )
                    }
                })
            };
            StopValueAlt {
                token: Box::from(tok),
                is_es,
                has_nl,
                has_raw_byte,
                decoded_text: decoded_text.into_boxed_str(),
                typed_value,
            }
        })
        .collect::<alloc::vec::Vec<_>>()
        .into_boxed_slice();
    let allows_empty_string = alternatives
        .iter()
        .any(|alt| alt.is_es || alt.decoded_text.is_empty());
    StopValuePlan {
        alternatives,
        allows_empty_string,
    }
}

/// Lowers rare runtime framing properties from a [`crate::ir::CompiledTerm`], compiling
/// `dfdl:occursStopValue` into a typed [`StopValuePlan`] using the element's simple type
/// and `xs:positiveInteger` constraint (`SIR-02`).
#[must_use]
pub fn extended_framing_plan_from_term(
    term: &crate::ir::CompiledTerm,
) -> Option<ExtendedFramingPlan> {
    let simple_type = match &term.kind {
        crate::ir::TermKind::Element(el) => match el.type_ir {
            crate::ir::CompiledType::Simple(st) => Some(st),
            crate::ir::CompiledType::Complex(_) => None,
        },
        _ => None,
    };
    let is_positive_integer = term.properties.facets.min_exclusive.as_deref() == Some("0");
    extended_framing_plan_from_props_typed(&term.properties, simple_type, is_positive_integer)
}

/// Lowers rare runtime framing properties from `props` with optional element typing for
/// `dfdl:occursStopValue` compilation, returning `None` when every field is default.
///
/// # Arguments
///
/// - `props`: Resolved HIR properties for a term.
/// - `simple_type`: Optional simple type for pre-coercing `occursStopValue` tokens.
/// - `is_positive_integer`: Whether `minExclusive="0"` applies to `occursStopValue` coercion.
///
/// # Returns
///
/// `Some(ExtendedFramingPlan)` if any rare framing field or non-AST IVC/OVC fallback is present,
/// or `None` when all fields equal `ExtendedFramingPlan::default()`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthPattern`)
/// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (`dfdl:prefixLengthType`)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursStopValue`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc` / `dfdl:outputValueCalc`)
#[must_use]
pub fn extended_framing_plan_from_props_typed(
    props: &ResolvedProperties,
    simple_type: Option<dfdl_infoset::DfdlSimpleType>,
    is_positive_integer: bool,
) -> Option<ExtendedFramingPlan> {
    let occurs_stop_value_plan = props.occurs_stop_value().map(|raw| {
        Box::new(compile_stop_value_plan(
            raw,
            simple_type,
            is_positive_integer,
        ))
    });

    let prefix_extras = props.prefix_length_type.as_deref().map(|desc| {
        let compiled_number_pattern = desc
            .text_number_pattern
            .as_deref()
            .map(dfdl_sir::common::CompiledNumberPattern::parse_lenient);
        let local_name = desc
            .name
            .rsplit_once(':')
            .map_or(desc.name.as_str(), |(_, local)| local);
        Box::new(PrefixLengthExtras {
            compiled_number_pattern,
            local_type_name: Box::from(local_name),
        })
    });

    let output_new_line_kind = if props
        .output_new_line_prop()
        .is_some_and(dfdl_sir::types::DfdlProp::is_expression)
    {
        None
    } else {
        props
            .output_new_line_str()
            .and_then(dfdl_sir::semantic::OutputNewLineKind::parse)
    };
    let plan = ExtendedFramingPlan {
        length_pattern: props.length_pattern().map(Box::from),
        length_pattern_regex: props.length_pattern_regex().cloned(),
        prefix_length_type: props.prefix_length_type.clone(),
        prefix_includes_prefix_length: props.prefix_includes_prefix_length,
        layer: props.layer().map(Box::from),
        output_new_line: props.output_new_line_str().map(Box::from),
        output_new_line_kind,
        occurs_stop_value_plan,
        prefix_extras,
    };
    // Elide all-default plans to keep the extended framing pool sparse.
    if plan == ExtendedFramingPlan::default() {
        None
    } else {
        Some(plan)
    }
}

/// Pre-encodes a single static pad character (or `%#rXX;` raw byte entity) for `props.encoding` (`Lot S3`).
pub(crate) fn preencode_pad_char(
    raw_pad: &str,
    props: &ResolvedProperties,
) -> Option<dfdl_sir::semantic::CompiledPadEncoding> {
    use dfdl_core::encoding::{
        encoding_char_bits, encoding_unit_bits, find_unmappable_char, strict_sub_byte_code,
        sub_byte_replacement_code, try_encode_text_string,
    };
    use dfdl_sir::semantic::{CompiledPadEncoding, DeferredExprError};

    if props.encoding_prop.is_expression() {
        return None;
    }
    let t = raw_pad.trim_start();
    if t.starts_with('{') && !t.starts_with("{{") {
        return None;
    }
    let enc = props.encoding;
    let strict_err = props.encoding_error_policy_error;
    // Sub-byte encoding path (matches `sub_byte_pad_code`).
    if let Some(cb) = encoding_char_bits(enc) {
        if let Some(rb) = dfdl_core::properties::parse_raw_byte_entity(raw_pad) {
            return Some(CompiledPadEncoding::SubByte(
                u64::from(rb) & (1u64 << cb).saturating_sub(1),
            ));
        }
        let decoded = dfdl_core::properties::decode_dfdl_character_entities(raw_pad);
        let pad_ch = decoded.chars().next().unwrap_or(' ');
        return match strict_sub_byte_code(pad_ch, enc) {
            Some(c) => Some(CompiledPadEncoding::SubByte(c)),
            // Leave unparse-time `UnmappableCharacterException` un-pre-encoded so runtime raises
            // `DFDLErrorKind::Unparse` rather than `DeferredExprError`'s `SchemaDefinition`.
            None if strict_err => None,
            None => Some(CompiledPadEncoding::SubByte(sub_byte_replacement_code(enc))),
        };
    }
    // Byte-aligned encoding path (matches `encode_pad_bytes_for_unparse`).
    if let Some(rb) = dfdl_core::properties::parse_raw_byte_entity(raw_pad) {
        if encoding_unit_bits(enc) > 8 {
            let err = dfdl_types::error::DFDLError::sde(
                dfdl_types::SdeKind::IncompatiblePropertyForType,
                &alloc::format!(
                    "Schema Definition Error: Raw byte pad character (%#r{:02X};) is not allowed for multi-byte encoding '{}'",
                    rb, enc
                ),
            );
            return Some(CompiledPadEncoding::DeferredError(Box::new(
                DeferredExprError::from_dfdl_error(
                    &err,
                    dfdl_types::SdeKind::IncompatiblePropertyForType,
                ),
            )));
        }
        return Some(CompiledPadEncoding::Bytes(
            alloc::vec![rb].into_boxed_slice(),
        ));
    }
    let decoded = dfdl_core::properties::decode_dfdl_character_entities(raw_pad);
    let pad_ch = decoded.chars().next().unwrap_or(' ');
    let mut buf = [0u8; 4];
    let ch_str = pad_ch.encode_utf8(&mut buf);
    if strict_err && find_unmappable_char(ch_str, enc).is_some() {
        // Leave unparse-time `UnmappableCharacterException` to the runtime unparser.
        return None;
    }
    try_encode_text_string(ch_str, enc)
        .ok()
        .map(|bytes| CompiledPadEncoding::Bytes(bytes.into_boxed_slice()))
}

/// Bundled raw text-format literal tokens fed into [`build_static_text_format_extras`].
struct RawTextFormatTokens<'a> {
    string_pad_raw: &'a str,
    number_pad_raw: Option<&'a str>,
    boolean_pad_raw: Option<&'a str>,
    zero_rep_raw: Option<&'a str>,
    bool_true_raw: Option<&'a str>,
    bool_false_raw: Option<&'a str>,
}

/// Precomputes static decoded pad chars, zero-rep token lists, boolean-rep token lists (`P4`),
/// and pre-encoded pad bytes for static encodings (`Lot S3`).
fn build_static_text_format_extras(
    props: &ResolvedProperties,
    tokens: RawTextFormatTokens<'_>,
) -> Option<Box<StaticTextFormatExtras>> {
    let RawTextFormatTokens {
        string_pad_raw,
        number_pad_raw,
        boolean_pad_raw,
        zero_rep_raw,
        bool_true_raw,
        bool_false_raw,
    } = tokens;
    let is_expr = |s: &str| {
        let t = s.trim_start();
        t.starts_with('{') && !t.starts_with("{{")
    };
    let decode_opt = |raw: &str| -> Option<Box<str>> {
        if raw.is_empty() || is_expr(raw) {
            None
        } else {
            Some(dfdl_core::properties::decode_dfdl_character_entities(raw).into_boxed_str())
        }
    };
    let decoded_string_pad_char = if string_pad_raw == " " {
        None
    } else {
        decode_opt(string_pad_raw)
    };
    let decoded_number_pad_char = number_pad_raw.and_then(decode_opt);
    let decoded_boolean_pad_char = boolean_pad_raw.and_then(decode_opt);

    let compiled_zero_reps = zero_rep_raw
        .filter(|s| !s.trim().is_empty() && !is_expr(s))
        .and_then(|raw| {
            let alts = dfdl_sir::common::split_delimiter_alternatives(raw);
            let mut out = alloc::vec::Vec::with_capacity(alts.len());
            for alt in &alts {
                let toks = dfdl_sir::common::parse_single_delim_tokens(alt).ok()?;
                out.push(toks.into_boxed_slice());
            }
            Some(out.into_boxed_slice())
        });

    let decode_bool_tokens = |raw_opt: Option<&str>| -> Option<Box<[Box<str>]>> {
        let raw = raw_opt.filter(|s| !s.is_empty() && !is_expr(s))?;
        let toks: alloc::vec::Vec<Box<str>> = raw
            .split_whitespace()
            .map(|t| dfdl_core::properties::decode_dfdl_character_entities(t).into_boxed_str())
            .filter(|s| !s.is_empty())
            .collect();
        (!toks.is_empty()).then(|| toks.into_boxed_slice())
    };
    let compiled_bool_true_tokens = decode_bool_tokens(bool_true_raw);
    let compiled_bool_false_tokens = decode_bool_tokens(bool_false_raw);

    // Preserve default-plan elision (`text_format_id == None`): ASCII space on UTF-8/ASCII-superset
    // encodings is handled directly by a zero-allocation `b" "` fast path at runtime.
    let string_pad_spec = (string_pad_raw != " " && !is_expr(string_pad_raw))
        .then(|| dfdl_sir::semantic::CompiledPadSpec::parse(string_pad_raw));
    let number_pad_spec = number_pad_raw
        .filter(|r| !r.is_empty() && !is_expr(r))
        .map(dfdl_sir::semantic::CompiledPadSpec::parse);
    let boolean_pad_spec = boolean_pad_raw
        .filter(|r| !r.is_empty() && !is_expr(r))
        .map(dfdl_sir::semantic::CompiledPadSpec::parse);
    let encoded_string_pad = if string_pad_raw == " "
        && dfdl_core::encoding::encoding_char_bits(props.encoding).is_none()
        && (props.encoding.is_utf8() || props.encoding.is_ascii_superset())
    {
        None
    } else {
        preencode_pad_char(string_pad_raw, props)
    };
    let encoded_number_pad = number_pad_raw.and_then(|r| preencode_pad_char(r, props));
    let encoded_boolean_pad = boolean_pad_raw.and_then(|r| preencode_pad_char(r, props));

    // Lot S5: Pre-validate static text number separator distinctness (only when explicitly
    // configured and non-dynamic so default-plan elision stays intact and lazy SDE is preserved).
    let tne_opt = props.text_number_extras.as_deref();
    let sep_explicit_any = tne_opt.is_some_and(|e| {
        e.text_standard_decimal_separator_explicit
            || e.text_standard_grouping_separator_explicit
            || e.text_standard_exponent_rep_prop.is_some()
    });
    let sep_any_expr = tne_opt.is_some_and(|e| {
        e.text_standard_decimal_separator_prop.is_expression()
            || e.text_standard_grouping_separator_prop.is_expression()
            || e.text_standard_exponent_rep_prop
                .as_ref()
                .is_some_and(|p| p.is_expression())
    });
    let (static_number_sep_validated, static_number_sep_error) = if sep_explicit_any
        && !sep_any_expr
        && props.text_number_rep == dfdl_sir::types::TextNumberRep::Standard
    {
        let dec = props.text_standard_decimal_separator_str();
        let grp = props.text_standard_grouping_separator_str();
        let exp = props.text_standard_exponent_rep_str();
        let zero_reps: alloc::vec::Vec<String> = zero_rep_raw
            .map(|r| {
                r.split_whitespace()
                    .map(dfdl_core::properties::decode_dfdl_character_entities)
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let res = dfdl_core::properties::validate_text_standard_distinctness(
            &dfdl_core::properties::TextStandardDistinctness {
                dec_sep: (!dec.is_empty()).then_some((
                    dec,
                    tne_opt.is_some_and(|e| e.text_standard_decimal_separator_explicit),
                )),
                grp_sep: (!grp.is_empty()).then_some((
                    grp,
                    tne_opt.is_some_and(|e| e.text_standard_grouping_separator_explicit),
                )),
                exp_rep: Some((exp.unwrap_or("E"), exp.is_some())),
                nan_rep: tne_opt.and_then(|e| e.text_standard_nan_rep.as_deref()),
                inf_rep: tne_opt.and_then(|e| e.text_standard_infinity_rep.as_deref()),
                zero_reps: &zero_reps,
                ignore_case: props.ignore_case,
            },
        );
        match res {
            Ok(()) => (true, None),
            Err(e) => (
                false,
                Some(Box::new(
                    dfdl_sir::semantic::DeferredExprError::from_dfdl_error(
                        &e,
                        dfdl_types::SdeKind::InvalidPropertyValue,
                    ),
                )),
            ),
        }
    } else {
        (false, None)
    };

    // Lot S5: Pre-validate static text boolean reps when both are present, static, and encoding is static.
    let (static_bool_rep_validated, static_bool_rep_error) =
        if let (Some(tr), Some(fr)) = (bool_true_raw, bool_false_raw) {
            if !is_expr(tr) && !is_expr(fr) && !props.encoding_prop.is_expression() {
                let eq_len = matches!(
                    props.length_kind,
                    LengthKind::Explicit | LengthKind::Implicit
                ) && (props.text_pad_kind == dfdl_sir::types::TextPadKind::None
                    || props.text_trim_kind == dfdl_sir::types::TextTrimKind::None);
                let res = dfdl_core::properties::entities::validate_and_decode_text_boolean_reps(
                    Some(tr),
                    Some(fr),
                    props.ignore_case,
                    eq_len,
                    props.length_units == dfdl_sir::types::LengthUnits::Characters,
                    &props.encoding,
                );
                match res {
                    Ok(_) => (true, None),
                    Err(e) => (
                        false,
                        Some(Box::new(
                            dfdl_sir::semantic::DeferredExprError::from_dfdl_error(
                                &e,
                                dfdl_types::SdeKind::InvalidPropertyValue,
                            ),
                        )),
                    ),
                }
            } else {
                (false, None)
            }
        } else {
            (false, None)
        };

    let extras = StaticTextFormatExtras {
        decoded_string_pad_char,
        decoded_number_pad_char,
        decoded_boolean_pad_char,
        compiled_zero_reps,
        compiled_bool_true_tokens,
        compiled_bool_false_tokens,
        string_pad_spec,
        number_pad_spec,
        boolean_pad_spec,
        encoded_string_pad,
        encoded_number_pad,
        encoded_boolean_pad,
        static_number_sep_validated,
        static_number_sep_error,
        static_bool_rep_validated,
        static_bool_rep_error,
    };
    if extras == StaticTextFormatExtras::default() {
        None
    } else {
        Some(Box::new(extras))
    }
}

/// Lowers cold `dfdl:property()` introspection fields from `term`, omitting fields already
/// stored on canonical owning plans (`SequencePlan`, `ChoicePlan`, `OccurrencePlan`, and
/// `StaticDelimId`) and returning `None` when every field matches its DFDL default.
///
/// # Arguments
///
/// - `term`: Compiled HIR term (`CompiledTerm`) whose resolved properties and `TermKind`
///   determine which introspection fields must be retained.
///
/// # Returns
///
/// `Some(PropertyIntrospectionPlan)` when any non-redundant reflection field differs from
/// `PropertyIntrospectionPlan::default()`, or `None` when all fields match defaults.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:property` introspection)
#[must_use]
pub fn property_introspection_plan_from_term(
    term: &crate::ir::CompiledTerm,
) -> Option<PropertyIntrospectionPlan> {
    // Classify term kind to avoid duplicating properties already owned by specialized SIR plans.
    let props = &term.properties;
    let is_elem = matches!(term.kind, crate::ir::TermKind::Element(_));
    let is_seq = matches!(term.kind, crate::ir::TermKind::Sequence(_));
    let is_choice = matches!(term.kind, crate::ir::TermKind::Choice(_));

    let ext = props.ext.as_deref();
    // Retain `dfdl:length` raw text only for dynamic expressions; constants live in `FramingPlan`.
    let length_raw = match props.length_prop.as_ref() {
        Some(crate::ir::DfdlProp::Expression(e)) => Some(e.raw.as_str().into()),
        _ => None,
    };
    // Elements store constant `occursCount` on `OccurrencePlan`; non-elements retain it here.
    let (occurs_count_constant, occurs_count_raw) = match props.occurs_count_prop.as_ref() {
        Some(crate::ir::DfdlProp::Constant(n)) if !is_elem => (Some(*n), None),
        Some(crate::ir::DfdlProp::Expression(e)) => (None, Some(e.raw.as_str().into())),
        _ => (None, None),
    };
    // Extract raw `{ expr }` text for dynamic delimiters (static delimiters use `StaticDelimId`).
    let dyn_delim_raw = |prop: Option<&crate::ir::DfdlProp<String>>| -> Option<Box<str>> {
        match prop {
            Some(crate::ir::DfdlProp::Expression(e)) => Some(e.raw.as_str().into()),
            _ => None,
        }
    };

    // Collect authored raw `{ expr }` text for dynamic properties whose runtime pools may be
    // constant-folded/promoted by Lot S1 so `dfdl:property()` preserves exact schema text.
    let mut dyn_raw_vec = alloc::vec::Vec::new();
    let mut push_dyn_raw = |key: dfdl_sir::semantic::DynamicPropertyKey, raw: Option<&str>| {
        if let Some(r) = raw {
            if r.trim_start().starts_with('{') {
                dyn_raw_vec.push((key, Box::from(r)));
            }
        }
    };
    push_dyn_raw(
        dfdl_sir::semantic::DynamicPropertyKey::BinaryFloatRep,
        props.binary_float_rep_prop().and_then(|p| p.raw_expr()),
    );
    push_dyn_raw(
        dfdl_sir::semantic::DynamicPropertyKey::OutputNewLine,
        ext.and_then(|e| e.output_new_line_prop.as_ref())
            .and_then(|p| p.raw_expr()),
    );
    if let Some(bp) = props.boolean.as_deref() {
        push_dyn_raw(
            dfdl_sir::semantic::DynamicPropertyKey::TextBooleanTrueRep,
            bp.text_boolean_true_rep_prop
                .as_ref()
                .and_then(|p| p.raw_expr()),
        );
        push_dyn_raw(
            dfdl_sir::semantic::DynamicPropertyKey::TextBooleanFalseRep,
            bp.text_boolean_false_rep_prop
                .as_ref()
                .and_then(|p| p.raw_expr()),
        );
    }
    if let Some(tne) = props.text_number_extras.as_deref() {
        push_dyn_raw(
            dfdl_sir::semantic::DynamicPropertyKey::TextStandardDecimalSeparator,
            tne.text_standard_decimal_separator_prop.raw_expr(),
        );
        push_dyn_raw(
            dfdl_sir::semantic::DynamicPropertyKey::TextStandardGroupingSeparator,
            tne.text_standard_grouping_separator_prop.raw_expr(),
        );
        push_dyn_raw(
            dfdl_sir::semantic::DynamicPropertyKey::TextStandardExponentRep,
            tne.text_standard_exponent_rep_prop
                .as_ref()
                .and_then(|p| p.raw_expr()),
        );
    }
    if let Some(cal) = props.calendar.as_deref() {
        push_dyn_raw(
            dfdl_sir::semantic::DynamicPropertyKey::CalendarLanguage,
            cal.calendar_language_prop
                .as_ref()
                .and_then(|p| p.raw_expr()),
        );
        push_dyn_raw(
            dfdl_sir::semantic::DynamicPropertyKey::CalendarTimeZone,
            cal.calendar_time_zone_prop
                .as_ref()
                .and_then(|p| p.raw_expr()),
        );
    }
    if let Some(es) = props.escape_scheme.as_deref() {
        if es.escape_character_ast.is_some() {
            push_dyn_raw(
                dfdl_sir::semantic::DynamicPropertyKey::EscapeCharacter,
                es.escape_character.as_deref(),
            );
        }
        if es.escape_escape_character_ast.is_some() {
            push_dyn_raw(
                dfdl_sir::semantic::DynamicPropertyKey::EscapeEscapeCharacter,
                es.escape_escape_character.as_deref(),
            );
        }
    }
    let dyn_prop_raw = (!dyn_raw_vec.is_empty()).then(|| dyn_raw_vec.into_boxed_slice());

    // Populate cold reflection fields, resetting fields owned by `NilPlan`, `SequencePlan`,
    // `ChoicePlan`, or `OccurrencePlan` back to defaults on their respective owner term kinds.
    let plan = PropertyIntrospectionPlan {
        alignment: props.alignment,
        alignment_units: props.alignment_units,
        alignment_is_implicit: props.is_alignment_implicit(),
        leading_skip: props.leading_skip,
        trailing_skip: props.trailing_skip,
        encoding_error_policy_defined: props.encoding_error_policy_defined,
        defined_properties: props.defined_properties,
        byte_order_raw: props.byte_order_expr_str().map(Box::from),
        encoding_raw: props.encoding_prop.raw_expr().map(Box::from),
        fill_byte_raw: props.fill_byte_raw().map(Box::from),
        initiator_dyn_raw: dyn_delim_raw(props.initiator_prop.as_ref()),
        terminator_dyn_raw: dyn_delim_raw(props.terminator_prop.as_ref()),
        separator_dyn_raw: dyn_delim_raw(props.separator_prop.as_ref()),
        length_raw,
        hidden_group_ref: props.hidden_group_ref().map(Box::from),
        escape_scheme_ref: ext
            .and_then(|e| e.escape_scheme_ref.as_deref())
            .map(Box::from),
        choice_dispatch_key: props.choice_dispatch_key.as_deref().map(Box::from),
        choice_branch_key: props.choice_branch_key.as_deref().map(Box::from),
        occurs_count_raw,
        input_value_calc_raw: props.input_value_calc_str().map(Box::from),
        input_value_calc_is_expr: props
            .input_value_calc_prop
            .as_ref()
            .is_some_and(|p| p.expr_ast().is_some()),
        output_value_calc_raw: props.output_value_calc_str().map(Box::from),
        output_value_calc_is_expr: props
            .output_value_calc_prop
            .as_ref()
            .is_some_and(|p| p.expr_ast().is_some()),
        use_nil_for_default: if is_elem {
            false
        } else {
            props.use_nil_for_default()
        },
        sequence_kind: if is_seq {
            SequenceKind::default()
        } else {
            props.sequence_kind
        },
        separator_position: if is_seq {
            SeparatorPosition::default()
        } else {
            props.separator_position
        },
        separator_suppression_policy: if is_seq {
            SeparatorSuppressionPolicy::default()
        } else {
            props.separator_suppression_policy
        },
        initiated_content: if is_seq || is_choice {
            false
        } else {
            props.initiated_content
        },
        choice_length_kind: if is_choice {
            LengthKind::Implicit
        } else {
            props.choice_length_kind
        },
        choice_length: if is_choice { None } else { props.choice_length },
        nil_value_raw: props.nil_value_str().map(Box::from),
        occurs_stop_value_raw: props.occurs_stop_value().map(Box::from),
        occurs_count_kind: if is_elem {
            OccursCountKind::default()
        } else {
            props.occurs_count_kind
        },
        occurs_count_constant,
        dyn_prop_raw,
    };
    // Elide all-default introspection plans so standard terms occupy no cold pool slot.
    if plan == PropertyIntrospectionPlan::default() {
        None
    } else {
        Some(plan)
    }
}
