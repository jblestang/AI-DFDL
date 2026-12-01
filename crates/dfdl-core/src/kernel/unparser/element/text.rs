//! Text representation and sub-byte packed text unparsing methods.

extern crate alloc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::super::UnparserEngine;
use super::validation::{remap_pua_to_raw_chars, validate_text_number_rounding};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlValue;
use crate::io::traits::ByteSink;
use crate::schema::ir::ResolvedProperties;

impl<'a, S: ByteSink> UnparserEngine<'a, S> {

    pub(crate) fn unparse_text_value(
        &mut self,
        val: &DfdlValue,
        props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        let mut s: alloc::borrow::Cow<'_, str> = match val {
            DfdlValue::String(ref s_val) => alloc::borrow::Cow::Borrowed(s_val.as_str()),
            DfdlValue::Boolean(b) => {
                let eval_rep_opt = if *b {
                    match props.text_boolean_true_rep_prop() {
                        Some(crate::schema::ir::DfdlProp::Constant(c)) => Some(c.clone()),
                        Some(crate::schema::ir::DfdlProp::Expression(expr)) => {
                            let mut ctx = self.make_expr_context();
                            crate::expr::eval_expr(&expr.ast, &mut ctx).ok().map(|v| alloc::format!("{}", v))
                        }
                        None => None,
                    }
                } else {
                    match props.text_boolean_false_rep_prop() {
                        Some(crate::schema::ir::DfdlProp::Constant(c)) => Some(c.clone()),
                        Some(crate::schema::ir::DfdlProp::Expression(expr)) => {
                            let mut ctx = self.make_expr_context();
                            crate::expr::eval_expr(&expr.ast, &mut ctx).ok().map(|v| alloc::format!("{}", v))
                        }
                        None => None,
                    }
                };
                if let Some(eval_rep) = eval_rep_opt {
                    let first_alt = eval_rep.split_whitespace().next().unwrap_or("").to_string();
                    alloc::borrow::Cow::Owned(crate::expr::properties::decode_dfdl_character_entities(&first_alt))
                } else {
                    alloc::borrow::Cow::Owned(alloc::string::ToString::to_string(val))
                }
            }
            _ if props.text_standard_base != 10 => {
                if let Some(n) = val.as_i128() {
                    if n < 0 {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Unable to unparse negative value {} when textStandardBase=\"{}\"",
                                n,
                                props.text_standard_base
                            ),
                        ));
                    }
                    match props.text_standard_base {
                        2 => alloc::borrow::Cow::Owned(alloc::format!("{:b}", n)),
                        8 => alloc::borrow::Cow::Owned(alloc::format!("{:o}", n)),
                        16 => alloc::borrow::Cow::Owned(alloc::format!("{:x}", n)),
                        _ => alloc::borrow::Cow::Owned(alloc::string::ToString::to_string(val)),
                    }
                } else if let DfdlValue::String(ref s_val) = val {
                    let trimmed = s_val.trim();
                    if let Ok(n) = trimmed.parse::<i128>() {
                        if n < 0 {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Unable to unparse negative value {} when textStandardBase=\"{}\"",
                                    n,
                                    props.text_standard_base
                                ),
                            ));
                        }
                        match props.text_standard_base {
                            2 => alloc::borrow::Cow::Owned(alloc::format!("{:b}", n)),
                            8 => alloc::borrow::Cow::Owned(alloc::format!("{:o}", n)),
                            16 => alloc::borrow::Cow::Owned(alloc::format!("{:x}", n)),
                            _ => alloc::borrow::Cow::Owned(alloc::string::ToString::to_string(val)),
                        }
                    } else {
                        alloc::borrow::Cow::Owned(alloc::string::ToString::to_string(val))
                    }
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
                let zero_rep_opt = if props.text_number_rep != crate::schema::ir::TextNumberRep::Zoned
                    && crate::kernel::parser::numbers::is_numeric_zero(val)
                {
                    props.text_standard_zero_rep().and_then(|raw_zero| {
                        let eval_rep = self.eval_runtime_prop_str(raw_zero);
                        let nl = self.resolve_output_new_line(props);
                        eval_rep.split_whitespace().next().and_then(|first| {
                            if !first.is_empty() {
                                Some(
                                    super::super::framing::decode_unparse_delimiter(first, &nl)
                                        .into_owned(),
                                )
                            } else {
                                None
                            }
                        })
                    })
                } else {
                    None
                };
                if let Some(z) = zero_rep_opt {
                    alloc::borrow::Cow::Owned(z)
                } else if props.text_number_rep == crate::schema::ir::TextNumberRep::Zoned {
                    let is_ebcdic =
                        self.eff_encoding(props) == crate::encoding::EncodingKind::Ebcdic;
                    alloc::borrow::Cow::Owned(
                        crate::kernel::parser::numbers::encode_zoned_number(
                            val,
                            props.text_number_pattern(),
                            props.text_zoned_sign_style(),
                            is_ebcdic,
                            props.decimal_signed,
                        )?,
                    )
                } else if let Some(special_str) = match val {
                    DfdlValue::Float(f) if f.is_nan() => Some(
                        crate::expr::properties::decode_dfdl_character_entities(
                            props.text_standard_nan_rep().unwrap_or("NaN"),
                        ),
                    ),
                    DfdlValue::Double(d) if d.is_nan() => Some(
                        crate::expr::properties::decode_dfdl_character_entities(
                            props.text_standard_nan_rep().unwrap_or("NaN"),
                        ),
                    ),
                    DfdlValue::Float(f) if f.is_infinite() => {
                        let rep = crate::expr::properties::decode_dfdl_character_entities(
                            props.text_standard_infinity_rep().unwrap_or("Inf"),
                        );
                        Some(if f.is_sign_negative() {
                            alloc::format!("-{rep}")
                        } else {
                            rep
                        })
                    }
                    DfdlValue::Double(d) if d.is_infinite() => {
                        let rep = crate::expr::properties::decode_dfdl_character_entities(
                            props.text_standard_infinity_rep().unwrap_or("Inf"),
                        );
                        Some(if d.is_sign_negative() {
                            alloc::format!("-{rep}")
                        } else {
                            rep
                        })
                    }
                    _ => None,
                } {
                    alloc::borrow::Cow::Owned(special_str)
                } else {
                    let dec = props
                        .text_standard_decimal_separator_prop()
                        .map_or(alloc::borrow::Cow::Borrowed("."), |p| self.eval_runtime_dfdl_prop(p));
                    let grp = props
                        .text_standard_grouping_separator_prop()
                        .map_or(alloc::borrow::Cow::Borrowed(","), |p| self.eval_runtime_dfdl_prop(p));
                    let exp = props
                        .text_standard_exponent_rep_prop()
                        .map(|p| self.eval_runtime_dfdl_prop(p));
                    alloc::borrow::Cow::Owned(crate::kernel::parser::numbers::format_text_number(
                        val,
                        props.text_number_pattern(),
                        &dec,
                        &grp,
                        exp.as_deref(),
                        crate::kernel::parser::rounding::NumberRounding::from_props(props),
                    ))
                }
            }
            DfdlValue::DateTime(s_val) | DfdlValue::Date(s_val) | DfdlValue::Time(s_val) => {
                if let Some(pat) = props.calendar_pattern_str() {
                    if !pat.is_empty() {
                        let lang = match props.calendar_language_prop() {
                            Some(crate::schema::ir::DfdlProp::Constant(c)) => {
                                crate::kernel::parser::calendar::validate_calendar_language_syntax(c)?;
                                Some(c.clone())
                            }
                            Some(crate::schema::ir::DfdlProp::Expression(expr)) => {
                                let mut ctx = self.make_expr_context();
                                let v = crate::expr::eval_expr(&expr.ast, &mut ctx)?;
                                let s = alloc::format!("{}", v);
                                crate::kernel::parser::calendar::validate_calendar_language_syntax(&s)?;
                                Some(s)
                            }
                            None => None,
                        };
                        let dyn_tz;
                        let tz_ref: Option<&str> = match props.calendar_time_zone_prop() {
                            Some(crate::schema::ir::DfdlProp::Constant(c)) => Some(c.as_str()),
                            Some(crate::schema::ir::DfdlProp::Expression(expr)) => {
                                let mut ctx = self.make_expr_context();
                                dyn_tz = crate::expr::eval_expr(&expr.ast, &mut ctx)
                                    .ok()
                                    .map(|v| alloc::format!("{}", v));
                                dyn_tz.as_deref()
                            }
                            None => None,
                        };
                        alloc::borrow::Cow::Owned(crate::kernel::parser::calendar::format_calendar_with_pattern_opts(
                            s_val,
                            pat,
                            lang.as_deref(),
                            tz_ref,
                            props.calendar_first_day_of_week(),
                            props.calendar_days_in_first_week(),
                        )?)
                    } else {
                        alloc::borrow::Cow::Owned(implicit_calendar_string(s_val, val, props))
                    }
                } else {
                    alloc::borrow::Cow::Owned(implicit_calendar_string(s_val, val, props))
                }
            }
            _ => alloc::borrow::Cow::Owned(alloc::string::ToString::to_string(val)),
        };
        if s.chars().any(|c| {
            (0xE000..=0xE01F).contains(&(c as u32))
                || c == '\u{E07F}'
                || (0xE080..=0xE09F).contains(&(c as u32))
        }) {
            s = alloc::borrow::Cow::Owned(remap_pua_to_raw_chars(&s));
        }
        let eff_encoding = self.eff_encoding(props);
        if let crate::encoding::EncodingKind::Custom(ref name) = eff_encoding {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Unsupported encoding: {}. Supported encodings: US-ASCII, ASCII, ISO-8859-1, UTF-8, UTF-16BE, UTF-16LE, UTF-32BE, UTF-32LE, X-DFDL-BITS",
                    name
                ),
            ));
        }
        if let Some(cb) = self.eff_encoding_char_bits(props) {
            return self.unparse_sub_byte_text(&s, val, props, cb);
        }
        if props.encoding_error_policy_error {
            if let Some(ch) = crate::encoding::find_unmappable_char(&s, &eff_encoding) {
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
        validate_text_number_rounding(val, props)?;

        if let Some(ref scheme) = props.escape_scheme {
            s = alloc::borrow::Cow::Owned(self.apply_escape_scheme(&s, scheme));
        }

        self.write_padded_text(s, val, props, true)
    }

    /// Writes `s` with DFDL text padding, explicit-length justification/truncation, and target encoding.
    pub(crate) fn write_padded_text(
        &mut self,
        mut s: alloc::borrow::Cow<'_, str>,
        val: &DfdlValue,
        props: &ResolvedProperties,
        emit_facet_warnings: bool,
    ) -> DFDLResult<()> {
        let eff_encoding = self.eff_encoding(props);
        if let Some(cb) = self.eff_encoding_char_bits(props) {
            return self.unparse_sub_byte_text(&s, val, props, cb);
        }

        let pad_str = match val {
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
            | DfdlValue::Decimal(_) => props
                .text_number_pad_character()
                .unwrap_or(props.text_pad_char.as_str()),
            DfdlValue::Boolean(_) => props
                .text_boolean_pad_character()
                .unwrap_or(props.text_pad_char.as_str()),
            DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_) => props
                .text_calendar_pad_character()
                .unwrap_or(props.text_pad_char.as_str()),
            _ => props.text_pad_char.as_str(),
        };
        let mut pad_ch = pad_str.chars().next().unwrap_or(' ');
        let mut pad_byte = pad_str.as_bytes().first().copied().unwrap_or(b' ');
        if props.text_pad_kind == crate::schema::ir::TextPadKind::None && props.fill_byte_defined {
            pad_byte = props.fill_byte;
            pad_ch = props.fill_byte as char;
        }

        let is_chars = props.length_units == crate::schema::ir::LengthUnits::Characters;
        let justification = props.text_justification_for_value(val);

        if matches!(
            props.length_kind,
            crate::schema::ir::LengthKind::Delimited
                | crate::schema::ir::LengthKind::Prefixed
                | crate::schema::ir::LengthKind::Pattern
        ) && props.text_pad_kind == crate::schema::ir::TextPadKind::PadChar
            && props.text_output_min_length > 0
        {
            let target_len = props.text_output_min_length;
            if is_chars {
                let char_count = s.chars().count();
                if char_count < target_len {
                    let pad_count = target_len.saturating_sub(char_count);
                    let mut padded = String::with_capacity(s.len().saturating_add(pad_count.saturating_mul(4)));
                    match justification {
                        crate::schema::ir::TextJustification::Right => {
                            for _ in 0..pad_count {
                                padded.push(pad_ch);
                            }
                            padded.push_str(&s);
                        }
                        crate::schema::ir::TextJustification::Center => {
                            let pad_left = pad_count.div_ceil(2);
                            let pad_right = pad_count.checked_div(2).unwrap_or(0);
                            for _ in 0..pad_left {
                                padded.push(pad_ch);
                            }
                            padded.push_str(&s);
                            for _ in 0..pad_right {
                                padded.push(pad_ch);
                            }
                        }
                        _ => {
                            if props.text_trim_kind == crate::schema::ir::TextTrimKind::Head {
                                for _ in 0..pad_count {
                                    padded.push(pad_ch);
                                }
                                padded.push_str(&s);
                            } else {
                                padded.push_str(&s);
                                for _ in 0..pad_count {
                                    padded.push(pad_ch);
                                }
                            }
                        }
                    }
                    s = alloc::borrow::Cow::Owned(padded);
                }
            } else {
                let encoded = crate::encoding::encode_text_string(&s, &eff_encoding);
                let target_bytes = match props.length_units {
                    crate::schema::ir::LengthUnits::Bits => target_len.div_ceil(8),
                    _ => target_len,
                };
                if encoded.len() < target_bytes {
                    let pad_count = target_bytes.saturating_sub(encoded.len());
                    let mut padded_bytes = Vec::with_capacity(encoded.len().saturating_add(pad_count));
                    match justification {
                        crate::schema::ir::TextJustification::Right => {
                            for _ in 0..pad_count {
                                padded_bytes.push(pad_byte);
                            }
                            padded_bytes.extend_from_slice(&encoded);
                        }
                        crate::schema::ir::TextJustification::Center => {
                            let pad_left = pad_count.div_ceil(2);
                            let pad_right = pad_count.checked_div(2).unwrap_or(0);
                            for _ in 0..pad_left {
                                padded_bytes.push(pad_byte);
                            }
                            padded_bytes.extend_from_slice(&encoded);
                            for _ in 0..pad_right {
                                padded_bytes.push(pad_byte);
                            }
                        }
                        _ => {
                            if props.text_trim_kind == crate::schema::ir::TextTrimKind::Head {
                                for _ in 0..pad_count {
                                    padded_bytes.push(pad_byte);
                                }
                                padded_bytes.extend_from_slice(&encoded);
                            } else {
                                padded_bytes.extend_from_slice(&encoded);
                                for _ in 0..pad_count {
                                    padded_bytes.push(pad_byte);
                                }
                            }
                        }
                    }
                    self.writer.write_bytes(&padded_bytes)?;
                    return Ok(());
                }
            }
        }

        if props.length_kind == crate::schema::ir::LengthKind::Explicit {
            if let Some(target_len) = self.resolve_explicit_length(props)? {
                let eff_len = match props.length_units {
                    crate::schema::ir::LengthUnits::Bits => target_len.checked_div(8).unwrap_or(0),
                    _ => target_len,
                };
                if emit_facet_warnings {
                    let facet_warn = if let Some(fl) = props.facets.length {
                        (eff_len != fl).then(|| {
                            alloc::format!(
                                "Schema Definition Warning: Calculated infoset length ({}) is out of range of facet length ({})",
                                eff_len, fl
                            )
                        })
                    } else if let Some(min_l) = props.facets.min_length {
                        (eff_len < min_l).then(|| {
                            alloc::format!(
                                "Schema Definition Warning: Calculated infoset length ({}) is out of range of facet minLength ({})",
                                eff_len, min_l
                            )
                        })
                    } else if let Some(max_l) = props.facets.max_length {
                        (eff_len > max_l).then(|| {
                            alloc::format!(
                                "Schema Definition Warning: Calculated infoset length ({}) is out of range of facet maxLength ({})",
                                eff_len, max_l
                            )
                        })
                    } else {
                        None
                    };
                    if let Some(w) = facet_warn {
                        if !self.warnings.contains(&w) {
                            self.warnings.push(w);
                        }
                    }
                }
                if is_chars {
                    let char_count = s.chars().count();
                    if char_count < target_len {
                        let pad_count = target_len.saturating_sub(char_count);
                        let mut padded = String::with_capacity(s.len().saturating_add(pad_count.saturating_mul(4)));
                        match justification {
                            crate::schema::ir::TextJustification::Right => {
                                for _ in 0..pad_count {
                                    padded.push(pad_ch);
                                }
                                padded.push_str(&s);
                            }
                            crate::schema::ir::TextJustification::Center => {
                                let pad_left = pad_count.div_ceil(2);
                                let pad_right = pad_count.checked_div(2).unwrap_or(0);
                                for _ in 0..pad_left {
                                    padded.push(pad_ch);
                                }
                                padded.push_str(&s);
                                for _ in 0..pad_right {
                                    padded.push(pad_ch);
                                }
                            }
                            _ => {
                                if props.text_trim_kind == crate::schema::ir::TextTrimKind::Head {
                                    for _ in 0..pad_count {
                                        padded.push(pad_ch);
                                    }
                                    padded.push_str(&s);
                                } else {
                                    padded.push_str(&s);
                                    for _ in 0..pad_count {
                                        padded.push(pad_ch);
                                    }
                                }
                            }
                        }
                        let encoded = crate::encoding::encode_text_string(&padded, &eff_encoding);
                        self.writer.write_bytes(&encoded)?;
                    } else if char_count > target_len {
                        let can_truncate = props.truncate_specified_length_string;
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
                        if justification == crate::schema::ir::TextJustification::Center {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                                    char_count,
                                    target_len
                                ),
                            ));
                        }
                        let truncated: String = match justification {
                            crate::schema::ir::TextJustification::Right => {
                                let skip = char_count.saturating_sub(target_len);
                                s.chars().skip(skip).collect()
                            }
                            _ => s.chars().take(target_len).collect(),
                        };
                        let encoded = crate::encoding::encode_text_string(&truncated, &eff_encoding);
                        self.writer.write_bytes(&encoded)?;
                    } else {
                        let encoded = crate::encoding::encode_text_string(&s, &eff_encoding);
                        self.writer.write_bytes(&encoded)?;
                    }
                } else {
                    let encoded = crate::encoding::encode_text_string(&s, &eff_encoding);
                    let target_bytes = match props.length_units {
                        crate::schema::ir::LengthUnits::Bits => target_len.div_ceil(8),
                        _ => target_len,
                    };
                    if encoded.len() < target_bytes {
                        let pad_count = target_bytes.saturating_sub(encoded.len());
                        match justification {
                            crate::schema::ir::TextJustification::Right => {
                                for _ in 0..pad_count {
                                    self.writer.write_bits(pad_byte as u64, 8)?;
                                }
                                self.writer.write_bytes(&encoded)?;
                            }
                            crate::schema::ir::TextJustification::Center => {
                                let pad_left = pad_count.div_ceil(2);
                                let pad_right = pad_count.checked_div(2).unwrap_or(0);
                                for _ in 0..pad_left {
                                    self.writer.write_bits(pad_byte as u64, 8)?;
                                }
                                self.writer.write_bytes(&encoded)?;
                                for _ in 0..pad_right {
                                    self.writer.write_bits(pad_byte as u64, 8)?;
                                }
                            }
                            _ => {
                                if props.text_trim_kind == crate::schema::ir::TextTrimKind::Head {
                                    for _ in 0..pad_count {
                                        self.writer.write_bits(pad_byte as u64, 8)?;
                                    }
                                    self.writer.write_bytes(&encoded)?;
                                } else {
                                    self.writer.write_bytes(&encoded)?;
                                    for _ in 0..pad_count {
                                        self.writer.write_bits(pad_byte as u64, 8)?;
                                    }
                                }
                            }
                        }
                    } else if encoded.len() > target_bytes {
                        let can_truncate = props.truncate_specified_length_string;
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
                        if justification == crate::schema::ir::TextJustification::Center {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                                    encoded.len(),
                                    target_bytes
                                ),
                            ));
                        }
                        let truncated_bytes = match justification {
                            crate::schema::ir::TextJustification::Right => {
                                let skip = encoded.len().saturating_sub(target_bytes);
                                encoded.get(skip..).unwrap_or(&[])
                            }
                            _ => encoded.get(..target_bytes).unwrap_or(&[]),
                        };
                        self.writer.write_bytes(truncated_bytes)?;
                    } else {
                        self.writer.write_bytes(&encoded)?;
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
        props: &ResolvedProperties,
        cb: usize,
    ) -> DFDLResult<()> {
        let eff_encoding = self.eff_encoding(props);
        let mut codes: Vec<u64> = Vec::new();
        for ch in s.chars() {
            let code = match crate::encoding::strict_sub_byte_code(ch, &eff_encoding) {
                Some(c) => c,
                None if props.encoding_error_policy_error => {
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
        if props.length_kind == crate::schema::ir::LengthKind::Explicit {
            if let Some(len) = self.resolve_explicit_length(props)? {
                let target = match props.length_units {
                    crate::schema::ir::LengthUnits::Characters => len,
                    crate::schema::ir::LengthUnits::Bits => len.checked_div(cb).unwrap_or(0),
                    crate::schema::ir::LengthUnits::Bytes => {
                        len.saturating_mul(8).checked_div(cb).unwrap_or(0)
                    }
                };
                if codes.len() > target {
                    let can_truncate = matches!(val, DfdlValue::String(_))
                        && props.truncate_specified_length_string;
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
                    if props.text_string_justification == crate::schema::ir::TextJustification::Center {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                                codes.len(),
                                target
                            ),
                        ));
                    }
                    codes.truncate(target);
                } else {
                    let pad_ch = props.text_pad_char.chars().next().unwrap_or(' ');
                    let pad_code =
                        crate::encoding::strict_sub_byte_code(pad_ch, &eff_encoding).unwrap_or(0);
                    let pad = alloc::vec![pad_code; target.saturating_sub(codes.len())];
                    if props.text_trim_kind == crate::schema::ir::TextTrimKind::Head {
                        codes.splice(0..0, pad);
                    } else {
                        codes.extend(pad);
                    }
                }
            }
        }
        let force_msbf = eff_encoding.is_inherently_msbf();
        let prev_bit_order = self.writer.bit_order();
        if force_msbf {
            self.writer
                .set_bit_order(crate::io::traits::BitOrder::MostSignificantBitFirst);
        }
        let write_res = (|| -> DFDLResult<()> {
            for code in codes {
                self.writer.write_bits(code, cb)?;
            }
            Ok(())
        })();
        if force_msbf {
            self.writer.set_bit_order(prev_bit_order);
        }
        write_res
    }
}

/// Formats a calendar value using implicit XSD/DFDL representation when no `calendarPattern` is given,
/// stripping a trailing timezone only when it equals the schema's defaulted `calendarTimeZone`.
fn implicit_calendar_string(
    s_val: &str,
    val: &DfdlValue,
    props: &ResolvedProperties,
) -> String {
    if let Some(schema_tz_off) = props
        .calendar_time_zone_str()
        .filter(|tz| !tz.is_empty())
        .and_then(crate::kernel::parser::calendar::parse_tz_offset_minutes)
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
            if crate::kernel::parser::calendar::parse_tz_offset_minutes(tz_suffix)
                == Some(schema_tz_off)
            {
                return String::from(prefix);
            }
        }
    }
    alloc::string::ToString::to_string(val)
}
