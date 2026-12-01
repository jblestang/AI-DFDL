//! Scalar conversion of extracted text strings into typed [`DfdlValue`] instances.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlSimpleType, DfdlValue, InfosetBuilder};
use crate::io::traits::ByteSource;
use crate::schema::ir::{ResolvedProperties, TextNumberCheckPolicy};

use super::super::calendar::{CalendarParseOpts, parse_calendar_from_text_with_opts};
use super::super::numbers::{
    convert_big_radix_to_dec, normalize_text_number, parse_flexible_bool,
    parse_flexible_f64_with_props, parse_flexible_int_i64, parse_flexible_uint_u64,
    parse_strict_f64, parse_strict_int_i64, parse_strict_uint_u64, StrictFloatOptions,
};
use super::super::ParserEngine;
use super::zoned::parse_zoned_text_scalar;

impl<'a, S: ByteSource> ParserEngine<'a, S> {
    pub(super) fn decode_text_scalar_value(
        &mut self,
        simple_type: DfdlSimpleType,
        props: &ResolvedProperties,
        raw_val_string: String,
        bytes: Vec<u8>,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<DfdlValue> {
        let raw_val_str = raw_val_string.as_str();

        let pad_char_str = if simple_type.is_numeric() {
            props
                .text_number_pad_character()
                .unwrap_or(&props.text_pad_char)
        } else if matches!(
            simple_type,
            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
        ) {
            props
                .text_calendar_pad_character()
                .unwrap_or(&props.text_pad_char)
        } else if simple_type == DfdlSimpleType::Boolean {
            props
                .text_boolean_pad_character()
                .unwrap_or(&props.text_pad_char)
        } else {
            &props.text_pad_char
        };
        let trim_kind = props.effective_trim_kind(simple_type);
        let val_str = match trim_kind {
            crate::schema::ir::TextTrimKind::None => raw_val_str,
            crate::schema::ir::TextTrimKind::Head => {
                raw_val_str.trim_start_matches(|c: char| pad_char_str.contains(c))
            }
            crate::schema::ir::TextTrimKind::Tail => {
                raw_val_str.trim_end_matches(|c: char| pad_char_str.contains(c))
            }
            crate::schema::ir::TextTrimKind::Both | crate::schema::ir::TextTrimKind::PadChar => {
                raw_val_str.trim_matches(|c: char| pad_char_str.contains(c))
            }
        };

        let check_policy = props.text_number_check_policy;
        let pattern_opt = props.text_number_pattern();

        let eval_dec_sep = match props.text_standard_decimal_separator_prop() {
            Some(prop) if prop.is_expression() => {
                let s = self.evaluate_prop_at(
                    prop,
                    builder,
                    elem_name,
                    Some(&props.in_scope_namespaces),
                )?;
                for ent in &["%NL;", "%WSP+;", "%WSP*;", "%ES;"] {
                    if s.contains(ent) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Property textStandardDecimalSeparator contains disallowed entity '{}' for element '{}'",
                            ent,
                            elem_name.unwrap_or("")
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                let decoded = crate::expr::properties::decode_dfdl_character_entities(&s);
                if decoded.chars().count() != 1 {
                    let msg = alloc::format!(
                        "Schema Definition Error: Length of string must be exactly 1 character for textStandardDecimalSeparator, got '{}'",
                        s
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                Some(decoded)
            }
            _ => None,
        };
        let dec_sep_static = props.text_standard_decimal_separator_str();
        let dec_sep = if let Some(ref d) = eval_dec_sep {
            d.as_str()
        } else if dec_sep_static.is_empty() {
            "."
        } else {
            dec_sep_static
        };

        let eval_grp_sep = match props.text_standard_grouping_separator_prop() {
            Some(prop) if prop.is_expression() => {
                let s = self.evaluate_prop_at(
                    prop,
                    builder,
                    elem_name,
                    Some(&props.in_scope_namespaces),
                )?;
                for ent in &["%NL;", "%WSP+;", "%WSP*;", "%ES;"] {
                    if s.contains(ent) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Property textStandardGroupingSeparator contains disallowed entity '{}' for element '{}'",
                            ent,
                            elem_name.unwrap_or("")
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                let decoded = crate::expr::properties::decode_dfdl_character_entities(&s);
                if decoded.chars().count() != 1 {
                    let msg = alloc::format!(
                        "Schema Definition Error: Length of string must be exactly 1 character for textStandardGroupingSeparator, got '{}'",
                        s
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                Some(decoded)
            }
            _ => None,
        };
        let grp_sep_static = props.text_standard_grouping_separator_str();
        let grp_sep = if let Some(ref g) = eval_grp_sep {
            g.as_str()
        } else if grp_sep_static.is_empty() {
            ","
        } else {
            grp_sep_static
        };

        let base = props.text_standard_base;
        let nan_rep = props.text_standard_nan_rep();
        let inf_rep = props.text_standard_infinity_rep();
        let eval_exp_rep = if self.dynamic_overrides.text_standard_exponent_rep.is_none() {
            match props.text_standard_exponent_rep_prop() {
                Some(exp_prop) if exp_prop.is_expression() => Some(self.evaluate_prop_at(
                    exp_prop,
                    builder,
                    elem_name,
                    Some(&props.in_scope_namespaces),
                )?),
                _ => None,
            }
        } else {
            None
        };
        let exp_rep = eval_exp_rep
            .as_deref()
            .or_else(|| self.eff_exponent_rep(props));
        let ignore_case = props.ignore_case;
        let num_pad_char_str = if props.text_pad_kind == crate::schema::ir::TextPadKind::PadChar {
            props
                .text_number_pad_character()
                .or(Some(&props.text_pad_char))
        } else {
            None
        };

        let pattern_allows_zero_fraction = |pat_opt: Option<&str>| -> bool {
            pat_opt.is_none_or(|p| {
                p.contains(".0") || p.split(';').next().is_some_and(|pos| pos.ends_with('.'))
            })
        };

        let parse_int = |s: &str| -> Option<i64> {
            if base != 10 {
                let clean = s.trim();
                if clean.starts_with('+') || clean.starts_with('-') {
                    return None;
                }
                i64::from_str_radix(clean, base).ok()
            } else if check_policy == TextNumberCheckPolicy::Strict {
                parse_strict_int_i64(s, pattern_opt, dec_sep, grp_sep, num_pad_char_str, trim_kind)
            } else {
                let allow_zero_frac = pattern_allows_zero_fraction(pattern_opt);
                if let Some((is_neg, norm_str)) = normalize_text_number(
                    s,
                    pattern_opt,
                    dec_sep,
                    grp_sep,
                    num_pad_char_str,
                    trim_kind,
                ) {
                    if let Ok(v) = norm_str.parse::<i64>() {
                        return Some(if is_neg { v.checked_neg().unwrap_or(v) } else { v });
                    }
                    if allow_zero_frac {
                        if let Some((int_part, dec_part)) = norm_str.split_once('.') {
                            if dec_part.chars().all(|c| c == '0') {
                                if let Ok(v) = int_part.parse::<i64>() {
                                    return Some(if is_neg { v.checked_neg().unwrap_or(v) } else { v });
                                }
                            }
                        }
                    }
                }
                if pattern_opt.is_some() {
                    None
                } else {
                    parse_flexible_int_i64(s)
                }
            }
        };

        let parse_uint = |s: &str| -> Option<u64> {
            if base != 10 {
                let clean = s.trim();
                if clean.starts_with('+') || clean.starts_with('-') {
                    return None;
                }
                u64::from_str_radix(clean, base).ok()
            } else if check_policy == TextNumberCheckPolicy::Strict {
                parse_strict_uint_u64(s, pattern_opt, dec_sep, grp_sep, num_pad_char_str, trim_kind)
            } else {
                let allow_zero_frac = pattern_allows_zero_fraction(pattern_opt);
                if let Some((is_neg, norm_str)) = normalize_text_number(
                    s,
                    pattern_opt,
                    dec_sep,
                    grp_sep,
                    num_pad_char_str,
                    trim_kind,
                ) {
                    if !is_neg {
                        if let Ok(v) = norm_str.parse::<u64>() {
                            return Some(v);
                        }
                        if allow_zero_frac {
                            if let Some((int_part, dec_part)) = norm_str.split_once('.') {
                                if dec_part.chars().all(|c| c == '0') {
                                    if let Ok(v) = int_part.parse::<u64>() {
                                        return Some(v);
                                    }
                                }
                            }
                        }
                    }
                }
                if pattern_opt.is_some() {
                    None
                } else {
                    parse_flexible_uint_u64(s)
                }
            }
        };
        let parse_float = |s: &str| -> Option<f64> {
            if check_policy == TextNumberCheckPolicy::Strict {
                parse_strict_f64(
                    s,
                    pattern_opt,
                    dec_sep,
                    grp_sep,
                    StrictFloatOptions {
                        nan_rep,
                        inf_rep,
                        exp_rep,
                        ignore_case,
                        pad_char: num_pad_char_str,
                        trim_kind,
                    },
                )
            } else {
                if let Some((is_neg, norm_str)) = normalize_text_number(
                    s,
                    pattern_opt,
                    dec_sep,
                    grp_sep,
                    num_pad_char_str,
                    trim_kind,
                ) {
                    if let Some(mut v) = parse_flexible_f64_with_props(
                        &norm_str,
                        ".",
                        "",
                        nan_rep,
                        inf_rep,
                        exp_rep,
                        ignore_case,
                    ) {
                        if is_neg {
                            v = -v;
                        }
                        return Some(v);
                    }
                }
                let allow_fallback = if pattern_opt.is_some() {
                    let t = s.trim();
                    let matches_rep = |candidate: &str, rep: Option<&str>| {
                        rep.is_some_and(|r| {
                            !r.is_empty()
                                && (candidate == r
                                    || (ignore_case && candidate.eq_ignore_ascii_case(r)))
                        })
                    };
                    let t_nosign = t.strip_prefix('+').or_else(|| t.strip_prefix('-')).unwrap_or(t);
                    matches_rep(t, nan_rep)
                        || matches_rep(t, inf_rep)
                        || matches_rep(t_nosign, inf_rep)
                        || t.eq_ignore_ascii_case("nan")
                        || t == "INF"
                        || t == "+INF"
                        || t == "-INF"
                } else {
                    true
                };
                if allow_fallback {
                    parse_flexible_f64_with_props(
                        s,
                        dec_sep,
                        grp_sep,
                        nan_rep,
                        inf_rep,
                        exp_rep,
                        ignore_case,
                    )
                } else {
                    None
                }
            }
        };

        let normalized_storage = if simple_type.is_numeric() && base == 10 {
            normalize_text_number(
                val_str,
                pattern_opt,
                dec_sep,
                grp_sep,
                num_pad_char_str,
                trim_kind,
            )
            .map(|(is_neg, body)| {
                if is_neg && !body.starts_with('-') {
                    alloc::format!("-{}", body)
                } else {
                    body
                }
            })
        } else {
            None
        };

        let clean_num_str = normalized_storage
            .as_deref()
            .unwrap_or_else(|| val_str.trim());

        if simple_type.is_numeric()
            && base != 10
            && (clean_num_str.starts_with('+') || clean_num_str.starts_with('-'))
        {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Non-base 10 representation cannot contain leading sign: '{}'",
                    clean_num_str
                ),
            ));
        }

        if simple_type.is_numeric() {
            if let Some(zero_reps) = props.text_standard_zero_rep() {
                let zero_candidate = match trim_kind {
                    crate::schema::ir::TextTrimKind::Head => {
                        val_str.trim_start_matches(|c: char| num_pad_char_str.is_some_and(|p| p.contains(c)))
                    }
                    crate::schema::ir::TextTrimKind::Tail => {
                        val_str.trim_end_matches(|c: char| num_pad_char_str.is_some_and(|p| p.contains(c)))
                    }
                    crate::schema::ir::TextTrimKind::Both | crate::schema::ir::TextTrimKind::PadChar => {
                        val_str.trim_matches(|c: char| num_pad_char_str.is_some_and(|p| p.contains(c)))
                    }
                    crate::schema::ir::TextTrimKind::None => val_str,
                };

                // An empty zero-rep list defines no zero representation (DFDL §13.6).
                let is_zero = !zero_reps.trim().is_empty()
                    && (crate::kernel::parser::delimiters::match_dfdl_string_literal_list(
                        zero_reps,
                        zero_candidate,
                        props.ignore_case,
                    ) || crate::kernel::parser::delimiters::match_dfdl_string_literal_list(
                        zero_reps,
                        raw_val_str,
                        props.ignore_case,
                    ));

                if is_zero {
                    let zero_val = match simple_type {
                        DfdlSimpleType::Int => Some(DfdlValue::Int(0)),
                        DfdlSimpleType::Long => Some(DfdlValue::Long(0)),
                        DfdlSimpleType::Short => Some(DfdlValue::Short(0)),
                        DfdlSimpleType::Byte => Some(DfdlValue::Byte(0)),
                        DfdlSimpleType::UnsignedInt => Some(DfdlValue::UnsignedInt(0)),
                        DfdlSimpleType::UnsignedLong => Some(DfdlValue::UnsignedLong(0)),
                        DfdlSimpleType::UnsignedShort => Some(DfdlValue::UnsignedShort(0)),
                        DfdlSimpleType::UnsignedByte => Some(DfdlValue::UnsignedByte(0)),
                        DfdlSimpleType::Float => Some(DfdlValue::Float(0.0)),
                        DfdlSimpleType::Double => Some(DfdlValue::Double(0.0)),
                        DfdlSimpleType::Decimal => {
                            Some(DfdlValue::Decimal(alloc::string::ToString::to_string("0")))
                        }
                        _ => None,
                    };
                    if let Some(val) = zero_val {
                        return Ok(val);
                    }
                }
            }
        }

        if props.text_number_rep == crate::schema::ir::TextNumberRep::Zoned {
            let is_ebcdic = *self.eff_encoding_ref(props) == crate::encoding::EncodingKind::Ebcdic;
            return parse_zoned_text_scalar(simple_type, val_str, pattern_opt, props, is_ebcdic);
        }

        let parse_radix_u128_overflow = |s: &str, type_name: &str| -> Option<DFDLError> {
            if base == 10 {
                return None;
            }
            let clean = s.trim();
            if clean.starts_with('+') || clean.starts_with('-') {
                return None;
            }
            u128::from_str_radix(clean, base).ok().map(|dec_val| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Parsed value {} ({}) out of range for {}", dec_val, clean, type_name),
                )
            })
        };

        let range_err = |val_display: &dyn core::fmt::Display, raw: &str, type_name: &str| -> DFDLError {
            if base != 10 {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Parsed value {} ({}) out of range for {}", val_display, raw.trim(), type_name),
                )
            } else {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parsed value {} out of range for {}", raw, type_name),
                )
            }
        };

        let int_parse_err = |raw: &str, type_name: &str| -> DFDLError {
            if let Some(err) = parse_radix_u128_overflow(raw, type_name) {
                return err;
            }
            let clean = raw.trim();
            if base == 10 {
                if let Some(nan_s) = nan_rep {
                    if !nan_s.is_empty()
                        && (clean == nan_s
                            || (props.ignore_case && clean.eq_ignore_ascii_case(nan_s)))
                    {
                        return DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parse Error: NaN ('{}') is Out of range for {}", clean, type_name),
                        );
                    }
                }
                if let Some(inf_s) = inf_rep {
                    if !inf_s.is_empty() {
                        let stripped_inf = clean
                            .strip_prefix('-')
                            .or_else(|| clean.strip_prefix('+'))
                            .unwrap_or(clean);
                        if stripped_inf == inf_s
                            || (props.ignore_case && stripped_inf.eq_ignore_ascii_case(inf_s))
                        {
                            return DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!(
                                    "Parse Error: Infinity ('{}') is Out of range for {}",
                                    clean, type_name
                                ),
                            );
                        }
                    }
                }
                let digits = clean
                    .strip_prefix('+')
                    .or_else(|| clean.strip_prefix('-'))
                    .unwrap_or(clean);
                if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                    let is_overflow = if type_name.contains("unsigned") {
                        clean.starts_with('-') || digits.parse::<u64>().is_err()
                    } else {
                        clean.parse::<i64>().is_err()
                    };
                    if is_overflow {
                        return DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parse Error: Parsed value {} is Out of Range for {}", clean, type_name),
                        );
                    }
                }
            }
            if clean.is_empty() {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse {} from text: (empty string)", type_name),
                )
            } else if base != 10 {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Unable to parse {} from text: '{}' in base-{} (invalid characters)",
                        type_name, clean, base
                    ),
                )
            } else {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse {} from text: {}", type_name, clean),
                )
            }
        };

        match simple_type {
            DfdlSimpleType::Int => {
                let v = match parse_int(val_str) {
                    Some(v) => v,
                    None => return Err(int_parse_err(val_str, "xs:int")),
                };
                let val_i32 = i32::try_from(v).map_err(|_| range_err(&v, val_str, "xs:int"))?;
                Ok(DfdlValue::Int(val_i32))
            }
            DfdlSimpleType::Long => {
                let v = match parse_int(val_str) {
                    Some(v) => v,
                    None => return Err(int_parse_err(val_str, "xs:long")),
                };
                Ok(DfdlValue::Long(v))
            }
            DfdlSimpleType::Short => {
                let v = match parse_int(val_str) {
                    Some(v) => v,
                    None => return Err(int_parse_err(val_str, "xs:short")),
                };
                let val_i16 = i16::try_from(v).map_err(|_| range_err(&v, val_str, "xs:short"))?;
                Ok(DfdlValue::Short(val_i16))
            }
            DfdlSimpleType::Byte => {
                let v = match parse_int(val_str) {
                    Some(v) => v,
                    None => return Err(int_parse_err(val_str, "xs:byte")),
                };
                let val_i8 = i8::try_from(v).map_err(|_| range_err(&v, val_str, "xs:byte"))?;
                Ok(DfdlValue::Byte(val_i8))
            }
            DfdlSimpleType::UnsignedInt => {
                if val_str.trim().starts_with('-') || clean_num_str.starts_with('-') {
                    let disp = if clean_num_str.starts_with('-') {
                        clean_num_str
                    } else {
                        val_str.trim()
                    };
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Parsed value {} out of range for xs:unsignedInt: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                            disp
                        ),
                    ));
                }
                let v = match parse_uint(val_str) {
                    Some(v) => v,
                    None => return Err(int_parse_err(val_str, "xs:unsignedInt")),
                };
                let val_u32 = u32::try_from(v).map_err(|_| {
                    if base != 10 {
                        range_err(&v, val_str, "xs:unsignedInt")
                    } else {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parsed value {} out of range for xs:unsignedInt (xs:unsignedLong or xs:long or a subtype of those)",
                                val_str.trim()
                            ),
                        )
                    }
                })?;
                Ok(DfdlValue::UnsignedInt(val_u32))
            }
            DfdlSimpleType::UnsignedLong => {
                if val_str.trim().starts_with('-') || clean_num_str.starts_with('-') {
                    let disp = if clean_num_str.starts_with('-') {
                        clean_num_str
                    } else {
                        val_str.trim()
                    };
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Parsed value {} out of range for xs:unsignedLong: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                            disp
                        ),
                    ));
                }
                let v = match parse_uint(val_str) {
                    Some(v) => v,
                    None => return Err(int_parse_err(val_str, "xs:unsignedLong")),
                };
                Ok(DfdlValue::UnsignedLong(v))
            }
            DfdlSimpleType::UnsignedShort => {
                if val_str.trim().starts_with('-') || clean_num_str.starts_with('-') {
                    let disp = if clean_num_str.starts_with('-') {
                        clean_num_str
                    } else {
                        val_str.trim()
                    };
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Parsed value {} out of range for xs:unsignedShort: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                            disp
                        ),
                    ));
                }
                let v = match parse_uint(val_str) {
                    Some(v) => v,
                    None => return Err(int_parse_err(val_str, "xs:unsignedShort")),
                };
                let val_u16 = u16::try_from(v).map_err(|_| {
                    if base != 10 {
                        range_err(&v, val_str, "xs:unsignedShort")
                    } else {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parsed value {} out of range for xs:unsignedShort (xs:unsignedLong or xs:long or a subtype of those)",
                                val_str.trim()
                            ),
                        )
                    }
                })?;
                Ok(DfdlValue::UnsignedShort(val_u16))
            }
            DfdlSimpleType::UnsignedByte => {
                if val_str.trim().starts_with('-') || clean_num_str.starts_with('-') {
                    let disp = if clean_num_str.starts_with('-') {
                        clean_num_str
                    } else {
                        val_str.trim()
                    };
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Parsed value {} out of range for xs:unsignedByte: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                            disp
                        ),
                    ));
                }
                let v = match parse_uint(val_str) {
                    Some(v) => v,
                    None => return Err(int_parse_err(val_str, "xs:unsignedByte")),
                };
                let val_u8 = u8::try_from(v).map_err(|_| {
                    if base != 10 {
                        range_err(&v, val_str, "xs:unsignedByte")
                    } else {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parsed value {} out of range for xs:unsignedByte (xs:unsignedLong or xs:long or a subtype of those)",
                                val_str.trim()
                            ),
                        )
                    }
                })?;
                Ok(DfdlValue::UnsignedByte(val_u8))
            }
            DfdlSimpleType::Boolean => {
                let bool_pad = props
                    .text_boolean_pad_character()
                    .unwrap_or(&props.text_pad_char);
                let trimmed = match trim_kind {
                    crate::schema::ir::TextTrimKind::None => val_str.trim(),
                    crate::schema::ir::TextTrimKind::Head => {
                        val_str.trim_start_matches(|c: char| bool_pad.contains(c)).trim()
                    }
                    crate::schema::ir::TextTrimKind::Tail => {
                        val_str.trim_end_matches(|c: char| bool_pad.contains(c)).trim()
                    }
                    crate::schema::ir::TextTrimKind::Both | crate::schema::ir::TextTrimKind::PadChar => {
                        val_str.trim_matches(|c: char| bool_pad.contains(c)).trim()
                    }
                };
                let matches_rep = |candidate: &str, rep_list: &str| -> bool {
                    for rep in rep_list.split_whitespace() {
                        let decoded = crate::expr::properties::decode_dfdl_character_entities(rep);
                        if props.ignore_case {
                            if candidate.eq_ignore_ascii_case(rep)
                                || candidate.eq_ignore_ascii_case(&decoded)
                            {
                                return true;
                            }
                        } else if candidate == rep || candidate == decoded {
                            return true;
                        }
                    }
                    false
                };

                let fallback_true = if self.dynamic_overrides.text_boolean_true_rep.is_none() {
                    match props.text_boolean_true_rep_prop() {
                        Some(p) if p.is_expression() => Some(self.evaluate_prop_cow(
                            p,
                            builder,
                            elem_name,
                            Some(&props.in_scope_namespaces),
                        )?),
                        _ => None,
                    }
                } else {
                    None
                };
                let fallback_false = if self.dynamic_overrides.text_boolean_false_rep.is_none() {
                    match props.text_boolean_false_rep_prop() {
                        Some(p) if p.is_expression() => Some(self.evaluate_prop_cow(
                            p,
                            builder,
                            elem_name,
                            Some(&props.in_scope_namespaces),
                        )?),
                        _ => None,
                    }
                } else {
                    None
                };
                let true_rep_opt = fallback_true
                    .as_deref()
                    .or_else(|| self.eff_bool_true_rep(props));
                let false_rep_opt = fallback_false
                    .as_deref()
                    .or_else(|| self.eff_bool_false_rep(props));
                let is_true = if let Some(true_rep) = true_rep_opt {
                    if matches_rep(trimmed, true_rep) {
                        Some(true)
                    } else if let Some(false_rep) = false_rep_opt {
                        if matches_rep(trimmed, false_rep) {
                            Some(false)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else if let Some(false_rep) = false_rep_opt {
                    if matches_rep(trimmed, false_rep) {
                        Some(false)
                    } else {
                        None
                    }
                } else {
                    None
                };

                is_true
                    .or_else(|| parse_flexible_bool(trimmed))
                    .map(DfdlValue::Boolean)
                    .ok_or_else(|| {
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Parse Error: Unable to parse xs:boolean from text",
                        )
                    })
            }
            DfdlSimpleType::Float => parse_float(val_str)
                .map(|v| DfdlValue::Float(v as f32))
                .ok_or_else(|| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Unable to parse xs:float from text: '{}'", val_str),
                    )
                }),
            DfdlSimpleType::Double => parse_float(val_str)
                .map(DfdlValue::Double)
                .ok_or_else(|| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Unable to parse xs:double from text: '{}'", val_str),
                    )
                }),
            DfdlSimpleType::String => {
                if val_str.len() == raw_val_string.len() {
                    Ok(DfdlValue::String(raw_val_string))
                } else {
                    Ok(DfdlValue::String(alloc::string::ToString::to_string(val_str)))
                }
            }
            DfdlSimpleType::HexBinary => {
                if let Ok(s) = crate::encoding::decode_text_bytes(&bytes, self.eff_encoding_ref(props)) {
                    let trimmed = s.trim();
                    if !trimmed.is_empty()
                        && trimmed.len().checked_rem(2) == Some(0)
                        && trimmed.chars().all(|c| c.is_ascii_hexdigit())
                    {
                        let mut parsed_bytes = Vec::with_capacity(trimmed.len().checked_div(2).unwrap_or(0));
                        let b_arr = trimmed.as_bytes();
                        for i in (0..b_arr.len()).step_by(2) {
                            if let (Some(&b1), Some(&b2)) = (b_arr.get(i), b_arr.get(i.saturating_add(1))) {
                                if let (Some(h1), Some(h2)) =
                                    ((b1 as char).to_digit(16), (b2 as char).to_digit(16))
                                {
                                    parsed_bytes.push(((h1 << 4) | h2) as u8);
                                }
                            }
                        }
                        Ok(DfdlValue::HexBinary(parsed_bytes))
                    } else {
                        Ok(DfdlValue::HexBinary(bytes))
                    }
                } else {
                    Ok(DfdlValue::HexBinary(bytes))
                }
            }
            DfdlSimpleType::DateTime | DfdlSimpleType::Date | DfdlSimpleType::Time => {
                if let Some(lang_prop) = props.calendar_language_prop() {
                    let eval_lang = self.evaluate_prop_at(
                        lang_prop,
                        builder,
                        elem_name,
                        Some(&props.in_scope_namespaces),
                    )?;
                    crate::kernel::parser::calendar::validate_calendar_language_syntax(&eval_lang)?;
                }
                let cal_pad_str = props
                    .text_calendar_pad_character()
                    .unwrap_or(&props.text_pad_char);
                let eval_cal_pat = if let Some(pat_prop) = props.calendar_pattern_prop() {
                    Some(self.evaluate_prop_at(
                        pat_prop,
                        builder,
                        elem_name,
                        Some(&props.in_scope_namespaces),
                    )?)
                } else {
                    None
                };
                let eval_cal_tz = if let Some(tz_prop) = props.calendar_time_zone_prop() {
                    Some(self.evaluate_prop_at(
                        tz_prop,
                        builder,
                        elem_name,
                        Some(&props.in_scope_namespaces),
                    )?)
                } else {
                    None
                };
                let pat = eval_cal_pat.as_deref();
                let opts = CalendarParseOpts {
                    default_tz: eval_cal_tz.as_deref().or_else(|| props.calendar_time_zone_str()),
                    days_in_first_week: props.calendar_days_in_first_week(),
                    century_start: props.calendar_century_start(),
                };
                let parsed = parse_calendar_from_text_with_opts(
                    val_str,
                    pat,
                    Some(cal_pad_str),
                    trim_kind,
                    simple_type,
                    props.calendar_check_policy(),
                    props.calendar_first_day_of_week(),
                    opts,
                )?;
                match simple_type {
                    DfdlSimpleType::DateTime => Ok(DfdlValue::DateTime(parsed)),
                    DfdlSimpleType::Date => Ok(DfdlValue::Date(parsed)),
                    _ => Ok(DfdlValue::Time(parsed)),
                }
            }
            DfdlSimpleType::Decimal => {
                let raw = val_str.trim();
                let has_vp = pattern_opt.is_some_and(|p| p.contains(['V', 'v', 'P', 'p']));
                if has_vp && (raw.contains('.') || (!dec_sep.is_empty() && raw.contains(dec_sep))) {
                    let msg = alloc::format!(
                        "Parse Error: Unable to parse xs:decimal from text: '{}': explicit decimal separator not permitted with virtual decimal point pattern",
                        raw
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                }
                let (norm, is_neg) = if base == 10 {
                    let num_pad_str = props
                        .text_number_pad_character()
                        .unwrap_or(&props.text_pad_char);
                    if let Some((neg, norm_str)) = normalize_text_number(
                        raw,
                        pattern_opt,
                        dec_sep,
                        grp_sep,
                        Some(num_pad_str),
                        trim_kind,
                    ) {
                        (norm_str, neg)
                    } else {
                        let type_label = if props.facets.min_inclusive.as_deref() == Some("0")
                            || (props.facets.fraction_digits == Some(0)
                                && props
                                    .facets
                                    .min_inclusive
                                    .as_deref()
                                    .is_some_and(|m| m.trim().parse::<i128>().is_ok_and(|v| v >= 0)))
                        {
                            "xs:nonNegativeInteger"
                        } else if props.facets.fraction_digits == Some(0) {
                            "xs:integer"
                        } else {
                            "xs:decimal"
                        };
                        let msg = if raw.is_empty() {
                            alloc::format!(
                                "Parse Error: Unable to parse {} from text: '' (empty string)",
                                type_label
                            )
                        } else {
                            alloc::format!("Parse Error: {}: Unable to parse '{}'", type_label, raw)
                        };
                        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                    }
                } else {
                    let clean = if !grp_sep.is_empty() && raw.contains(grp_sep) {
                        raw.replace(grp_sep, "")
                    } else {
                        alloc::string::ToString::to_string(raw)
                    };
                    let norm = if !dec_sep.is_empty() && dec_sep != "." && clean.contains(dec_sep) {
                        clean.replace(dec_sep, ".")
                    } else {
                        clean
                    };
                    let is_neg = norm.starts_with('-');
                    (norm, is_neg)
                };

                let norm = if base != 10 && has_vp && !norm.contains('.') {
                    let pat = pattern_opt.unwrap_or("");
                    crate::kernel::parser::numbers::apply_virtual_decimal_and_scaling(&norm, pat)
                } else {
                    norm
                };

                if check_policy == TextNumberCheckPolicy::Strict {
                    if let Some(pat) = pattern_opt {
                        let parts: Vec<&str> = pat.split(';').collect();
                        if let Some(first_part) = parts.first() {
                            let (_, _, pos_grp, _) = crate::kernel::parser::numbers::extract_pattern_affixes(first_part);
                            if let Some(grp_size) = pos_grp {
                                let (int_part, _) = if let Some(idx) = norm.find('.') {
                                    (&norm[..idx], Some(&norm[idx.saturating_add(1)..]))
                                } else {
                                    (norm.as_str(), None)
                                };
                                let int_clean = int_part.trim_start_matches('+').trim_start_matches('-');
                                if crate::kernel::parser::numbers::validate_and_clean_integer_grouping(int_clean, grp_sep, Some(grp_size)).is_none() {
                                    let msg = alloc::format!("Parse Error: xs:decimal: Invalid grouping in strict mode for '{}'", raw);
                                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                                }
                            } else if !grp_sep.is_empty() && raw.contains(grp_sep) {
                                let msg = alloc::format!("Parse Error: xs:decimal: Grouping separator '{}' present but grouping not defined in pattern '{}'", grp_sep, first_part);
                                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                            }
                        }
                    }
                }

                if !props.decimal_signed && is_neg {
                    let msg = if props.facets.min_inclusive.as_deref() == Some("0") {
                        alloc::format!(
                            "Parse Error: xs:nonNegativeInteger: Out of Range (out of range '{}': negative value not allowed when dfdl:decimalSigned is 'no')",
                            raw
                        )
                    } else {
                        alloc::format!(
                            "Parse Error: xs:decimal: Out of Range (negative decimal '{}' not allowed when dfdl:decimalSigned is 'no')",
                            raw
                        )
                    };
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                }

                let stripped = norm
                    .strip_prefix('+')
                    .or_else(|| norm.strip_prefix('-'))
                    .unwrap_or(&norm);

                let dec_type_label = if props.facets.fraction_digits == Some(0) {
                    if props.facets.min_inclusive.as_deref() == Some("0") {
                        "xs:nonNegativeInteger"
                    } else if props.facets.min_exclusive.as_deref() == Some("0") {
                        "xs:positiveInteger"
                    } else if props.facets.max_inclusive.as_deref() == Some("0") {
                        "xs:nonPositiveInteger"
                    } else if props.facets.max_exclusive.as_deref() == Some("0") {
                        "xs:negativeInteger"
                    } else {
                        "xs:integer"
                    }
                } else {
                    "xs:decimal"
                };

                if stripped.is_empty() {
                    let msg = if raw.is_empty() {
                        alloc::format!(
                            "Parse Error: Unable to parse {} from text: '' (empty string)",
                            dec_type_label
                        )
                    } else {
                        alloc::format!("Parse Error: {}: Unable to parse '{}'", dec_type_label, raw)
                    };
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                }

                if base != 10 {
                    let digits = stripped;
                    let dec_str = if let Ok(v) = u128::from_str_radix(digits, base) {
                        alloc::format!("{}", v)
                    } else {
                        convert_big_radix_to_dec(digits, base)?
                    };
                    if is_neg {
                        Ok(DfdlValue::Decimal(alloc::format!("-{}", dec_str)))
                    } else {
                        Ok(DfdlValue::Decimal(dec_str))
                    }
                } else {
                    let mut parts = stripped.split('.');
                    let int_part = parts.next().unwrap_or("");
                    let frac_part = parts.next();
                    let has_more_dots = parts.next().is_some();
                    let valid_digits = !has_more_dots
                        && (int_part.is_empty() || int_part.chars().all(|c| c.is_ascii_digit()))
                        && frac_part
                            .is_none_or(|f| !f.is_empty() && f.chars().all(|c| c.is_ascii_digit()))
                        && (!int_part.is_empty() || frac_part.is_some_and(|f| !f.is_empty()));

                    if !valid_digits {
                        let msg = alloc::format!(
                            "Parse Error: Unable to parse value '{}' for {} (xs:decimal or xs:integer)",
                            raw, dec_type_label
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                    }

                    // Integer types: an all-zero fraction (e.g. "5.000") is the same integer.
                    let zero_fraction = frac_part.is_none_or(|f| f.chars().all(|c| c == '0'));
                    if props.facets.fraction_digits == Some(0)
                        && (frac_part.is_some() || norm.contains('.'))
                        && !zero_fraction
                    {
                        let msg = alloc::format!(
                            "Parse Error: {}: Unable to parse '{}' (xs:integer)",
                            dec_type_label, raw
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                    }
                    let norm = if props.facets.fraction_digits == Some(0) && frac_part.is_some() {
                        let int_only = norm.split('.').next().unwrap_or("");
                        alloc::string::ToString::to_string(int_only)
                    } else {
                        norm
                    };

                    if props.facets.min_inclusive.as_deref() == Some("0")
                        && (is_neg || norm.starts_with('-'))
                    {
                        let msg = alloc::format!(
                            "Parse Error: nonNegativeInteger: Out of Range '{}'",
                            raw
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                    }

                    let final_dec = if is_neg && !norm.starts_with('-') {
                        alloc::format!("-{}", norm)
                    } else {
                        norm
                    };
                    Ok(DfdlValue::Decimal(final_dec))
                }
            }
        }
    }
}
