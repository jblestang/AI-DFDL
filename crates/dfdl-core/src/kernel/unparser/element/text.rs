//! Text representation and sub-byte packed text unparsing methods.
//!
//! Normative reference: [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160), [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163), [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165), [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171), [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::UnparserEngine;
use super::validation::validate_text_number_rounding_sir;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlValue;
use crate::kernel::shared::framing::check_raw_byte_pad_encoding;
use crate::schema::semantic::{CalendarPlan, ExprOrigin, SemanticSchema, SemanticTerm, TextFormatPlan};
use crate::schema::types::{
    LengthKind, LengthUnits, TextJustification, TextNumberCheckPolicy, TextNumberRep,
    TextPadKind, TextTrimKind, Utf16Width,
};

impl<'a> UnparserEngine<'a> {
    pub(crate) fn unparse_text_value_for_type_with_trunc(
        &mut self,
        val: &DfdlValue,
        term: &SemanticTerm,
        simple_type: Option<crate::infoset::DfdlSimpleType>,
        allow_truncate: bool,
    ) -> DFDLResult<()> {
        let tf_opt = term.text_format(self.schema);
        let cal_opt = term.calendar_plan(self.schema);
        let text_standard_base = tf_opt.map_or(10, |t| t.text_standard_base);
        let text_number_rep = tf_opt.map_or(TextNumberRep::Standard, |t| t.text_number_rep);
        let eff_len_kind = self.eff_length_kind(term);

        let mut s: alloc::borrow::Cow<'_, str> = match val {
            DfdlValue::String(ref s_val)
                if !(text_standard_base != 10
                    && text_number_rep != TextNumberRep::Zoned
                    && simple_type.is_some_and(|st| {
                        st.is_numeric()
                            && !matches!(
                                st,
                                crate::infoset::DfdlSimpleType::Float
                                    | crate::infoset::DfdlSimpleType::Double
                                    | crate::infoset::DfdlSimpleType::Decimal
                            )
                    })) =>
            {
                alloc::borrow::Cow::Borrowed(s_val.as_str())
            }
            DfdlValue::Boolean(b) => {
                let static_true = tf_opt.and_then(|t| t.text_boolean_true_rep.as_deref());
                let static_false = tf_opt.and_then(|t| t.text_boolean_false_rep.as_deref());
                let true_raw = self
                    .eval_sir_string_prop_opt(term, "textBooleanTrueRep", static_true)?
                    .map(alloc::borrow::Cow::into_owned);
                let false_raw = self
                    .eval_sir_string_prop_opt(term, "textBooleanFalseRep", static_false)?
                    .map(alloc::borrow::Cow::into_owned);
                let enc = self.eff_encoding(term);
                let (true_tokens, false_tokens) =
                    crate::expr::properties::entities::validate_and_decode_text_boolean_reps(
                        true_raw.as_deref(),
                        false_raw.as_deref(),
                        term.framing.ignore_case,
                        crate::expr::properties::entities::text_boolean_requires_equal_length_from_framing(
                            &term.framing,
                        ),
                        term.framing.length_units == LengthUnits::Characters,
                        &enc,
                    )?;
                let chosen = if *b {
                    true_tokens.into_iter().next().unwrap_or_default()
                } else {
                    false_tokens.into_iter().next().unwrap_or_default()
                };
                alloc::borrow::Cow::Owned(chosen)
            }
            DfdlValue::Float(_) | DfdlValue::Double(_)
                if text_standard_base != 10
                    && text_number_rep != TextNumberRep::Zoned =>
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: dfdl:textStandardBase=\"{}\" is not allowed for floating-point values",
                        text_standard_base
                    ),
                ));
            }
            DfdlValue::Decimal(_)
            | DfdlValue::String(_)
            | DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::Short(_)
            | DfdlValue::Byte(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedLong(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedByte(_)
                if text_standard_base != 10
                    && text_number_rep != TextNumberRep::Zoned
                    && (!matches!(val, DfdlValue::String(_))
                        || simple_type.is_some_and(|st| {
                            st.is_numeric()
                                && !matches!(
                                    st,
                                    crate::infoset::DfdlSimpleType::Float
                                        | crate::infoset::DfdlSimpleType::Double
                                        | crate::infoset::DfdlSimpleType::Decimal
                                )
                        })) =>
            {
                if let Some(n) = val.as_i128() {
                    if n < 0 {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Unable to unparse negative value {} when textStandardBase=\"{}\"",
                                n,
                                text_standard_base
                            ),
                        ));
                    }
                    match text_standard_base {
                        2 => alloc::borrow::Cow::Owned(alloc::format!("{:b}", n)),
                        8 => alloc::borrow::Cow::Owned(alloc::format!("{:o}", n)),
                        16 => alloc::borrow::Cow::Owned(alloc::format!("{:x}", n)),
                        _ => alloc::borrow::Cow::Owned(alloc::string::ToString::to_string(val)),
                    }
                } else if let DfdlValue::Decimal(dec_str) | DfdlValue::String(dec_str) = val {
                    let trimmed = dec_str.trim();
                    let unsigned = if let Some(neg_body) = trimmed.strip_prefix('-') {
                        let (ni, nf) = neg_body.split_once('.').unwrap_or((neg_body, ""));
                        if ni.is_empty()
                            || !ni.bytes().all(|b| b == b'0')
                            || !nf.bytes().all(|b| b == b'0')
                        {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Unable to unparse negative value {} when textStandardBase=\"{}\"",
                                    trimmed,
                                    text_standard_base
                                ),
                            ));
                        }
                        neg_body
                    } else {
                        trimmed.strip_prefix('+').unwrap_or(trimmed)
                    };
                    let int_digits = if let Some((i, f)) = unsigned.split_once('.') {
                        if !f.bytes().all(|b| b == b'0') {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: dfdl:textStandardBase=\"{}\" cannot unparse fractional value {}",
                                    text_standard_base, dec_str
                                ),
                            ));
                        }
                        i
                    } else {
                        unsigned
                    };
                    if int_digits.is_empty() || !int_digits.bytes().all(|b| b.is_ascii_digit()) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Value {} is not a valid integer for textStandardBase=\"{}\"",
                                dec_str, text_standard_base
                            ),
                        ));
                    }
                    alloc::borrow::Cow::Owned(convert_big_dec_to_radix(int_digits, text_standard_base))
                } else {
                    alloc::borrow::Cow::Owned(alloc::string::ToString::to_string(val))
                }
            }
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
            | DfdlValue::UnsignedByte(_) => {
                let zero_rep_opt = if text_number_rep != TextNumberRep::Zoned
                    && crate::kernel::shared::numbers::is_numeric_zero(val)
                {
                    let zero_tok_opt = if let Some(first) = tf_opt
                        .and_then(|t| t.text_standard_zero_rep.as_deref())
                        .and_then(|raw_zero| raw_zero.split_whitespace().next())
                        .filter(|s| !s.is_empty())
                    {
                        let nl = self.resolve_output_new_line(term)?;
                        Some(
                            super::super::framing::decode_unparse_delimiter(first, &nl)
                                .into_owned(),
                        )
                    } else {
                        None
                    };
                    zero_tok_opt
                } else {
                    None
                };
                if let Some(z) = zero_rep_opt {
                    alloc::borrow::Cow::Owned(z)
                } else if text_number_rep == TextNumberRep::Zoned {
                    let eff_st = simple_type.unwrap_or_else(|| val.simple_type());
                    if matches!(
                        eff_st,
                        crate::infoset::DfdlSimpleType::Float | crate::infoset::DfdlSimpleType::Double
                    ) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: textNumberRep=\"zoned\" is not allowed for {:?}",
                                eff_st
                            ),
                        ));
                    }
                    let decimal_signed = tf_opt.is_none_or(|t| t.decimal_signed);
                    let eff_signed = crate::util::effective_binary_signed(eff_st, decimal_signed);
                    let eff_enc = self.eff_encoding(term);
                    let zoned_style = tf_opt
                        .map(|t| t.text_zoned_sign_style)
                        .unwrap_or_default();
                    let check_policy = tf_opt
                        .map_or(TextNumberCheckPolicy::Lax, |t| t.text_number_check_policy);
                    let num_pat_opt = tf_opt.and_then(|t| t.text_number_pattern.as_deref());
                    let compiled_pat_opt = tf_opt.and_then(|t| t.compiled_number_pattern.as_deref());
                    crate::kernel::shared::numbers::validate_zoned_encoding(
                        &eff_enc,
                        zoned_style,
                    )?;
                    if !eff_signed && check_policy == TextNumberCheckPolicy::Lax {
                        if let Some(pat) = num_pat_opt {
                            if !pat.starts_with('+') && !pat.ends_with('+') {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::SchemaDefinition,
                                    "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for unsigned numbers with textNumberRep='zoned' when textNumberCheckPolicy='lax'",
                                ));
                            }
                        }
                    }
                    let is_ebcdic = eff_enc == crate::encoding::EncodingKind::Ebcdic;
                    alloc::borrow::Cow::Owned(
                        crate::kernel::shared::numbers::encode_zoned_number_with_compiled(
                            val,
                            compiled_pat_opt,
                            num_pat_opt,
                            zoned_style,
                            is_ebcdic,
                            eff_signed,
                            crate::kernel::shared::rounding::NumberRounding::from_text_format(tf_opt),
                        )?,
                    )
                } else if let Some(special_str) = match val {
                    DfdlValue::Float(f) if f.is_nan() => Some(alloc::string::String::from(
                        tf_opt
                            .and_then(|t| t.text_standard_nan_rep.as_deref())
                            .unwrap_or("NaN"),
                    )),
                    DfdlValue::Double(d) if d.is_nan() => Some(alloc::string::String::from(
                        tf_opt
                            .and_then(|t| t.text_standard_nan_rep.as_deref())
                            .unwrap_or("NaN"),
                    )),
                    DfdlValue::Float(f) if f.is_infinite() => {
                        let rep = tf_opt
                            .and_then(|t| t.text_standard_infinity_rep.as_deref())
                            .unwrap_or("Inf");
                        Some(format_infinity_with_pattern_affixes(
                            rep,
                            f.is_sign_negative(),
                            tf_opt.and_then(|t| t.text_number_pattern.as_deref()),
                            tf_opt.and_then(|t| t.compiled_number_pattern.as_deref()),
                        ))
                    }
                    DfdlValue::Double(d) if d.is_infinite() => {
                        let rep = tf_opt
                            .and_then(|t| t.text_standard_infinity_rep.as_deref())
                            .unwrap_or("Inf");
                        Some(format_infinity_with_pattern_affixes(
                            rep,
                            d.is_sign_negative(),
                            tf_opt.and_then(|t| t.text_number_pattern.as_deref()),
                            tf_opt.and_then(|t| t.compiled_number_pattern.as_deref()),
                        ))
                    }
                    _ => None,
                } {
                    alloc::borrow::Cow::Owned(special_str)
                } else {
                    let dec_is_dyn = self
                        .schema
                        .term_expr_ast(term.id, ExprOrigin::DynamicProperty("textStandardDecimalSeparator"))
                        .is_some();
                    let grp_is_dyn = self
                        .schema
                        .term_expr_ast(term.id, ExprOrigin::DynamicProperty("textStandardGroupingSeparator"))
                        .is_some();
                    let exp_is_dyn = self
                        .schema
                        .term_expr_ast(term.id, ExprOrigin::DynamicProperty("textStandardExponentRep"))
                        .is_some();

                    let dec = if dec_is_dyn {
                        let raw = self
                            .eval_sir_string_prop_opt(term, "textStandardDecimalSeparator", None)?
                            .map(alloc::borrow::Cow::into_owned)
                            .unwrap_or_default();
                        crate::expr::properties::entities::decode_and_validate_runtime_number_prop(
                            "textStandardDecimalSeparator",
                            &raw,
                            true,
                        )?
                    } else {
                        String::from(
                            tf_opt.map_or(".", |t| t.text_standard_decimal_separator.as_str()),
                        )
                    };
                    let grp = if grp_is_dyn {
                        let raw = self
                            .eval_sir_string_prop_opt(term, "textStandardGroupingSeparator", None)?
                            .map(alloc::borrow::Cow::into_owned)
                            .unwrap_or_default();
                        crate::expr::properties::entities::decode_and_validate_runtime_number_prop(
                            "textStandardGroupingSeparator",
                            &raw,
                            true,
                        )?
                    } else {
                        String::from(
                            tf_opt.map_or(",", |t| t.text_standard_grouping_separator.as_str()),
                        )
                    };
                    let exp = if exp_is_dyn {
                        let raw = self
                            .eval_sir_string_prop_opt(term, "textStandardExponentRep", None)?
                            .map(alloc::borrow::Cow::into_owned)
                            .unwrap_or_default();
                        Some(
                            crate::expr::properties::entities::decode_and_validate_runtime_number_prop(
                                "textStandardExponentRep",
                                &raw,
                                false,
                            )?,
                        )
                    } else {
                        tf_opt
                            .and_then(|t| t.text_standard_exponent_rep.as_deref())
                            .map(String::from)
                    };
                    crate::expr::properties::resolution::number_text::validate_runtime_text_standard_distinctness_for_term(
                        self.schema,
                        term,
                        (!dec.is_empty()).then_some((
                            dec.as_str(),
                            tf_opt.is_some_and(|t| t.text_standard_decimal_separator_explicit),
                        )),
                        (!grp.is_empty()).then_some((
                            grp.as_str(),
                            tf_opt.is_some_and(|t| t.text_standard_grouping_separator_explicit),
                        )),
                        exp.as_deref(),
                    )?;
                    let dec_first = crate::kernel::shared::numbers::first_decimal_sep(&dec);
                    alloc::borrow::Cow::Owned(crate::kernel::shared::numbers::format_text_number_with_compiled(
                        val,
                        tf_opt.and_then(|t| t.text_number_pattern.as_deref()),
                        tf_opt.and_then(|t| t.compiled_number_pattern.as_deref()),
                        &dec_first,
                        &grp,
                        exp.as_deref(),
                        crate::kernel::shared::rounding::NumberRounding::from_text_format(tf_opt),
                    ))
                }
            }
            DfdlValue::DateTime(s_val) | DfdlValue::Date(s_val) | DfdlValue::Time(s_val) => {
                if cal_opt.is_some_and(|c| {
                    c.pattern_kind_explicit && c.pattern_raw.as_deref().is_none_or(str::is_empty)
                }) {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:calendarPattern must be specified when calendarPatternKind is 'explicit'",
                    ));
                }
                if let Some(pat) = cal_opt.and_then(|c| c.pattern_raw.as_deref()).filter(|p| !p.is_empty()) {
                    let lang = match self
                        .eval_sir_string_prop_opt(
                            term,
                            "calendarLanguage",
                            cal_opt.and_then(|c| c.language.as_deref()),
                        )?
                        .map(alloc::borrow::Cow::into_owned)
                    {
                        Some(s) => {
                            crate::kernel::shared::calendar::validate_calendar_language_syntax(&s)?;
                            Some(s)
                        }
                        None => None,
                    };
                    let tz_owned = self
                        .eval_sir_string_prop_opt(
                            term,
                            "calendarTimeZone",
                            cal_opt.and_then(|c| c.time_zone_raw.as_deref()),
                        )?
                        .map(alloc::borrow::Cow::into_owned);
                    let tz_ref = tz_owned.as_deref();
                    alloc::borrow::Cow::Owned(crate::kernel::shared::calendar::format_calendar_with_compiled_opts(
                        s_val,
                        pat,
                        cal_opt.and_then(|c| c.compiled_pattern.as_ref()),
                        lang.as_deref(),
                        tz_ref,
                        cal_opt.map(|c| c.first_day_of_week).unwrap_or_default(),
                        cal_opt.map_or(1, |c| c.days_in_first_week),
                        cal_opt.is_none_or(|c| c.observe_dst),
                    )?)
                } else {
                    alloc::borrow::Cow::Owned(implicit_calendar_string(s_val, val, cal_opt)?)
                }
            }
            _ => alloc::borrow::Cow::Owned(alloc::string::ToString::to_string(val)),
        };
        let eff_encoding = self.eff_encoding(term);
        if let crate::encoding::EncodingKind::Custom(ref name) = eff_encoding {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Unsupported encoding: {}. Supported encodings: US-ASCII, ASCII, ISO-8859-1, UTF-8, UTF-16BE, UTF-16LE, UTF-32BE, UTF-32LE, X-DFDL-BITS",
                    name
                ),
            ));
        }
        validate_text_number_rounding_sir(self.schema, term, val)?;

        let sub_byte_cb = self.eff_encoding_char_bits(term);
        if allow_truncate {
            if let Some(pre_trunc) = self.truncate_specified_string_before_encode(
                &s,
                val,
                term,
                &eff_encoding,
                sub_byte_cb,
            )? {
                s = alloc::borrow::Cow::Owned(pre_trunc);
            } else if matches!(val, DfdlValue::String(_)) {
                if let Some(scheme) = term.escape_scheme(self.schema) {
                    let use_active_delims = eff_len_kind == LengthKind::Delimited;
                    s = alloc::borrow::Cow::Owned(self.apply_escape_scheme_with_delims(
                        &s,
                        scheme,
                        use_active_delims,
                        Some(&eff_encoding),
                    )?);
                }
            }
        } else if matches!(val, DfdlValue::String(_)) {
            if let Some(scheme) = term.escape_scheme(self.schema) {
                let use_active_delims = eff_len_kind == LengthKind::Delimited;
                s = alloc::borrow::Cow::Owned(self.apply_escape_scheme_with_delims(
                    &s,
                    scheme,
                    use_active_delims,
                    Some(&eff_encoding),
                )?);
            }
        }

        if let Some(cb) = sub_byte_cb {
            return self.unparse_sub_byte_text(&s, val, term, cb, allow_truncate);
        }

        // DFDL §11.2 / T2-P0-2: Validate unmappable characters after escape scheme expansion.
        check_unmappable_text(&s, &eff_encoding, term.framing.encoding_error_policy_error)?;

        self.write_padded_text_with_trunc(s, val, term, true, allow_truncate)
    }

    /// Writes `s` with DFDL text padding, optional truncation control (`allow_truncate = false` for nils), and target encoding.
    pub(crate) fn write_padded_text_with_trunc(
        &mut self,
        mut s: alloc::borrow::Cow<'_, str>,
        val: &DfdlValue,
        term: &SemanticTerm,
        emit_facet_warnings: bool,
        allow_truncate: bool,
    ) -> DFDLResult<()> {
        let eff_encoding = self.eff_encoding(term);
        if let Some(cb) = self.eff_encoding_char_bits(term) {
            return self.unparse_sub_byte_text(&s, val, term, cb, allow_truncate);
        }
        // DFDL §12.1.4: Align to Mandatory Text Alignment boundary before emitting text content.
        self.align_for_delimiter(term)?;

        let eff_len_kind = self.eff_length_kind(term);
        let eff_pad_kind = self.eff_text_pad_kind(term);
        let tf_opt = term.text_format(self.schema);
        let cal_opt = term.calendar_plan(self.schema);
        let enc_err_policy = term.framing.encoding_error_policy_error;

        let has_min_len = eff_pad_kind == TextPadKind::PadChar
            && match val {
                DfdlValue::String(_) | DfdlValue::HexBinary(_) => self
                    .eff_facets_min_length(term)
                    .or_else(|| self.eff_facets_length(term))
                    .is_some_and(|n| n > 0),
                _ => term.framing.text_output_min_length > 0,
            };
        if eff_len_kind == LengthKind::Delimited
            && !has_min_len
            && (eff_encoding == crate::encoding::EncodingKind::Utf8
                || (s.is_ascii()
                    && matches!(
                        eff_encoding,
                        crate::encoding::EncodingKind::Ascii
                            | crate::encoding::EncodingKind::Iso8859_1
                            | crate::encoding::EncodingKind::Cp1252
                    )))
        {
            return self.writer.write_bytes(s.as_bytes());
        }

        let pad_str = pad_char_for_value(self.schema, term, val);
        let pad_raw_byte = crate::expr::properties::parse_raw_byte_entity(pad_str);
        let pad_ch = if pad_raw_byte.is_some() {
            '\0'
        } else {
            pad_str.chars().next().unwrap_or(' ')
        };
        let mut pad_char_buf = [0u8; 4];
        let pad_char_str = pad_ch.encode_utf8(&mut pad_char_buf);

        let is_chars = term.framing.length_units == LengthUnits::Characters;
        let justification = TextFormatPlan::text_justification_for_value(tf_opt, cal_opt, val);
        let utf16_width = term.framing.utf16_width;
        let pad_head = term.framing.text_trim_kind == TextTrimKind::Head;

        // DFDL §13.2.1: textOutputMinLength applies ONLY to numbers/booleans/calendars;
        // xs:string / xs:hexBinary use xs:minLength / xs:length facets.
        let min_unparse_len = match val {
            DfdlValue::String(_) | DfdlValue::HexBinary(_) => self
                .eff_facets_min_length(term)
                .or_else(|| self.eff_facets_length(term))
                .unwrap_or(0),
            _ => term.framing.text_output_min_length,
        };
        if matches!(
            eff_len_kind,
            LengthKind::Delimited
                | LengthKind::Prefixed
                | LengthKind::Pattern
                | LengthKind::EndOfParent
        ) && eff_pad_kind == TextPadKind::PadChar
            && min_unparse_len > 0
        {
            let text_output_min_len_in_chars = !matches!(val, DfdlValue::HexBinary(_))
                && matches!(
                    eff_len_kind,
                    LengthKind::Delimited | LengthKind::Pattern | LengthKind::EndOfParent
                );
            let target_len = min_unparse_len;
            if is_chars || text_output_min_len_in_chars {
                let char_count = dfdl_char_count(&s, &eff_encoding, utf16_width);
                if char_count < target_len {
                    let pad_count = target_len.saturating_sub(char_count);
                    if let Some(rb) = pad_raw_byte {
                        check_raw_byte_pad_encoding(rb, &eff_encoding)?;
                        let encoded = crate::encoding::encode_text_string(&s, &eff_encoding);
                        let padded_bytes = self.build_justified_bytes(
                            &encoded,
                            &[rb],
                            pad_count,
                            justification,
                            pad_head,
                            term,
                        )?;
                        self.writer.write_bytes(&padded_bytes)?;
                        return Ok(());
                    }
                    check_unmappable_text(
                        pad_char_str,
                        &eff_encoding,
                        enc_err_policy,
                    )?;
                    let mut padded =
                        String::with_capacity(s.len().saturating_add(pad_count.saturating_mul(4)));
                    append_justified_chars(&mut padded, &s, pad_ch, pad_count, justification, pad_head);
                    s = alloc::borrow::Cow::Owned(padded);
                }
            } else {
                let encoded = crate::encoding::encode_text_string(&s, &eff_encoding);
                let target_bytes = match term.framing.length_units {
                    LengthUnits::Bits => target_len.div_ceil(8),
                    _ => target_len,
                };
                if encoded.len() < target_bytes {
                    let pad_bytes = encode_pad_bytes_for_unparse(
                        pad_str,
                        &eff_encoding,
                        enc_err_policy,
                    )?;
                    let pad_len = target_bytes.saturating_sub(encoded.len());
                    let padded_bytes = self.build_justified_bytes(
                        &encoded,
                        &pad_bytes,
                        pad_len,
                        justification,
                        pad_head,
                        term,
                    )?;
                    self.writer.write_bytes(&padded_bytes)?;
                    return Ok(());
                }
            }
        }

        if eff_len_kind == LengthKind::Explicit
            || (eff_len_kind == LengthKind::Implicit && matches!(val, DfdlValue::String(_)))
        {
            let resolved_len = if eff_len_kind == LengthKind::Explicit {
                self.resolve_explicit_length(term)?
            } else {
                Some(term.implicit_string_length().ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: xs:string with dfdl:lengthKind='implicit' requires xs:length or xs:maxLength facet (DFDL-12-054R)",
                    )
                })?)
            };
            if let Some(target_len) = resolved_len {
                let eff_len = match term.framing.length_units {
                    LengthUnits::Bits => target_len.checked_div(8).unwrap_or(0),
                    _ => target_len,
                };
                if emit_facet_warnings && eff_len_kind == LengthKind::Explicit {
                    if let Some(fl) = self.eff_facets_length(term) {
                        if eff_len != fl {
                            let w = alloc::format!(
                                "Schema Definition Warning: Calculated infoset length ({}) is out of range of facet length ({})",
                                eff_len, fl
                            );
                            if !self.warnings.contains(&w) {
                                self.warnings.push(w);
                            }
                        }
                    } else {
                        if let Some(min_l) = self.eff_facets_min_length(term) {
                            if eff_len < min_l {
                                let w = alloc::format!(
                                    "Schema Definition Warning: Calculated infoset length ({}) is out of range of facet minLength ({})",
                                    eff_len, min_l
                                );
                                if !self.warnings.contains(&w) {
                                    self.warnings.push(w);
                                }
                            }
                        }
                        if let Some(max_l) = self.eff_facets_max_length(term) {
                            if eff_len > max_l {
                                let w = alloc::format!(
                                    "Schema Definition Warning: Calculated infoset length ({}) is out of range of facet maxLength ({})",
                                    eff_len, max_l
                                );
                                if !self.warnings.contains(&w) {
                                    self.warnings.push(w);
                                }
                            }
                        }
                    }
                }
                if is_chars {
                    let char_count = dfdl_char_count(&s, &eff_encoding, utf16_width);
                    if char_count < target_len {
                        let pad_count = target_len.saturating_sub(char_count);
                        if eff_pad_kind == TextPadKind::None {
                            let is_var_width =
                                crate::encoding::is_variable_width_encoding(&eff_encoding)
                                    || (utf16_width == Utf16Width::Variable
                                        && matches!(
                                            eff_encoding,
                                            crate::encoding::EncodingKind::Utf16Be
                                                | crate::encoding::EncodingKind::Utf16Le
                                        ));
                            if is_var_width {
                                return Err(DFDLError::new(
                                    DFDLErrorKind::Unparse,
                                    &alloc::format!(
                                        "Unparse Error: textPadKind is 'none' and string length ({}) is shorter than explicit character length ({})",
                                        char_count, target_len
                                    ),
                                ));
                            }
                            let encoded = crate::encoding::encode_text_string(&s, &eff_encoding);
                            let rem_bytes =
                                pad_count.saturating_mul(fill_unit_bytes(&eff_encoding));
                            let fill = self.eff_fill_byte_value(term)? as u8;
                            self.writer.write_bytes(&encoded)?;
                            for _ in 0..rem_bytes {
                                self.writer.write_bytes(&[fill])?;
                            }
                        } else if let Some(rb) = pad_raw_byte {
                            check_raw_byte_pad_encoding(rb, &eff_encoding)?;
                            let encoded = crate::encoding::encode_text_string(&s, &eff_encoding);
                            let padded_bytes = self.build_justified_bytes(
                                &encoded,
                                &[rb],
                                pad_count,
                                justification,
                                pad_head,
                                term,
                            )?;
                            self.writer.write_bytes(&padded_bytes)?;
                        } else {
                            check_unmappable_text(
                                pad_char_str,
                                &eff_encoding,
                                enc_err_policy,
                            )?;
                            let mut padded = String::with_capacity(
                                s.len().saturating_add(pad_count.saturating_mul(4)),
                            );
                            append_justified_chars(
                                &mut padded,
                                &s,
                                pad_ch,
                                pad_count,
                                justification,
                                pad_head,
                            );
                            let encoded = crate::encoding::encode_text_string(&padded, &eff_encoding);
                            self.writer.write_bytes(&encoded)?;
                        }
                    } else if char_count > target_len {
                        // DFDL §13.7.1.3 / T2-P1-3: Only non-nil xs:string values can be truncated.
                        let can_truncate = allow_truncate
                            && matches!(val, DfdlValue::String(_))
                            && term.framing.truncate_specified_length_string;
                        if !can_truncate {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Data length ({}) exceeds explicit length ({}) and cannot truncate (data too long, unable to truncate)",
                                    char_count,
                                    target_len
                                ),
                            ));
                        }
                        if justification == TextJustification::Center {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                                    char_count,
                                    target_len
                                ),
                            ));
                        }
                        let truncated = truncate_dfdl_chars(
                            &s,
                            target_len,
                            justification == TextJustification::Right,
                            &eff_encoding,
                            utf16_width,
                        );
                        let trunc_units = dfdl_char_count(&truncated, &eff_encoding, utf16_width);
                        if trunc_units < target_len {
                            let rem_units = target_len.saturating_sub(trunc_units);
                            if eff_pad_kind == TextPadKind::PadChar {
                                if let Some(rb) = pad_raw_byte {
                                    check_raw_byte_pad_encoding(rb, &eff_encoding)?;
                                    let encoded = crate::encoding::encode_text_string(
                                        &truncated,
                                        &eff_encoding,
                                    );
                                    let padded_bytes = self.build_justified_bytes(
                                        &encoded,
                                        &[rb],
                                        rem_units,
                                        justification,
                                        pad_head,
                                        term,
                                    )?;
                                    self.writer.write_bytes(&padded_bytes)?;
                                } else {
                                    check_unmappable_text(
                                        pad_char_str,
                                        &eff_encoding,
                                        enc_err_policy,
                                    )?;
                                    let mut padded = String::with_capacity(
                                        truncated.len().saturating_add(rem_units.saturating_mul(4)),
                                    );
                                    append_justified_chars(
                                        &mut padded,
                                        &truncated,
                                        pad_ch,
                                        rem_units,
                                        justification,
                                        pad_head,
                                    );
                                    let encoded =
                                        crate::encoding::encode_text_string(&padded, &eff_encoding);
                                    self.writer.write_bytes(&encoded)?;
                                }
                            } else {
                                let encoded =
                                    crate::encoding::encode_text_string(&truncated, &eff_encoding);
                                let rem_bytes = rem_units.saturating_mul(fill_unit_bytes(&eff_encoding));
                                let fill = self.eff_fill_byte_value(term)? as u8;
                                self.writer.write_bytes(&encoded)?;
                                for _ in 0..rem_bytes {
                                    self.writer.write_bytes(&[fill])?;
                                }
                            }
                        } else {
                            let encoded =
                                crate::encoding::encode_text_string(&truncated, &eff_encoding);
                            self.writer.write_bytes(&encoded)?;
                        }
                    } else {
                        let encoded = crate::encoding::encode_text_string(&s, &eff_encoding);
                        self.writer.write_bytes(&encoded)?;
                    }
                } else {
                    let encoded = crate::encoding::encode_text_string(&s, &eff_encoding);
                    let (target_bytes, trailing_unused_bits) = match term.framing.length_units {
                        LengthUnits::Bits => (target_len / 8, target_len % 8),
                        _ => (target_len, 0),
                    };
                    if encoded.len() < target_bytes {
                        let pad_len = target_bytes.saturating_sub(encoded.len());
                        if eff_pad_kind == TextPadKind::None {
                            // DFDL §13.2.1 / T2-P1-2: Fill unused byte space directly with fillByte without justification.
                            self.writer.write_bytes(&encoded)?;
                            let fill = self.eff_fill_byte_value(term)? as u8;
                            for _ in 0..pad_len {
                                self.writer.write_bytes(&[fill])?;
                            }
                        } else {
                            let pad_bytes = encode_pad_bytes_for_unparse(
                                pad_str,
                                &eff_encoding,
                                enc_err_policy,
                            )?;
                            let padded_bytes = self.build_justified_bytes(
                                &encoded,
                                &pad_bytes,
                                pad_len,
                                justification,
                                pad_head,
                                term,
                            )?;
                            self.writer.write_bytes(&padded_bytes)?;
                        }
                    } else if encoded.len() > target_bytes {
                        // DFDL §13.7.1.3 / T2-P1-3: Only non-nil xs:string values can be truncated, on whole char boundaries.
                        let can_truncate = allow_truncate
                            && matches!(val, DfdlValue::String(_))
                            && term.framing.truncate_specified_length_string;
                        if !can_truncate {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Data length ({}) exceeds explicit length ({}) and cannot truncate (data too long, unable to truncate)",
                                    encoded.len(),
                                    target_bytes
                                ),
                            ));
                        }
                        if justification == TextJustification::Center {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                                    encoded.len(),
                                    target_bytes
                                ),
                            ));
                        }
                        let trunc_bytes = truncate_encoded_whole_chars(
                            &s,
                            &eff_encoding,
                            target_bytes,
                            justification == TextJustification::Right,
                        );
                        if trunc_bytes.len() < target_bytes {
                            let rem = target_bytes.saturating_sub(trunc_bytes.len());
                            if eff_pad_kind == TextPadKind::PadChar {
                                let pad_bytes = encode_pad_bytes_for_unparse(
                                    pad_str,
                                    &eff_encoding,
                                    enc_err_policy,
                                )?;
                                let padded_bytes = self.build_justified_bytes(
                                    &trunc_bytes,
                                    &pad_bytes,
                                    rem,
                                    justification,
                                    pad_head,
                                    term,
                                )?;
                                self.writer.write_bytes(&padded_bytes)?;
                            } else {
                                let fill = self.eff_fill_byte_value(term)? as u8;
                                self.writer.write_bytes(&trunc_bytes)?;
                                for _ in 0..rem {
                                    self.writer.write_bytes(&[fill])?;
                                }
                            }
                        } else {
                            self.writer.write_bytes(&trunc_bytes)?;
                        }
                    } else {
                        self.writer.write_bytes(&encoded)?;
                    }
                    if trailing_unused_bits > 0 {
                        let fill = self.eff_fill_byte_value(term)?;
                        super::super::framing::write_fill_padding(
                            self.writer,
                            fill,
                            trailing_unused_bits,
                        )?;
                    }
                }
                return Ok(());
            }
        }

        if eff_encoding == crate::encoding::EncodingKind::Utf8
            || (s.is_ascii()
                && matches!(
                    eff_encoding,
                    crate::encoding::EncodingKind::Ascii
                        | crate::encoding::EncodingKind::Iso8859_1
                        | crate::encoding::EncodingKind::Cp1252
                ))
        {
            self.writer.write_bytes(s.as_bytes())?;
            return Ok(());
        }

        let encoded = crate::encoding::encode_text_string(&s, &eff_encoding);
        self.writer.write_bytes(&encoded)?;
        Ok(())
    }

    /// Writes `s` in an encoding whose characters are `cb` bits wide (e.g. 5-bit packed, octal).
    ///
    /// Each character becomes one `cb`-bit group written in the writer's bit order. With an
    /// explicit length the text is padded with `textPadCharacter` or truncated (when allowed)
    ///
    /// A character with no code in the encoding raises an `UnmappableCharacterException`
    /// unparse error under `encodingErrorPolicy="error"`, otherwise it is written as the
    /// encoding's replacement code. Unmappable pad characters are written as code 0.
    pub(crate) fn unparse_sub_byte_text(
        &mut self,
        s: &str,
        val: &DfdlValue,
        term: &SemanticTerm,
        cb: usize,
        allow_truncate: bool,
    ) -> DFDLResult<()> {
        let eff_encoding = self.eff_encoding(term);
        let eff_len_kind = self.eff_length_kind(term);
        let eff_pad_kind = self.eff_text_pad_kind(term);
        let tf_opt = term.text_format(self.schema);
        let cal_opt = term.calendar_plan(self.schema);
        let enc_err_policy = term.framing.encoding_error_policy_error;
        let mut codes: Vec<u64> = Vec::new();
        for ch in s.chars() {
            let code = match crate::encoding::strict_sub_byte_code(ch, &eff_encoding) {
                Some(c) => c,
                None if enc_err_policy => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                            ch,
                            ch as u32,
                            eff_encoding
                        ),
                    ));
                }
                None => crate::encoding::sub_byte_replacement_code(&eff_encoding),
            };
            codes.push(code);
        }
        let mut sub_byte_trailing_unused_bits = 0usize;
        if eff_len_kind == LengthKind::Explicit
            || (eff_len_kind == LengthKind::Implicit && matches!(val, DfdlValue::String(_)))
        {
            let resolved_len = if eff_len_kind == LengthKind::Explicit {
                self.resolve_explicit_length(term)?
            } else {
                Some(term.implicit_string_length().ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: xs:string with dfdl:lengthKind='implicit' requires xs:length or xs:maxLength facet (DFDL-12-054R)",
                    )
                })?)
            };
            if let Some(len) = resolved_len {
                let target = match term.framing.length_units {
                    LengthUnits::Characters => len,
                    LengthUnits::Bits => {
                        sub_byte_trailing_unused_bits = len.checked_rem(cb).unwrap_or(0);
                        len.checked_div(cb).unwrap_or(0)
                    }
                    LengthUnits::Bytes => {
                        let total_bits = len.saturating_mul(8);
                        sub_byte_trailing_unused_bits = total_bits.checked_rem(cb).unwrap_or(0);
                        total_bits.checked_div(cb).unwrap_or(0)
                    }
                };
                let justification =
                    TextFormatPlan::text_justification_for_value(tf_opt, cal_opt, val);
                if codes.len() > target {
                    let can_truncate = allow_truncate
                        && matches!(val, DfdlValue::String(_))
                        && term.framing.truncate_specified_length_string;
                    if !can_truncate {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Data length ({}) exceeds explicit length ({}) and cannot truncate (data too long, unable to truncate)",
                                codes.len(),
                                target
                            ),
                        ));
                    }
                    if justification == TextJustification::Center {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                                codes.len(),
                                target
                            ),
                        ));
                    }
                    if justification == TextJustification::Right {
                        let skip = codes.len().saturating_sub(target);
                        codes.drain(..skip);
                    } else {
                        codes.truncate(target);
                    }
                } else if codes.len() < target {
                    let pad_count = target.saturating_sub(codes.len());
                    if eff_pad_kind == TextPadKind::None {
                        if term.framing.length_units == LengthUnits::Characters {
                            // Sub-byte `lengthUnits="characters"` with `textPadKind="none"` fills unused
                            // character slots with the low `cb` bits of `fillByte` (DFDL §12.1.1 / ContentFramingProps.tdml).
                            let fill = self.eff_fill_byte_value(term)?;
                            let mask = (1u64 << cb).saturating_sub(1);
                            codes.extend(core::iter::repeat_n(fill & mask, pad_count));
                        } else {
                            sub_byte_trailing_unused_bits = sub_byte_trailing_unused_bits
                                .saturating_add(pad_count.saturating_mul(cb));
                        }
                    } else {
                        let pad_str = pad_char_for_value(self.schema, term, val);
                        let pad_code = sub_byte_pad_code(
                            pad_str,
                            &eff_encoding,
                            cb,
                            enc_err_policy,
                        )?;
                        match justification {
                            TextJustification::Right => {
                                codes.splice(0..0, core::iter::repeat_n(pad_code, pad_count));
                            }
                            TextJustification::Center => {
                                let pad_left = pad_count.div_ceil(2);
                                let pad_right = pad_count.checked_div(2).unwrap_or(0);
                                codes.splice(0..0, core::iter::repeat_n(pad_code, pad_left));
                                codes.extend(core::iter::repeat_n(pad_code, pad_right));
                            }
                            _ => {
                                if term.framing.text_trim_kind == TextTrimKind::Head {
                                    codes.splice(0..0, core::iter::repeat_n(pad_code, pad_count));
                                } else {
                                    codes.extend(core::iter::repeat_n(pad_code, pad_count));
                                }
                            }
                        }
                    }
                }
            }
        } else if matches!(
            eff_len_kind,
            LengthKind::Delimited
                | LengthKind::Prefixed
                | LengthKind::Pattern
                | LengthKind::EndOfParent
        ) && eff_pad_kind == TextPadKind::PadChar
        {
            let min_unparse_len = match val {
                DfdlValue::String(_) | DfdlValue::HexBinary(_) => self
                    .eff_facets_min_length(term)
                    .or_else(|| self.eff_facets_length(term))
                    .unwrap_or(0),
                _ => term.framing.text_output_min_length,
            };
            if min_unparse_len > 0 {
                let text_output_min_len_in_chars = !matches!(val, DfdlValue::HexBinary(_))
                    && matches!(
                        eff_len_kind,
                        LengthKind::Delimited | LengthKind::Pattern | LengthKind::EndOfParent
                    );
                let target = if text_output_min_len_in_chars {
                    min_unparse_len
                } else {
                    match term.framing.length_units {
                        LengthUnits::Characters => min_unparse_len,
                        LengthUnits::Bits => {
                            min_unparse_len.checked_div(cb).unwrap_or(0)
                        }
                        LengthUnits::Bytes => {
                            (min_unparse_len.saturating_mul(8)).checked_div(cb).unwrap_or(0)
                        }
                    }
                };
                if codes.len() < target {
                    let pad_count = target.saturating_sub(codes.len());
                    let pad_str = pad_char_for_value(self.schema, term, val);
                    let pad_code = sub_byte_pad_code(
                        pad_str,
                        &eff_encoding,
                        cb,
                        enc_err_policy,
                    )?;
                    let justification =
                        TextFormatPlan::text_justification_for_value(tf_opt, cal_opt, val);
                    match justification {
                        TextJustification::Right => {
                            codes.splice(0..0, core::iter::repeat_n(pad_code, pad_count));
                        }
                        TextJustification::Center => {
                            let pad_left = pad_count.div_ceil(2);
                            let pad_right = pad_count.checked_div(2).unwrap_or(0);
                            codes.splice(0..0, core::iter::repeat_n(pad_code, pad_left));
                            codes.extend(core::iter::repeat_n(pad_code, pad_right));
                        }
                        _ => {
                            if term.framing.text_trim_kind == TextTrimKind::Head {
                                codes.splice(0..0, core::iter::repeat_n(pad_code, pad_count));
                            } else {
                                codes.extend(core::iter::repeat_n(pad_code, pad_count));
                            }
                        }
                    }
                }
            }
        }
        let req_bo = eff_encoding.required_bit_order();
        let prev_bit_order = self.writer.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bit_order);
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bit_order) {
            self.ensure_bit_order(bo)?;
        }
        let write_res = (|| -> DFDLResult<()> {
            for code in codes {
                self.writer.write_bits(code, cb)?;
            }
            if sub_byte_trailing_unused_bits > 0 {
                let fill = self.eff_fill_byte_value(term)?;
                super::super::framing::write_fill_padding(
                    self.writer,
                    fill,
                    sub_byte_trailing_unused_bits,
                )?;
            }
            Ok(())
        })();
        if switched_bo && self.writer.position().0.is_multiple_of(8) {
            self.writer.set_bit_order(prev_bit_order);
        }
        write_res
    }

    /// Performs pre-encode/pre-escape truncation for `truncateSpecifiedLengthString="yes"` (`DFDL §13.2.1`).
    fn truncate_specified_string_before_encode(
        &mut self,
        s: &str,
        val: &DfdlValue,
        term: &SemanticTerm,
        eff_encoding: &crate::encoding::EncodingKind,
        sub_byte_cb: Option<usize>,
    ) -> DFDLResult<Option<String>> {
        let eff_len_kind = self.eff_length_kind(term);
        if !matches!(val, DfdlValue::String(_))
            || !term.framing.truncate_specified_length_string
            || !matches!(eff_len_kind, LengthKind::Explicit | LengthKind::Implicit)
        {
            return Ok(None);
        }
        let target_len = if eff_len_kind == LengthKind::Explicit {
            match self.resolve_explicit_length(term)? {
                Some(l) => l,
                None => return Ok(None),
            }
        } else {
            term.implicit_string_length().ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Implicit length not defined for unparse string",
                )
            })?
        };
        let justification = TextFormatPlan::text_justification_for_value(
            term.text_format(self.schema),
            term.calendar_plan(self.schema),
            val,
        );
        let is_center = justification == TextJustification::Center;
        let from_right = justification == TextJustification::Right;
        let utf16_width = term.framing.utf16_width;
        let budget = if let Some(cb) = sub_byte_cb {
            match term.framing.length_units {
                LengthUnits::Characters => target_len,
                LengthUnits::Bits => target_len.checked_div(cb).unwrap_or(0),
                LengthUnits::Bytes => {
                    target_len.saturating_mul(8).checked_div(cb).unwrap_or(0)
                }
            }
        } else if term.framing.length_units == LengthUnits::Characters {
            target_len
        } else {
            match term.framing.length_units {
                LengthUnits::Bits => target_len / 8,
                _ => target_len,
            }
        };
        let measure = |text: &str| -> usize {
            if sub_byte_cb.is_some() {
                text.chars().count()
            } else if term.framing.length_units == LengthUnits::Characters {
                dfdl_char_count(text, eff_encoding, utf16_width)
            } else {
                crate::encoding::encode_text_string(text, eff_encoding).len()
            }
        };

        if let Some(scheme) = term.escape_scheme(self.schema) {
            let escaped_full =
                self.apply_escape_scheme_with_delims(s, scheme, false, Some(eff_encoding))?;
            let cur = measure(&escaped_full);
            if cur <= budget {
                return Ok(Some(escaped_full));
            }
            if is_center {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                        cur,
                        budget
                    ),
                ));
            }
            let esc0 =
                self.apply_escape_scheme_with_delims("", scheme, false, Some(eff_encoding))?;
            if measure(&esc0) > budget {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Data length ({}) exceeds explicit length ({}) and cannot truncate (data too long, unable to truncate)",
                        cur,
                        budget
                    ),
                ));
            }
            let mut boundaries: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
            boundaries.push(s.len());
            let n_chars = boundaries.len().saturating_sub(1);
            let slice_k = |k: usize| -> &str {
                if !from_right {
                    s.get(..boundaries.get(k).copied().unwrap_or(0)).unwrap_or("")
                } else {
                    s.get(boundaries.get(n_chars.saturating_sub(k)).copied().unwrap_or(s.len())..)
                        .unwrap_or("")
                }
            };
            let mut lo = 0usize;
            let mut hi = n_chars.min(budget);
            let mut best_escaped = esc0;
            while lo < hi {
                let mid = lo.saturating_add(hi.saturating_sub(lo).div_ceil(2));
                let esc_mid = self.apply_escape_scheme_with_delims(
                    slice_k(mid),
                    scheme,
                    false,
                    Some(eff_encoding),
                )?;
                if measure(&esc_mid) <= budget {
                    lo = mid;
                    best_escaped = esc_mid;
                } else {
                    hi = mid.saturating_sub(1);
                }
            }
            if from_right
                && scheme.escape_kind == crate::schema::types::EscapeKind::EscapeBlock
                && scheme.generate_escape_block == crate::schema::types::GenerateEscapeBlock::WhenNeeded
            {
                let cap = n_chars.min(budget);
                for extra in 1..=4 {
                    let k = lo.saturating_add(extra);
                    if k > cap {
                        break;
                    }
                    let esc_k = self.apply_escape_scheme_with_delims(
                        slice_k(k),
                        scheme,
                        false,
                        Some(eff_encoding),
                    )?;
                    if measure(&esc_k) <= budget {
                        best_escaped = esc_k;
                    }
                }
            }
            return Ok(Some(best_escaped));
        }

        let cur = measure(s);
        if cur <= budget {
            return Ok(None);
        }
        if is_center {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                    cur,
                    budget
                ),
            ));
        }
        let truncated = if sub_byte_cb.is_some() {
            if !from_right {
                s.chars().take(budget).collect()
            } else {
                let skip = cur.saturating_sub(budget);
                s.chars().skip(skip).collect()
            }
        } else if term.framing.length_units == LengthUnits::Characters {
            truncate_dfdl_chars(s, budget, from_right, eff_encoding, utf16_width)
        } else {
            truncate_str_to_encoded_bytes(s, eff_encoding, budget, from_right)
        };
        Ok(Some(truncated))
    }
}

/// Formats a calendar value using implicit XSD/DFDL representation when no `calendarPattern` is given,
/// stripping a trailing timezone only when it equals the schema's defaulted `calendarTimeZone`.
fn implicit_calendar_string(
    s_val: &str,
    val: &DfdlValue,
    cal_opt: Option<&CalendarPlan>,
) -> DFDLResult<String> {
    let s_val = s_val.trim();
    let tz_str = cal_opt.and_then(|c| c.time_zone.as_deref());
    if let Some(tz) = tz_str {
        crate::kernel::shared::calendar::validate_calendar_time_zone(tz)?;
    }
    let has_date = matches!(val, DfdlValue::Date(_) | DfdlValue::DateTime(_));
    let (y_dst, m_dst, d_dst) = if has_date {
        let date_part = s_val.split_once('T').map_or(s_val, |(d, _)| d);
        let (is_neg, abs_d) = match date_part.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, date_part),
        };
        let mut it = abs_d.split('-');
        match (it.next(), it.next(), it.next()) {
            (Some(ys), Some(ms), Some(ds)) => {
                let raw_y = ys.parse::<i64>().unwrap_or(2020);
                let y = if is_neg {
                    raw_y.checked_neg().unwrap_or(2020)
                } else {
                    raw_y
                };
                let m = ms.parse::<usize>().unwrap_or(1);
                let d_no_z = ds.strip_suffix('Z').unwrap_or(ds);
                let d_clean = d_no_z
                    .split_once('+')
                    .or_else(|| d_no_z.split_once('-'))
                    .map_or(d_no_z, |(dp, _)| dp);
                let d = d_clean.parse::<i64>().unwrap_or(1);
                (y, m, d)
            }
            _ => (2020, 1, 1),
        }
    } else {
        (2020, 1, 1)
    };
    let (h_dst, min_dst, sec_dst) = if matches!(val, DfdlValue::DateTime(_)) {
        if let Some((_, t)) = s_val.split_once('T') {
            (
                t.get(..2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(12),
                t.get(3..5).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0),
                t.get(6..8).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0),
            )
        } else {
            (12, 0, 0)
        }
    } else {
        (12, 0, 0)
    };
    let eff_observe_dst = cal_opt.is_none_or(|c| c.observe_dst) && has_date;
    if let Some(schema_tz_off) = tz_str
        .filter(|tz| !tz.is_empty())
        .and_then(|tz| {
            crate::kernel::shared::calendar::effective_tz_offset_minutes_at_hms(
                tz,
                y_dst,
                m_dst,
                d_dst,
                h_dst,
                min_dst,
                sec_dst,
                eff_observe_dst,
                false,
            )
        })
    {
        let split_opt = if let Some(prefix) = s_val.strip_suffix('Z') {
            Some((prefix, "Z"))
        } else {
            let bytes = s_val.as_bytes();
            if bytes.len() > 6 {
                let split_at = bytes.len().saturating_sub(6);
                let is_hhmm_tz = matches!(bytes.get(split_at), Some(b'+' | b'-'))
                    && matches!(bytes.get(split_at.saturating_add(3)), Some(b':'))
                    && bytes
                        .get(split_at.saturating_add(1)..split_at.saturating_add(3))
                        .is_some_and(|h| h.iter().all(u8::is_ascii_digit))
                    && bytes
                        .get(split_at.saturating_add(4)..)
                        .is_some_and(|m| m.iter().all(u8::is_ascii_digit));
                if is_hhmm_tz {
                    Some((
                        s_val.get(..split_at).unwrap_or(s_val),
                        s_val.get(split_at..).unwrap_or(""),
                    ))
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some((prefix, tz_suffix)) = split_opt {
            if crate::kernel::shared::calendar::parse_tz_offset_minutes(tz_suffix)
                == Some(schema_tz_off)
            {
                return Ok(String::from(prefix));
            }
        }
    }
    Ok(alloc::string::ToString::to_string(val))
}

/// Checks `text` for characters unmappable in `eff_encoding` when `encodingErrorPolicy="error"`.
pub(crate) fn check_unmappable_text(
    text: &str,
    eff_encoding: &crate::encoding::EncodingKind,
    policy_error: bool,
) -> DFDLResult<()> {
    if policy_error {
        if let Some(ch) = crate::encoding::find_unmappable_char(text, eff_encoding) {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                    ch,
                    ch as u32,
                    eff_encoding
                ),
            ));
        }
    }
    Ok(())
}

/// Selects the effective pad character string based on the infoset value type.
pub(crate) fn pad_char_for_value<'a>(
    schema: &'a SemanticSchema,
    term: &'a SemanticTerm,
    val: &DfdlValue,
) -> &'a str {
    let tf = term.text_format(schema);
    let default_pad = tf.map_or(" ", |t| t.text_pad_char.as_str());
    match val {
        DfdlValue::Int(_)
        | DfdlValue::Long(_)
        | DfdlValue::Short(_)
        | DfdlValue::Byte(_)
        | DfdlValue::UnsignedInt(_)
        | DfdlValue::UnsignedLong(_)
        | DfdlValue::UnsignedShort(_)
        | DfdlValue::UnsignedByte(_)
        | DfdlValue::Float(_)
        | DfdlValue::Double(_)
        | DfdlValue::Decimal(_) => tf
            .and_then(|t| t.text_number_pad_character.as_deref())
            .unwrap_or(default_pad),
        DfdlValue::Boolean(_) => tf
            .and_then(|t| t.text_boolean_pad_character.as_deref())
            .unwrap_or(default_pad),
        DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_) => term
            .calendar_plan(schema)
            .and_then(|c| c.text_calendar_pad_character.as_deref())
            .unwrap_or(default_pad),
        _ => default_pad,
    }
}

/// Returns the DFDL character length of `s`, counting UTF-16 code units under `utf16Width="fixed"`.
fn dfdl_char_count(
    s: &str,
    enc: &crate::encoding::EncodingKind,
    utf16_width: Utf16Width,
) -> usize {
    if matches!(
        enc,
        crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le
    ) && utf16_width == Utf16Width::Fixed
    {
        s.encode_utf16().count()
    } else {
        s.chars().count()
    }
}

/// Returns the byte width per character unit for `ElementUnused` `fillByte` emission.
const fn fill_unit_bytes(enc: &crate::encoding::EncodingKind) -> usize {
    match enc {
        crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le => 2,
        crate::encoding::EncodingKind::Utf32Be | crate::encoding::EncodingKind::Utf32Le => 4,
        _ => 1,
    }
}

/// Appends `s` padded with `pad_count` repetitions of `pad_ch` according to DFDL justification.
fn append_justified_chars(
    out: &mut String,
    s: &str,
    pad_ch: char,
    pad_count: usize,
    justification: crate::schema::types::TextJustification,
    pad_head: bool,
) {
    match justification {
        crate::schema::types::TextJustification::Right => {
            out.extend(core::iter::repeat_n(pad_ch, pad_count));
            out.push_str(s);
        }
        crate::schema::types::TextJustification::Center => {
            let pad_left = pad_count.div_ceil(2);
            let pad_right = pad_count.checked_div(2).unwrap_or(0);
            out.extend(core::iter::repeat_n(pad_ch, pad_left));
            out.push_str(s);
            out.extend(core::iter::repeat_n(pad_ch, pad_right));
        }
        _ => {
            if pad_head {
                out.extend(core::iter::repeat_n(pad_ch, pad_count));
                out.push_str(s);
            } else {
                out.push_str(s);
                out.extend(core::iter::repeat_n(pad_ch, pad_count));
            }
        }
    }
}

impl<'a> UnparserEngine<'a> {
    /// Builds a byte buffer containing `encoded` padded by whole `pad_bytes` characters up to
    /// `pad_len` bytes, placing any sub-character remainder in `ElementUnusedRegion` at the end (§13.2.1).
    pub(crate) fn build_justified_bytes(
        &self,
        encoded: &[u8],
        pad_bytes: &[u8],
        pad_len: usize,
        justification: TextJustification,
        pad_head: bool,
        term: &SemanticTerm,
    ) -> DFDLResult<Vec<u8>> {
        let mut out = Vec::with_capacity(encoded.len().saturating_add(pad_len));
        let unit = pad_bytes.len();
        let total_pad_chars = if unit > 0 {
            pad_len.checked_div(unit).unwrap_or(0)
        } else {
            0
        };
        let unused_rem = if unit > 0 {
            pad_len.checked_rem(unit).unwrap_or(pad_len)
        } else {
            pad_len
        };
        let push_pad_chars = |buf: &mut Vec<u8>, char_count: usize| {
            if char_count == 0 || unit == 0 {
                return;
            }
            if unit == 1 {
                if let Some(&b) = pad_bytes.first() {
                    buf.extend(core::iter::repeat_n(b, char_count));
                }
            } else {
                for _ in 0..char_count {
                    buf.extend_from_slice(pad_bytes);
                }
            }
        };
        match justification {
            TextJustification::Right => {
                push_pad_chars(&mut out, total_pad_chars);
                out.extend_from_slice(encoded);
            }
            TextJustification::Center => {
                let left_chars = total_pad_chars.div_ceil(2);
                let right_chars = total_pad_chars.checked_div(2).unwrap_or(0);
                push_pad_chars(&mut out, left_chars);
                out.extend_from_slice(encoded);
                push_pad_chars(&mut out, right_chars);
            }
            _ => {
                if pad_head {
                    push_pad_chars(&mut out, total_pad_chars);
                    out.extend_from_slice(encoded);
                } else {
                    out.extend_from_slice(encoded);
                    push_pad_chars(&mut out, total_pad_chars);
                }
            }
        }
        if unused_rem > 0 {
            let fill = self.eff_fill_byte_value(term)? as u8;
            out.extend(core::iter::repeat_n(fill, unused_rem));
        }
        Ok(out)
    }
}

/// Truncates `s` to at most `target_len` DFDL characters (taking tail if `from_right`).
fn truncate_dfdl_chars(
    s: &str,
    target_len: usize,
    from_right: bool,
    enc: &crate::encoding::EncodingKind,
    utf16_width: Utf16Width,
) -> String {
    let fixed_utf16 = matches!(
        enc,
        crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le
    ) && utf16_width == Utf16Width::Fixed;
    let unit_len = |ch: char| -> usize {
        if fixed_utf16 { ch.len_utf16() } else { 1 }
    };
    if !from_right {
        let mut out = String::new();
        let mut used = 0usize;
        for ch in s.chars() {
            let w = unit_len(ch);
            if used.saturating_add(w) > target_len {
                break;
            }
            out.push(ch);
            used = used.saturating_add(w);
        }
        out
    } else {
        let mut rev: Vec<char> = Vec::new();
        let mut used = 0usize;
        for ch in s.chars().rev() {
            let w = unit_len(ch);
            if used.saturating_add(w) > target_len {
                break;
            }
            rev.push(ch);
            used = used.saturating_add(w);
        }
        rev.into_iter().rev().collect()
    }
}

/// Truncates `s` to at most `target_bytes` encoded bytes without splitting multi-byte characters.
fn truncate_encoded_whole_chars(
    s: &str,
    enc: &crate::encoding::EncodingKind,
    target_bytes: usize,
    from_right: bool,
) -> Vec<u8> {
    let mut char_buf = [0u8; 4];
    if !from_right {
        let mut out = Vec::with_capacity(target_bytes);
        for ch in s.chars() {
            let enc_ch = crate::encoding::encode_text_string(ch.encode_utf8(&mut char_buf), enc);
            if out.len().saturating_add(enc_ch.len()) > target_bytes {
                break;
            }
            out.extend_from_slice(&enc_ch);
        }
        out
    } else {
        let mut chunks: Vec<Vec<u8>> = Vec::new();
        let mut used = 0usize;
        for ch in s.chars().rev() {
            let enc_ch = crate::encoding::encode_text_string(ch.encode_utf8(&mut char_buf), enc);
            if used.saturating_add(enc_ch.len()) > target_bytes {
                break;
            }
            used = used.saturating_add(enc_ch.len());
            chunks.push(enc_ch);
        }
        let mut out = Vec::with_capacity(used);
        for chunk in chunks.into_iter().rev() {
            out.extend_from_slice(&chunk);
        }
        out
    }
}

/// Formats `Infinity` / `-Infinity` including prefix and suffix affixes from `textNumberPattern`.
/// Converts an arbitrary-precision base-10 non-negative integer digit string into lowercase base `radix`.
pub(crate) fn convert_big_dec_to_radix(digits: &str, radix: u32) -> String {
    let mut cur: alloc::vec::Vec<u8> = digits
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b.saturating_sub(b'0'))
        .collect();
    if cur.is_empty() || cur.iter().all(|&d| d == 0) {
        return String::from("0");
    }
    let r = radix.max(2);
    let mut out_digits: alloc::vec::Vec<char> = alloc::vec::Vec::new();
    while !cur.is_empty() {
        let mut next: alloc::vec::Vec<u8> = alloc::vec::Vec::with_capacity(cur.len());
        let mut rem: u32 = 0;
        for &d in &cur {
            let acc = rem.saturating_mul(10).saturating_add(u32::from(d));
            let q = acc.checked_div(r).unwrap_or(0);
            rem = acc.checked_rem(r).unwrap_or(0);
            if !next.is_empty() || q > 0 {
                next.push(q as u8);
            }
        }
        out_digits.push(char::from_digit(rem, r).unwrap_or('0'));
        cur = next;
    }
    out_digits.into_iter().rev().collect()
}

fn format_infinity_with_pattern_affixes(
    rep: &str,
    is_negative: bool,
    pattern_opt: Option<&str>,
    compiled_opt: Option<&crate::schema::semantic::CompiledNumberPattern>,
) -> String {
    let Some(c_pat) = crate::kernel::shared::numbers::resolve_compiled_pattern(
        pattern_opt.filter(|p| !p.is_empty()),
        compiled_opt,
    ) else {
        return if is_negative {
            alloc::format!("-{}", rep)
        } else {
            alloc::string::ToString::to_string(rep)
        };
    };
    crate::kernel::shared::numbers::apply_pattern_affixes_and_pad_compiled(rep, is_negative, &c_pat)
}

/// Truncates `s` on whole character boundaries so its encoded byte length does not exceed `target_bytes`.
fn truncate_str_to_encoded_bytes(
    s: &str,
    enc: &crate::encoding::EncodingKind,
    target_bytes: usize,
    from_right: bool,
) -> String {
    let mut char_buf = [0u8; 4];
    if !from_right {
        let mut out = String::new();
        let mut used = 0usize;
        for ch in s.chars() {
            let enc_ch = crate::encoding::encode_text_string(ch.encode_utf8(&mut char_buf), enc);
            if used.saturating_add(enc_ch.len()) > target_bytes {
                break;
            }
            used = used.saturating_add(enc_ch.len());
            out.push(ch);
        }
        out
    } else {
        let mut kept: Vec<char> = Vec::new();
        let mut used = 0usize;
        for ch in s.chars().rev() {
            let enc_ch = crate::encoding::encode_text_string(ch.encode_utf8(&mut char_buf), enc);
            if used.saturating_add(enc_ch.len()) > target_bytes {
                break;
            }
            used = used.saturating_add(enc_ch.len());
            kept.push(ch);
        }
        kept.into_iter().rev().collect()
    }
}

/// Encodes a resolved pad character property (or exact `%#rXX;` raw byte entity) for byte-oriented unparsing.
pub(crate) fn encode_pad_bytes_for_unparse(
    pad_str: &str,
    eff_enc: &crate::encoding::EncodingKind,
    encoding_error_policy_error: bool,
) -> DFDLResult<Vec<u8>> {
    if let Some(rb) = crate::expr::properties::parse_raw_byte_entity(pad_str) {
        crate::kernel::shared::framing::check_raw_byte_pad_encoding(rb, eff_enc)?;
        return Ok(alloc::vec![rb]);
    }
    let pad_ch = pad_str.chars().next().unwrap_or(' ');
    let mut pad_char_buf = [0u8; 4];
    let pad_char_str = pad_ch.encode_utf8(&mut pad_char_buf);
    check_unmappable_text(pad_char_str, eff_enc, encoding_error_policy_error)?;
    Ok(crate::encoding::encode_text_string(pad_char_str, eff_enc))
}

fn sub_byte_pad_code(
    pad_str: &str,
    eff_enc: &crate::encoding::EncodingKind,
    cb: usize,
    encoding_error_policy_error: bool,
) -> DFDLResult<u64> {
    if let Some(rb) = crate::expr::properties::parse_raw_byte_entity(pad_str) {
        return Ok(u64::from(rb) & (1u64 << cb).saturating_sub(1));
    }
    let pad_ch = pad_str.chars().next().unwrap_or(' ');
    match crate::encoding::strict_sub_byte_code(pad_ch, eff_enc) {
        Some(c) => Ok(c),
        None if encoding_error_policy_error => Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                pad_ch,
                pad_ch as u32,
                eff_enc
            ),
        )),
        None => Ok(crate::encoding::sub_byte_replacement_code(eff_enc)),
    }
}
