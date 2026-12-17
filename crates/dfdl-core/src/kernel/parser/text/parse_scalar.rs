//! Scalar conversion of extracted text strings into typed [`DfdlValue`] instances.
//!
//! Normative reference: [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163), [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165), [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171), [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176).

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlSimpleType, DfdlValue, InfosetBuilder};
use crate::schema::semantic::CompiledNumberPattern;
use crate::schema::semantic::{SemanticSchema, SemanticTerm, TextFormatPlan};
use crate::schema::types::{LengthUnits, TextNumberCheckPolicy, TextNumberRep, TextPadKind, TextTrimKind};

use super::super::calendar::{parse_calendar_from_text_with_compiled_opts, CalendarParseOpts};
use super::super::numbers::{
    convert_big_radix_to_dec, normalize_text_number_with_compiled,
    parse_flexible_float_with_props, parse_lax_decimal_int_i64_with_exp,
    parse_lax_decimal_uint_u64_with_exp, parse_strict_float_with_compiled,
    parse_strict_int_i64_with_compiled, parse_strict_uint_u64_with_compiled,
    resolve_compiled_pattern, resolve_pattern_affixes_and_sign_compiled, ParsedFloat,
    StrictFloatOptions,
};
use super::super::ParserEngine;
use super::zoned::parse_zoned_text_scalar;

pub(super) struct TextScalarPayload {
    pub(super) raw_val_string: String,
    pub(super) bytes: Vec<u8>,
    pub(super) already_trimmed: bool,
}

struct TextNumberEvalCtx<'a> {
    schema: &'a SemanticSchema,
    term: &'a SemanticTerm,
    text_fmt: Option<&'a TextFormatPlan>,
    check_policy: TextNumberCheckPolicy,
    trim_kind: TextTrimKind,
    pattern_opt: Option<&'a str>,
    compiled_pat_opt: Option<&'a CompiledNumberPattern>,
    base: u32,
    dec_sep: Cow<'a, str>,
    grp_sep: Cow<'a, str>,
    exp_rep: Option<Cow<'a, str>>,
    nan_rep: Option<&'a str>,
    inf_rep: Option<&'a str>,
    ignore_case: bool,
    num_pad_char_str: Option<&'a str>,
    allow_zero_frac: bool,
    normalized_storage: Option<String>,
    raw_val_str: &'a str,
}

fn trim_scalar_text<'a>(
    raw_val_str: &'a str,
    simple_type: DfdlSimpleType,
    schema: &SemanticSchema,
    term: &SemanticTerm,
    already_trimmed: bool,
    trim_kind: TextTrimKind,
) -> &'a str {
    let pad_char_str = super::pad_char_for_type(simple_type, schema, term);
    let pad_raw_byte = crate::expr::properties::parse_raw_byte_entity(pad_char_str);
    if already_trimmed || pad_raw_byte.is_some() {
        return raw_val_str;
    }
    let trimmed = match trim_kind {
        TextTrimKind::None => raw_val_str,
        TextTrimKind::Head => raw_val_str.trim_start_matches(|c: char| pad_char_str.contains(c)),
        TextTrimKind::Tail => raw_val_str.trim_end_matches(|c: char| pad_char_str.contains(c)),
        TextTrimKind::Both | TextTrimKind::PadChar => {
            raw_val_str.trim_matches(|c: char| pad_char_str.contains(c))
        }
    };
    let zero_pad = pad_raw_byte.map_or_else(|| pad_char_str.contains('0'), |rb| rb == b'0');
    if simple_type.is_numeric()
        && trimmed.is_empty()
        && !raw_val_str.is_empty()
        && zero_pad
        && raw_val_str.bytes().all(|b| b == b'0')
    {
        "0"
    } else {
        trimmed
    }
}

fn parse_unsigned_as_i64(is_neg: bool, int_str: &str) -> Option<i64> {
    let abs_val = int_str.parse::<u64>().ok()?;
    if is_neg {
        let max_neg = (i64::MAX as u64).saturating_add(1);
        if abs_val > max_neg {
            None
        } else if abs_val == max_neg {
            Some(i64::MIN)
        } else {
            (abs_val as i64).checked_neg()
        }
    } else if abs_val > i64::MAX as u64 {
        None
    } else {
        Some(abs_val as i64)
    }
}

impl<'a> TextNumberEvalCtx<'a> {
    fn clean_num_str<'b>(&'b self, val_str: &'b str) -> &'b str {
        self.normalized_storage
            .as_deref()
            .unwrap_or_else(|| val_str.trim())
    }

    fn exp_rep_ref(&self) -> Option<&str> {
        self.exp_rep.as_deref()
    }

    fn parse_int(&self, s: &str) -> Option<i64> {
        if self.base != 10 {
            let clean = if self.check_policy == TextNumberCheckPolicy::Strict {
                s
            } else {
                s.trim()
            };
            if clean.starts_with('+') || clean.starts_with('-') {
                return None;
            }
            return i64::from_str_radix(clean, self.base).ok();
        }
        if self.check_policy == TextNumberCheckPolicy::Strict {
            return parse_strict_int_i64_with_compiled(
                s,
                self.pattern_opt,
                self.compiled_pat_opt,
                &self.dec_sep,
                &self.grp_sep,
                self.num_pad_char_str,
                self.trim_kind,
                self.exp_rep_ref(),
                self.ignore_case,
            );
        }
        if let Some((is_neg, mut norm_str)) = normalize_text_number_with_compiled(
            s,
            self.pattern_opt,
            self.compiled_pat_opt,
            &self.dec_sep,
            &self.grp_sep,
            self.num_pad_char_str,
            self.trim_kind,
            false,
            self.exp_rep_ref(),
            self.ignore_case,
        ) {
            if norm_str.contains('E') {
                norm_str = crate::kernel::parser::rounding::expand_exponent_checked(&norm_str, 20)?;
            }
            if let Some(v) = parse_unsigned_as_i64(is_neg, &norm_str) {
                return Some(v);
            }
            if self.allow_zero_frac {
                if let Some((int_part, dec_part)) = norm_str.split_once('.') {
                    if !int_part.is_empty() && dec_part.chars().all(|c| c == '0') {
                        if let Some(v) = parse_unsigned_as_i64(is_neg, int_part) {
                            return Some(v);
                        }
                    }
                }
            }
        }
        if self.pattern_opt.is_some() {
            None
        } else {
            parse_lax_decimal_int_i64_with_exp(
                s,
                &self.dec_sep,
                &self.grp_sep,
                self.exp_rep_ref(),
                self.ignore_case,
            )
        }
    }

    fn parse_uint(&self, s: &str) -> Option<u64> {
        if self.base != 10 {
            let clean = if self.check_policy == TextNumberCheckPolicy::Strict {
                s
            } else {
                s.trim()
            };
            if clean.starts_with('+') || clean.starts_with('-') {
                return None;
            }
            return u64::from_str_radix(clean, self.base).ok();
        }
        if self.check_policy == TextNumberCheckPolicy::Strict {
            return parse_strict_uint_u64_with_compiled(
                s,
                self.pattern_opt,
                self.compiled_pat_opt,
                &self.dec_sep,
                &self.grp_sep,
                self.num_pad_char_str,
                self.trim_kind,
                self.exp_rep_ref(),
                self.ignore_case,
            );
        }
        if let Some((is_neg, mut norm_str)) = normalize_text_number_with_compiled(
            s,
            self.pattern_opt,
            self.compiled_pat_opt,
            &self.dec_sep,
            &self.grp_sep,
            self.num_pad_char_str,
            self.trim_kind,
            false,
            self.exp_rep_ref(),
            self.ignore_case,
        ) {
            if norm_str.contains('E') {
                norm_str = crate::kernel::parser::rounding::expand_exponent_checked(&norm_str, 20)?;
            }
            if let Ok(v) = norm_str.parse::<u64>() {
                if !is_neg || v == 0 {
                    return Some(v);
                }
            }
            if self.allow_zero_frac {
                if let Some((int_part, dec_part)) = norm_str.split_once('.') {
                    if !int_part.is_empty() && dec_part.chars().all(|c| c == '0') {
                        if let Ok(v) = int_part.parse::<u64>() {
                            if !is_neg || v == 0 {
                                return Some(v);
                            }
                        }
                    }
                }
            }
        }
        if self.pattern_opt.is_some() {
            None
        } else {
            parse_lax_decimal_uint_u64_with_exp(
                s,
                &self.dec_sep,
                &self.grp_sep,
                self.exp_rep_ref(),
                self.ignore_case,
            )
        }
    }

    fn parse_float(&self, s: &str) -> Option<ParsedFloat> {
        if self.check_policy == TextNumberCheckPolicy::Strict {
            return parse_strict_float_with_compiled(
                s,
                self.pattern_opt,
                self.compiled_pat_opt,
                &self.dec_sep,
                &self.grp_sep,
                StrictFloatOptions {
                    nan_rep: self.nan_rep,
                    inf_rep: self.inf_rep,
                    exp_rep: self.exp_rep_ref(),
                    ignore_case: self.ignore_case,
                    pad_char: self.num_pad_char_str,
                    trim_kind: self.trim_kind,
                },
            );
        }
        let clean_lax = {
            let mut c = s.trim();
            if self.trim_kind != TextTrimKind::None {
                if let Some(pad) = self.num_pad_char_str.filter(|p| !p.is_empty()) {
                    c = super::super::numbers::trim_pad_directional(c, pad, self.trim_kind);
                    c = c.trim();
                }
            }
            c
        };
        let eq_nan_rep = |candidate: &str, r: &str| {
            !r.is_empty()
                && (candidate == r
                    || (self.ignore_case
                        && crate::expr::properties::entities::eq_ignore_case(candidate, r)))
        };
        let is_bare_nan = match self.nan_rep {
            Some(r) => eq_nan_rep(clean_lax, r),
            None => eq_nan_rep(clean_lax, "NaN"),
        };
        if is_bare_nan {
            return Some(ParsedFloat::NaN);
        }
        if let Some(c_pat) = self.compiled_pat_opt {
            let had_ws = super::super::numbers::has_outer_whitespace(s);
            let dir_untrimmed = if self.trim_kind != TextTrimKind::None {
                if let Some(pad) = self.num_pad_char_str.filter(|p| !p.is_empty()) {
                    super::super::numbers::trim_pad_directional(s, pad, self.trim_kind)
                } else {
                    s
                }
            } else {
                s
            };
            let m_opt = if had_ws && c_pat.any_affix_has_whitespace {
                resolve_pattern_affixes_and_sign_compiled(
                    dir_untrimmed,
                    c_pat,
                    had_ws,
                    self.trim_kind,
                    self.num_pad_char_str,
                    false,
                )
                .filter(|m| !m.body_str.trim().starts_with(['+', '-']))
                .or_else(|| {
                    resolve_pattern_affixes_and_sign_compiled(
                        clean_lax,
                        c_pat,
                        false,
                        self.trim_kind,
                        self.num_pad_char_str,
                        false,
                    )
                })
            } else {
                resolve_pattern_affixes_and_sign_compiled(
                    clean_lax,
                    c_pat,
                    false,
                    self.trim_kind,
                    self.num_pad_char_str,
                    false,
                )
            };
            if let Some(m) = m_opt {
                if let Some(special) = super::super::numbers::match_special_inf_nan(
                    m.body_str.trim(),
                    self.nan_rep,
                    self.inf_rep,
                    self.ignore_case,
                    false,
                    true,
                    false,
                ) {
                    return Some(match special {
                        ParsedFloat::PosInf if m.is_neg => ParsedFloat::NegInf,
                        other => other,
                    });
                }
            }
        } else if let Some(special) = super::super::numbers::match_special_inf_nan(
            clean_lax,
            self.nan_rep,
            self.inf_rep,
            self.ignore_case,
            false,
            true,
            true,
        ) {
            return Some(special);
        }
        if let Some((is_neg, norm_str)) = normalize_text_number_with_compiled(
            s,
            self.pattern_opt,
            self.compiled_pat_opt,
            &self.dec_sep,
            &self.grp_sep,
            self.num_pad_char_str,
            self.trim_kind,
            false,
            self.exp_rep_ref(),
            self.ignore_case,
        ) {
            // `norm_str` already normalized `exp_rep` -> `'E'`; do not pass `exp_rep` again.
            // NaN never takes pattern affixes or signs (bare NaN checked above).
            if let Some(pf) = parse_flexible_float_with_props(
                &norm_str,
                ".",
                "",
                self.nan_rep,
                self.inf_rep,
                None,
                self.ignore_case,
            ) {
                if !matches!(pf, ParsedFloat::NaN) {
                    return Some(match pf {
                        ParsedFloat::Finite { is_neg: n, repr } => ParsedFloat::Finite {
                            is_neg: is_neg ^ n,
                            repr,
                        },
                        ParsedFloat::PosInf if is_neg => ParsedFloat::NegInf,
                        ParsedFloat::NegInf if is_neg => ParsedFloat::PosInf,
                        other => other,
                    });
                }
            }
        }
        if self.pattern_opt.is_none() {
            parse_flexible_float_with_props(
                s,
                &self.dec_sep,
                &self.grp_sep,
                self.nan_rep,
                self.inf_rep,
                self.exp_rep_ref(),
                self.ignore_case,
            )
        } else {
            None
        }
    }

    fn parse_radix_u128_overflow(&self, s: &str, type_name: &str) -> Option<DFDLError> {
        if self.base == 10 {
            return None;
        }
        let clean = if self.check_policy == TextNumberCheckPolicy::Strict {
            s
        } else {
            s.trim()
        };
        if clean.starts_with('+') || clean.starts_with('-') || clean.is_empty() {
            return None;
        }
        if let Ok(dec_val) = u128::from_str_radix(clean, self.base) {
            return Some(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Parsed value {} ({}) out of range for {}",
                    dec_val, clean, type_name
                ),
            ));
        }
        if clean.chars().all(|c| c.is_digit(self.base)) {
            if let Ok(dec_val) = convert_big_radix_to_dec(clean, self.base) {
                return Some(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Parsed value {} ({}) out of range for {}",
                        dec_val, clean, type_name
                    ),
                ));
            }
        }
        None
    }

    fn range_err(&self, val_display: &dyn core::fmt::Display, raw: &str, type_name: &str) -> DFDLError {
        if self.base != 10 {
            DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Parsed value {} ({}) out of range for {}",
                    val_display,
                    raw.trim(),
                    type_name
                ),
            )
        } else {
            DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parsed value {} out of range for {}", raw, type_name),
            )
        }
    }

    fn int_parse_err(&self, raw: &str, type_name: &str) -> DFDLError {
        if let Some(err) = self.parse_radix_u128_overflow(raw, type_name) {
            return err;
        }
        let clean = raw.trim();
        if self.base == 10 {
            if let Some(nan_s) = self.nan_rep {
                if !nan_s.is_empty()
                    && (clean == nan_s
                        || (self.ignore_case && clean.eq_ignore_ascii_case(nan_s)))
                {
                    return DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: NaN ('{}') is Out of range for {}",
                            clean, type_name
                        ),
                    );
                }
            }
            if let Some(inf_s) = self.inf_rep {
                if !inf_s.is_empty() {
                    let stripped_inf = clean
                        .strip_prefix('-')
                        .or_else(|| clean.strip_prefix('+'))
                        .unwrap_or(clean);
                    if stripped_inf == inf_s
                        || (self.ignore_case && stripped_inf.eq_ignore_ascii_case(inf_s))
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
                        &alloc::format!(
                            "Parse Error: Parsed value {} is Out of Range for {}",
                            clean, type_name
                        ),
                    );
                }
            }
        }
        if clean.is_empty() {
            DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Unable to parse {} from text: (empty string)",
                    type_name
                ),
            )
        } else if self.base != 10 {
            DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Unable to parse {} from text: '{}' in base-{} (invalid characters)",
                    type_name, clean, self.base
                ),
            )
        } else {
            DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Unable to parse {} from text: {}", type_name, clean),
            )
        }
    }

    fn try_match_zero_rep(&self, val_str: &str, simple_type: DfdlSimpleType) -> Option<DfdlValue> {
        let tf = self.text_fmt?;
        if self.base != 10 || tf.text_number_rep == TextNumberRep::Zoned {
            return None;
        }
        let zero_reps = tf.text_standard_zero_rep.as_deref()?;
        let zero_candidate_raw = match self.trim_kind {
            TextTrimKind::Head => {
                val_str.trim_start_matches(|c: char| self.num_pad_char_str.is_some_and(|p| p.contains(c)))
            }
            TextTrimKind::Tail => {
                val_str.trim_end_matches(|c: char| self.num_pad_char_str.is_some_and(|p| p.contains(c)))
            }
            TextTrimKind::Both | TextTrimKind::PadChar => {
                val_str.trim_matches(|c: char| self.num_pad_char_str.is_some_and(|p| p.contains(c)))
            }
            TextTrimKind::None => val_str,
        };
        let zero_candidate = if zero_candidate_raw.is_empty()
            && !val_str.is_empty()
            && self.num_pad_char_str.is_some_and(|p| p.contains('0'))
            && val_str.bytes().all(|b| b == b'0')
        {
            "0"
        } else {
            zero_candidate_raw
        };

        // An empty zero-rep list defines no zero representation (DFDL §13.6).
        let is_zero = !zero_reps.trim().is_empty()
            && (crate::kernel::parser::delimiters::match_dfdl_string_literal_list(
                zero_reps,
                zero_candidate,
                self.ignore_case,
            ) || crate::kernel::parser::delimiters::match_dfdl_string_literal_list(
                zero_reps,
                self.raw_val_str,
                self.ignore_case,
            ));
        if !is_zero {
            return None;
        }
        match simple_type {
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
            DfdlSimpleType::Decimal | DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger => {
                Some(DfdlValue::Decimal(alloc::string::ToString::to_string("0")))
            }
            _ => None,
        }
    }

    fn parse_signed_int(&self, simple_type: DfdlSimpleType, val_str: &str) -> DFDLResult<DfdlValue> {
        let type_name = simple_type.xsd_name();
        let v = self
            .parse_int(val_str)
            .ok_or_else(|| self.int_parse_err(val_str, type_name))?;
        match simple_type {
            DfdlSimpleType::Long => Ok(DfdlValue::Long(v)),
            DfdlSimpleType::Int => i32::try_from(v)
                .map(DfdlValue::Int)
                .map_err(|_| self.range_err(&v, val_str, type_name)),
            DfdlSimpleType::Short => i16::try_from(v)
                .map(DfdlValue::Short)
                .map_err(|_| self.range_err(&v, val_str, type_name)),
            _ => i8::try_from(v)
                .map(DfdlValue::Byte)
                .map_err(|_| self.range_err(&v, val_str, type_name)),
        }
    }

    fn parse_unsigned_int(&self, simple_type: DfdlSimpleType, val_str: &str) -> DFDLResult<DfdlValue> {
        let type_name = simple_type.xsd_name();
        let is_numeric_neg_body = |b: &str| {
            let core = b.split(['E', 'e']).next().unwrap_or(b);
            !core.is_empty()
                && core.bytes().any(|c| c.is_ascii_digit())
                && core.bytes().all(|c| c.is_ascii_digit() || c == b'.')
        };
        let has_neg_num = (self
            .normalized_storage
            .as_deref()
            .and_then(|s| s.strip_prefix('-'))
            .is_some_and(is_numeric_neg_body)
            || (self.base == 10
                && val_str
                    .trim()
                    .strip_prefix('-')
                    .is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))))
            && !(self.base == 10 && self.parse_uint(val_str) == Some(0));
        if has_neg_num {
            let clean = self.clean_num_str(val_str);
            let disp = if clean.starts_with('-') {
                clean
            } else {
                val_str.trim()
            };
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Parsed value {} out of range for {}: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                    disp, type_name
                ),
            ));
        }
        let v = self
            .parse_uint(val_str)
            .ok_or_else(|| self.int_parse_err(val_str, type_name))?;
        let fits = match simple_type {
            DfdlSimpleType::UnsignedByte => u8::try_from(v).ok().map(DfdlValue::UnsignedByte),
            DfdlSimpleType::UnsignedShort => u16::try_from(v).ok().map(DfdlValue::UnsignedShort),
            DfdlSimpleType::UnsignedInt => u32::try_from(v).ok().map(DfdlValue::UnsignedInt),
            _ => Some(DfdlValue::UnsignedLong(v)),
        };
        fits.ok_or_else(|| {
            if self.base != 10 {
                self.range_err(&v, val_str, type_name)
            } else {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parsed value {} out of range for {} (xs:unsignedLong or xs:long or a subtype of those)",
                        val_str.trim(),
                        type_name
                    ),
                )
            }
        })
    }

    fn parse_decimal_or_integer(
        &self,
        simple_type: DfdlSimpleType,
        val_str: &str,
    ) -> DFDLResult<DfdlValue> {
        let raw = if self.check_policy == TextNumberCheckPolicy::Strict
            || (self.base == 10 && self.trim_kind == TextTrimKind::None)
        {
            val_str
        } else {
            val_str.trim()
        };
        let dec_type_label = match simple_type {
            DfdlSimpleType::NonNegativeInteger => "xs:nonNegativeInteger",
            DfdlSimpleType::Integer => {
                let facets = self.term.facets();
                if facets.is_some_and(|f| f.min_exclusive.as_deref() == Some("0")) {
                    "xs:positiveInteger"
                } else if facets.is_some_and(|f| f.max_inclusive.as_deref() == Some("0")) {
                    "xs:nonPositiveInteger"
                } else if facets.is_some_and(|f| f.max_exclusive.as_deref() == Some("0")) {
                    "xs:negativeInteger"
                } else {
                    "xs:integer"
                }
            }
            _ => "xs:decimal",
        };
        let _ = self.schema;
        let has_vp = self.compiled_pat_opt.is_some_and(|c| c.has_vp);
        let mut had_dot_before_exp = false;
        let (norm, is_neg) = if self.base == 10 {
            let is_strict = self.check_policy == TextNumberCheckPolicy::Strict;
            if let Some((neg, mut norm_str)) = normalize_text_number_with_compiled(
                raw,
                self.pattern_opt,
                self.compiled_pat_opt,
                &self.dec_sep,
                &self.grp_sep,
                self.num_pad_char_str,
                self.trim_kind,
                is_strict,
                self.exp_rep_ref(),
                self.ignore_case,
            ) {
                had_dot_before_exp =
                    norm_str.split('E').next().unwrap_or(&norm_str).contains('.');
                if norm_str.contains('E') {
                    norm_str = crate::kernel::parser::rounding::expand_exponent_checked(
                        &norm_str, 10_000,
                    )
                    .ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: {}: Unable to parse '{}' (exponent out of range)",
                                dec_type_label, raw
                            ),
                        )
                    })?;
                }
                (norm_str, neg)
            } else {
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
        } else {
            let is_neg = raw.starts_with('-');
            (alloc::string::ToString::to_string(raw), is_neg)
        };

        let stripped = if self.base == 10 {
            norm.as_str()
        } else {
            norm.strip_prefix('+')
                .or_else(|| norm.strip_prefix('-'))
                .unwrap_or(&norm)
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

        if self.base != 10 {
            let dec_str = if let Ok(v) = u128::from_str_radix(stripped, self.base) {
                alloc::format!("{}", v)
            } else {
                convert_big_radix_to_dec(stripped, self.base)?
            };
            return Ok(DfdlValue::Decimal(if is_neg {
                alloc::format!("-{}", dec_str)
            } else {
                dec_str
            }));
        }

        let mut parts = stripped.split('.');
        let int_part = parts.next().unwrap_or("");
        let frac_part = parts.next();
        let has_more_dots = parts.next().is_some();
        let valid_digits = !has_more_dots
            && (int_part.is_empty() || int_part.chars().all(|c| c.is_ascii_digit()))
            && frac_part.is_none_or(|f| f.chars().all(|c| c.is_ascii_digit()))
            && (!int_part.is_empty() || frac_part.is_some_and(|f| !f.is_empty()));
        if !valid_digits {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Unable to parse value '{}' for {} (xs:decimal or xs:integer)",
                    raw, dec_type_label
                ),
            ));
        }

        // Integer types: an all-zero fraction (e.g. "5.000") is the same integer when allowed by pattern.
        let is_int_type = matches!(
            simple_type,
            DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger
        );
        let zero_fraction = frac_part.is_none_or(|f| f.chars().all(|c| c == '0'));
        if is_int_type && (had_dot_before_exp || frac_part.is_some() || norm.contains('.')) {
            if int_part.is_empty() || !zero_fraction {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: {}: Unable to parse '{}' (xs:integer)",
                        dec_type_label, raw
                    ),
                ));
            }
            if self.base == 10 && !has_vp {
                if self.check_policy == TextNumberCheckPolicy::Strict {
                    let pat_has_dot = self
                        .compiled_pat_opt
                        .is_some_and(crate::schema::semantic::CompiledNumberPattern::has_decimal);
                    let pat_ends_dot = self
                        .compiled_pat_opt
                        .is_some_and(crate::schema::semantic::CompiledNumberPattern::ends_with_dot);
                    if !pat_has_dot || (frac_part == Some("") && !pat_ends_dot) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: {}: Unable to parse '{}' under strict pattern (xs:integer)",
                                dec_type_label, raw
                            ),
                        ));
                    }
                } else if frac_part.is_some() && !self.allow_zero_frac {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: {}: Unable to parse '{}' without fractional pattern (xs:integer)",
                            dec_type_label, raw
                        ),
                    ));
                }
            }
        }
        let canon_int = {
            let t = int_part.trim_start_matches('0');
            if t.is_empty() { "0" } else { t }
        };
        let canon = if is_int_type {
            alloc::string::ToString::to_string(canon_int)
        } else if let Some(f) = frac_part.filter(|f| !f.is_empty()) {
            alloc::format!("{}.{}", canon_int, f)
        } else {
            alloc::string::ToString::to_string(canon_int)
        };
        let norm_is_zero = canon_int == "0"
            && (is_int_type || frac_part.is_none_or(|f| f.bytes().all(|b| b == b'0')));
        if simple_type == DfdlSimpleType::NonNegativeInteger && is_neg {
            if norm_is_zero {
                return Ok(DfdlValue::Decimal(alloc::string::ToString::to_string("0")));
            }
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: nonNegativeInteger: Out of Range '{}'", raw),
            ));
        }

        let final_dec = if norm_is_zero {
            canon
        } else if is_neg {
            alloc::format!("-{}", canon)
        } else {
            canon
        };
        Ok(DfdlValue::Decimal(final_dec))
    }
}

impl<'a> ParserEngine<'a> {
    pub(super) fn decode_text_scalar_value_with_plan(
        &mut self,
        plan: &crate::schema::semantic::PhysicalCodecPlan,
        simple_type: DfdlSimpleType,
        term: &SemanticTerm,
        payload: TextScalarPayload,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<DfdlValue> {
        use crate::schema::semantic::PhysicalCodecPlan;

        let wire_plan = match plan {
            PhysicalCodecPlan::RepType { wire_plan, .. } => wire_plan.as_ref(),
            other => other,
        };
        let (text_plan, trim_kind) = match wire_plan {
            PhysicalCodecPlan::TextString { trim_kind, .. }
            | PhysicalCodecPlan::TextNumber { trim_kind, .. }
            | PhysicalCodecPlan::TextBoolean { trim_kind, .. }
            | PhysicalCodecPlan::TextCalendar { trim_kind, .. }
            | PhysicalCodecPlan::TextHexBinary { trim_kind, .. } => (wire_plan, *trim_kind),
            _ => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal Semantic IR invariant violation: expected text PhysicalCodecPlan",
                ));
            }
        };
        let raw_val_str = payload.raw_val_string.as_str();
        let val_str = trim_scalar_text(
            raw_val_str,
            simple_type,
            self.schema,
            term,
            payload.already_trimmed,
            trim_kind,
        );

        match text_plan {
            PhysicalCodecPlan::TextString { .. } => {
                if val_str.len() == payload.raw_val_string.len() {
                    Ok(DfdlValue::String(payload.raw_val_string))
                } else {
                    Ok(DfdlValue::String(alloc::string::ToString::to_string(val_str)))
                }
            }
            PhysicalCodecPlan::TextHexBinary { .. } => {
                Ok(self.decode_text_hex_binary(term, payload.bytes))
            }
            PhysicalCodecPlan::TextBoolean { .. } => {
                self.decode_text_boolean(term, val_str, builder, elem_name)
            }
            PhysicalCodecPlan::TextCalendar {
                simple_type: cal_st,
                ..
            } => self.decode_text_calendar(*cal_st, term, val_str, trim_kind, builder, elem_name),
            PhysicalCodecPlan::TextNumber {
                simple_type: num_st,
                rep,
                ..
            } => {
                if *rep == TextNumberRep::Zoned {
                    let eff_enc = self.eff_encoding_sir(term);
                    let tf = term.text_format(self.schema);
                    let pattern_opt = tf.and_then(|t| t.text_number_pattern.as_deref());
                    return parse_zoned_text_scalar(
                        *num_st,
                        val_str,
                        pattern_opt,
                        tf,
                        &eff_enc,
                    );
                }
                self.decode_text_numeric(
                    *num_st,
                    term,
                    (val_str, raw_val_str),
                    trim_kind,
                    builder,
                    elem_name,
                )
            }
            _ => self.decode_text_numeric(
                simple_type,
                term,
                (val_str, raw_val_str),
                trim_kind,
                builder,
                elem_name,
            ),
        }
    }

    fn decode_text_hex_binary(&self, term: &SemanticTerm, bytes: Vec<u8>) -> DfdlValue {
        if let Ok(s) = crate::encoding::decode_text_bytes(&bytes, self.eff_encoding_ref_sir(term)) {
            let trimmed = s.trim();
            if !trimmed.is_empty()
                && trimmed.len().checked_rem(2) == Some(0)
                && trimmed.chars().all(|c| c.is_ascii_hexdigit())
            {
                let mut parsed_bytes =
                    Vec::with_capacity(trimmed.len().checked_div(2).unwrap_or(0));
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
                return DfdlValue::HexBinary(parsed_bytes);
            }
        }
        DfdlValue::HexBinary(bytes)
    }

    fn decode_text_boolean(
        &mut self,
        term: &SemanticTerm,
        val_str: &str,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<DfdlValue> {
        let tf = term.text_format(self.schema);
        let static_true = tf.and_then(|t| t.text_boolean_true_rep.as_deref());
        let static_false = tf.and_then(|t| t.text_boolean_false_rep.as_deref());
        let fallback_true = if self.dynamic_overrides.text_boolean_true_rep.is_none() {
            self.eval_sir_string_prop_opt(
                term,
                "textBooleanTrueRep",
                static_true,
                builder,
                elem_name,
            )?
        } else {
            None
        };
        let fallback_false = if self.dynamic_overrides.text_boolean_false_rep.is_none() {
            self.eval_sir_string_prop_opt(
                term,
                "textBooleanFalseRep",
                static_false,
                builder,
                elem_name,
            )?
        } else {
            None
        };
        let true_rep_opt = fallback_true
            .as_deref()
            .or_else(|| self.eff_bool_true_rep_sir(term));
        let false_rep_opt = fallback_false
            .as_deref()
            .or_else(|| self.eff_bool_false_rep_sir(term));
        let enc = self.eff_encoding_sir(term);
        let ignore_case = term.framing.ignore_case;
        let (true_tokens, false_tokens) =
            crate::expr::properties::entities::validate_and_decode_text_boolean_reps(
                true_rep_opt,
                false_rep_opt,
                ignore_case,
                crate::expr::properties::entities::text_boolean_requires_equal_length_from_framing(
                    &term.framing,
                ),
                term.framing.length_units == LengthUnits::Characters,
                &enc,
            )?;
        let matches_decoded = |candidate: &str, tokens: &[String]| -> bool {
            tokens.iter().any(|tok| {
                if ignore_case {
                    crate::expr::properties::entities::eq_ignore_case(candidate, tok)
                } else {
                    candidate == tok
                }
            })
        };
        let parsed_bool = if matches_decoded(val_str, &true_tokens) {
            Some(true)
        } else if matches_decoded(val_str, &false_tokens) {
            Some(false)
        } else {
            None
        };
        parsed_bool.map(DfdlValue::Boolean).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Unable to parse xs:boolean from text",
            )
        })
    }

    fn decode_text_calendar(
        &mut self,
        simple_type: DfdlSimpleType,
        term: &SemanticTerm,
        val_str: &str,
        trim_kind: TextTrimKind,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<DfdlValue> {
        let cal = term.calendar_plan(self.schema);
        let eval_lang = self.eval_sir_string_prop_opt(
            term,
            "calendarLanguage",
            cal.and_then(|c| c.language.as_deref()),
            builder,
            elem_name,
        )?;
        if let Some(ref lang) = eval_lang {
            crate::kernel::parser::calendar::validate_calendar_language_syntax(lang)?;
        }
        let cal_pad_str = cal
            .and_then(|c| c.text_calendar_pad_character.as_deref())
            .or_else(|| {
                term.text_format(self.schema)
                    .map(|tf| tf.text_pad_char.as_str())
            })
            .unwrap_or(" ");
        let eval_cal_pat = self.eval_sir_string_prop_opt(
            term,
            "calendarPattern",
            cal.and_then(|c| c.pattern_raw.as_deref()),
            builder,
            elem_name,
        )?;
        let pat_kind_explicit = cal.is_some_and(|c| c.pattern_kind_explicit);
        if pat_kind_explicit && eval_cal_pat.as_deref().is_none_or(str::is_empty) {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:calendarPattern must be specified when calendarPatternKind is 'explicit'",
            ));
        }
        let eval_cal_tz = self.eval_sir_string_prop_opt(
            term,
            "calendarTimeZone",
            cal.and_then(|c| c.time_zone_raw.as_deref()),
            builder,
            elem_name,
        )?;
        let opts = CalendarParseOpts {
            default_tz: eval_cal_tz
                .as_deref()
                .or_else(|| cal.and_then(|c| c.time_zone.as_deref())),
            days_in_first_week: cal.map_or(1, |c| c.days_in_first_week),
            century_start: cal.map_or(53, |c| c.century_start),
            calendar_language: eval_lang.as_deref(),
            calendar_observe_dst: cal.is_none_or(|c| c.observe_dst),
            trim_kind,
        };
        let parsed = parse_calendar_from_text_with_compiled_opts(
            val_str,
            eval_cal_pat.as_deref(),
            cal.and_then(|c| c.compiled_pattern.as_ref()),
            Some(cal_pad_str),
            trim_kind,
            simple_type,
            cal.map_or_else(Default::default, |c| c.check_policy),
            cal.map_or_else(Default::default, |c| c.first_day_of_week),
            opts,
        )?;
        match simple_type {
            DfdlSimpleType::DateTime => Ok(DfdlValue::DateTime(parsed)),
            DfdlSimpleType::Date => Ok(DfdlValue::Date(parsed)),
            _ => Ok(DfdlValue::Time(parsed)),
        }
    }

    fn decode_text_numeric(
        &mut self,
        simple_type: DfdlSimpleType,
        term: &SemanticTerm,
        raw_pair: (&str, &str),
        trim_kind: TextTrimKind,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<DfdlValue> {
        let (val_str, raw_val_str) = raw_pair;
        let tf = term.text_format(self.schema);
        let base = tf.map_or(10, |t| t.text_standard_base);
        if base != 10
            && matches!(
                simple_type,
                DfdlSimpleType::Float | DfdlSimpleType::Double | DfdlSimpleType::Decimal
            )
        {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: dfdl:textStandardBase=\"{}\" is not allowed for {}",
                    base,
                    simple_type.xsd_name()
                ),
            ));
        }
        let check_policy = tf.map_or_else(Default::default, |t| t.text_number_check_policy);
        let pattern_opt = tf.and_then(|t| t.text_number_pattern.as_deref());
        let compiled_pat_cow = resolve_compiled_pattern(
            pattern_opt,
            tf.and_then(|t| t.compiled_number_pattern.as_deref()),
        );
        let compiled_pat_opt = compiled_pat_cow.as_deref();
        let text_num_rep = tf.map_or_else(Default::default, |t| t.text_number_rep);
        let uses_standard_base10_number = text_num_rep == TextNumberRep::Standard && base == 10;

        let dec_sep_static = tf.map_or(".", |t| t.text_standard_decimal_separator.as_str());
        let dec_sep_origin =
            crate::schema::semantic::ExprOrigin::DynamicProperty("textStandardDecimalSeparator");
        let dec_sep: Cow<'_, str> = if uses_standard_base10_number {
            if let Some(ast) = self.schema.term_expr_ast(term.id, dec_sep_origin) {
                let ns = self.schema.term_origin_namespaces(term.id, dec_sep_origin);
                let s = self.evaluate_ast_at(ast, builder, elem_name, Some(ns))?;
                Cow::Owned(
                    crate::expr::properties::entities::decode_and_validate_runtime_number_prop(
                        "textStandardDecimalSeparator",
                        &s,
                        true,
                    )?,
                )
            } else {
                Cow::Borrowed(dec_sep_static)
            }
        } else {
            Cow::Borrowed(dec_sep_static)
        };

        let grp_sep_static = tf.map_or("", |t| t.text_standard_grouping_separator.as_str());
        let mut eval_grp_sep_used = false;
        let grp_sep_origin =
            crate::schema::semantic::ExprOrigin::DynamicProperty("textStandardGroupingSeparator");
        let grp_sep: Cow<'_, str> = if uses_standard_base10_number {
            if let Some(ast) = self.schema.term_expr_ast(term.id, grp_sep_origin) {
                eval_grp_sep_used = true;
                let ns = self.schema.term_origin_namespaces(term.id, grp_sep_origin);
                let s = self.evaluate_ast_at(ast, builder, elem_name, Some(ns))?;
                Cow::Owned(
                    crate::expr::properties::entities::decode_and_validate_runtime_number_prop(
                        "textStandardGroupingSeparator",
                        &s,
                        true,
                    )?,
                )
            } else if grp_sep_static.is_empty() {
                Cow::Borrowed(",")
            } else {
                Cow::Borrowed(grp_sep_static)
            }
        } else if grp_sep_static.is_empty() {
            Cow::Borrowed(",")
        } else {
            Cow::Borrowed(grp_sep_static)
        };

        let exp_rep_origin =
            crate::schema::semantic::ExprOrigin::DynamicProperty("textStandardExponentRep");
        let eval_exp_rep = if uses_standard_base10_number
            && self.dynamic_overrides.text_standard_exponent_rep.is_none()
        {
            if let Some(ast) = self.schema.term_expr_ast(term.id, exp_rep_origin) {
                let ns = self.schema.term_origin_namespaces(term.id, exp_rep_origin);
                let s = self.evaluate_ast_at(ast, builder, elem_name, Some(ns))?;
                Some(
                    crate::expr::properties::entities::decode_and_validate_runtime_number_prop(
                        "textStandardExponentRep",
                        &s,
                        false,
                    )?,
                )
            } else {
                None
            }
        } else {
            None
        };
        let exp_rep: Option<Cow<'_, str>> = eval_exp_rep
            .map(Cow::Owned)
            .or_else(|| self.eff_exponent_rep_sir(term).map(Cow::Borrowed));

        let ignore_case = term.framing.ignore_case;
        if uses_standard_base10_number {
            let dec_sep_explicit = tf.is_some_and(|t| t.text_standard_decimal_separator_explicit);
            let grp_sep_explicit = tf.is_some_and(|t| t.text_standard_grouping_separator_explicit);
            crate::expr::properties::resolution::number_text::validate_runtime_text_standard_distinctness_for_term(
                self.schema,
                term,
                (!dec_sep.is_empty()).then_some((&dec_sep, dec_sep_explicit)),
                (!grp_sep_static.is_empty() || eval_grp_sep_used)
                    .then_some((&grp_sep, grp_sep_explicit)),
                exp_rep.as_deref(),
            )?;

            if pattern_opt.is_none()
                && !val_str.is_empty()
                && tf.and_then(|t| t.text_standard_zero_rep.as_deref()).is_none_or(str::is_empty)
            {
                let val_bytes = val_str.as_bytes();
                let is_ascii_uint = val_bytes.iter().all(u8::is_ascii_digit);
                let is_ascii_sint = is_ascii_uint
                    || val_bytes
                        .strip_prefix(b"-")
                        .is_some_and(|rest| !rest.is_empty() && rest.iter().all(u8::is_ascii_digit));
                if is_ascii_sint {
                    match simple_type {
                        DfdlSimpleType::Int => {
                            if let Ok(v) = val_str.parse::<i32>() {
                                return Ok(DfdlValue::Int(v));
                            }
                        }
                        DfdlSimpleType::Long => {
                            if let Ok(v) = val_str.parse::<i64>() {
                                return Ok(DfdlValue::Long(v));
                            }
                        }
                        DfdlSimpleType::Short => {
                            if let Ok(v) = val_str.parse::<i16>() {
                                return Ok(DfdlValue::Short(v));
                            }
                        }
                        DfdlSimpleType::Byte => {
                            if let Ok(v) = val_str.parse::<i8>() {
                                return Ok(DfdlValue::Byte(v));
                            }
                        }
                        DfdlSimpleType::UnsignedInt if is_ascii_uint => {
                            if let Ok(v) = val_str.parse::<u32>() {
                                return Ok(DfdlValue::UnsignedInt(v));
                            }
                        }
                        DfdlSimpleType::UnsignedLong if is_ascii_uint => {
                            if let Ok(v) = val_str.parse::<u64>() {
                                return Ok(DfdlValue::UnsignedLong(v));
                            }
                        }
                        DfdlSimpleType::UnsignedShort if is_ascii_uint => {
                            if let Ok(v) = val_str.parse::<u16>() {
                                return Ok(DfdlValue::UnsignedShort(v));
                            }
                        }
                        DfdlSimpleType::UnsignedByte if is_ascii_uint => {
                            if let Ok(v) = val_str.parse::<u8>() {
                                return Ok(DfdlValue::UnsignedByte(v));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        let num_pad_char_str = if trim_kind != TextTrimKind::None
            || term.framing.text_pad_kind == TextPadKind::PadChar
        {
            tf.and_then(|t| t.text_number_pad_character.as_deref())
                .or_else(|| tf.map(|t| t.text_pad_char.as_str()))
        } else {
            None
        };
        let needs_normalized_storage = uses_standard_base10_number
            && !matches!(
                simple_type,
                DfdlSimpleType::Int
                    | DfdlSimpleType::Long
                    | DfdlSimpleType::Short
                    | DfdlSimpleType::Byte
                    | DfdlSimpleType::Float
                    | DfdlSimpleType::Double
            );
        let normalized_storage = if needs_normalized_storage {
            normalize_text_number_with_compiled(
                val_str,
                pattern_opt,
                compiled_pat_opt,
                &dec_sep,
                &grp_sep,
                num_pad_char_str,
                trim_kind,
                check_policy == TextNumberCheckPolicy::Strict,
                exp_rep.as_deref(),
                ignore_case,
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

        let ctx = TextNumberEvalCtx {
            schema: self.schema,
            term,
            text_fmt: tf,
            check_policy,
            trim_kind,
            pattern_opt,
            compiled_pat_opt,
            base,
            dec_sep,
            grp_sep,
            exp_rep,
            nan_rep: tf.and_then(|t| t.text_standard_nan_rep.as_deref()),
            inf_rep: tf.and_then(|t| t.text_standard_infinity_rep.as_deref()),
            ignore_case,
            num_pad_char_str,
            allow_zero_frac: compiled_pat_opt.is_none_or(|c| c.allows_zero_fraction),
            normalized_storage,
            raw_val_str,
        };

        let clean_num_str = ctx.clean_num_str(val_str);
        if base != 10 && (clean_num_str.starts_with('+') || clean_num_str.starts_with('-')) {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Non-base 10 representation cannot contain leading sign: '{}'",
                    clean_num_str
                ),
            ));
        }

        if let Some(zero_val) = ctx.try_match_zero_rep(val_str, simple_type) {
            return Ok(zero_val);
        }

        match simple_type {
            DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::Short
            | DfdlSimpleType::Byte => ctx.parse_signed_int(simple_type, val_str),
            DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedByte => ctx.parse_unsigned_int(simple_type, val_str),
            DfdlSimpleType::Float => ctx
                .parse_float(val_str)
                .and_then(ParsedFloat::into_f32)
                .map(DfdlValue::Float)
                .ok_or_else(|| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Unable to parse xs:float from text: '{}'", val_str),
                    )
                }),
            DfdlSimpleType::Double => ctx
                .parse_float(val_str)
                .and_then(ParsedFloat::into_f64)
                .map(DfdlValue::Double)
                .ok_or_else(|| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Unable to parse xs:double from text: '{}'",
                            val_str
                        ),
                    )
                }),
            DfdlSimpleType::Decimal
            | DfdlSimpleType::Integer
            | DfdlSimpleType::NonNegativeInteger => ctx.parse_decimal_or_integer(simple_type, val_str),
            _ => Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Unexpected non-numeric simple type in text numeric decoder",
            )),
        }
    }
}
