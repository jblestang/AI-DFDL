//! EBCDIC / ASCII zoned overpunch numeric decoding.
//!
//! Normative reference: [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165), [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167).

extern crate alloc;
use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use super::pattern::{apply_virtual_decimal_and_scaling_kind, scale_decimal_str_pow10};

/// Decodes an EBCDIC alternate-negative overpunch character (`0xB0..=0xB9`) to `'0'..='9'` (§13.6.2).
fn decode_ebcdic_alternate_negative_digit(ch: char) -> Option<char> {
    match ch {
        '^' => Some('0'),
        '£' => Some('1'),
        '¥' => Some('2'),
        '·' => Some('3'),
        '©' => Some('4'),
        '§' => Some('5'),
        '¶' => Some('6'),
        '¼' => Some('7'),
        '½' => Some('8'),
        '¾' => Some('9'),
        _ => None,
    }
}

/// Decodes EBCDIC `0xE0..=0xE9` alternate positive zone characters to `'0'..='9'`.
/// Note (TDML parity — P1-28 preserved): `zoned2.tdml::ZonedEBCDICLeadingOverpunchedSignBadDigit`
/// explicitly requires EBCDIC `0xA0..=0xA9` (such as `'y'` / `0xA8`) to fail as an invalid zoned digit.
fn decode_ebcdic_alternate_positive_digit(ch: char) -> Option<char> {
    match ch {
        '\\' => Some('0'),
        '\u{00F7}' => Some('1'),
        'S'..='Z' => {
            let offset = (ch as u32).saturating_sub('S' as u32);
            Some(core::char::from_u32(('2' as u32).saturating_add(offset)).unwrap_or('2'))
        }
        _ => None,
    }
}

fn decode_ebcdic_zoned_digit(ch: char) -> DFDLResult<(char, Option<bool>)> {
    if let Some(d) = decode_ebcdic_alternate_negative_digit(ch) {
        return Ok((d, Some(true)));
    }
    if let Some(d) = decode_ebcdic_alternate_positive_digit(ch) {
        return Ok((d, Some(false)));
    }
    match ch {
        '0'..='9' => Ok((ch, None)),
        '{' => Ok(('0', Some(false))),
        'A'..='I' => {
            let offset = (ch as u32).saturating_sub('A' as u32);
            let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
            Ok((d, Some(false)))
        }
        '}' => Ok(('0', Some(true))),
        'J'..='R' => {
            let offset = (ch as u32).saturating_sub('J' as u32);
            let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
            Ok((d, Some(true)))
        }
        _ => Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Invalid zoned digit: {}", ch),
        )),
    }
}

pub(crate) fn decode_zoned_overpunch_digit(
    ch: char,
    style: crate::schema::types::TextZonedSignStyle,
    is_ebcdic: bool,
) -> DFDLResult<(char, Option<bool>)> {
    use crate::schema::types::TextZonedSignStyle;
    if is_ebcdic {
        return decode_ebcdic_zoned_digit(ch);
    }
    match style {
        TextZonedSignStyle::AsciiStandard => match ch {
            // DFDL §13.6.2.1: ASCII standard zoned overpunch uses '0'..='9' (unsigned/+) and 'p'..='y' (-).
            '0'..='9' => Ok((ch, None)),
            'p' => Ok(('0', Some(true))),
            'q'..='y' => {
                let offset = (ch as u32).saturating_sub('q' as u32);
                let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
                Ok((d, Some(true)))
            }
            _ => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Invalid zoned digit: {}", ch),
            )),
        },
        TextZonedSignStyle::AsciiTranslatedEbcdic => match ch {
            '0'..='9' => Ok((ch, None)),
            '{' => Ok(('0', Some(false))),
            'A'..='I' => {
                let offset = (ch as u32).saturating_sub('A' as u32);
                let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
                Ok((d, Some(false)))
            }
            '}' => Ok(('0', Some(true))),
            'J'..='R' => {
                let offset = (ch as u32).saturating_sub('J' as u32);
                let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
                Ok((d, Some(true)))
            }
            _ => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Invalid zoned digit: {}", ch),
            )),
        },
        TextZonedSignStyle::AsciiCaRealiaModified => match ch {
            '0'..='9' => Ok((ch, None)),
            ' ' => Ok(('0', Some(true))),
            '!'..=')' => {
                let offset = (ch as u32).saturating_sub('!' as u32);
                let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
                Ok((d, Some(true)))
            }
            _ => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Invalid zoned digit: {}", ch),
            )),
        },
        TextZonedSignStyle::AsciiTandemModified => match ch {
            '0'..='9' => Ok((ch, None)),
            '\u{80}' => Ok(('0', Some(true))),
            '\u{81}'..='\u{89}' => {
                let offset = (ch as u32).saturating_sub(0x81);
                let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
                Ok((d, Some(true)))
            }
            _ => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Invalid zoned digit: {}", ch),
            )),
        },
    }
}

/// Validates that a `textNumberPattern` for `textNumberRep="zoned"` uses only `+`, `0-9`, `V`, or `P` (§13.6.2).
fn validate_zoned_pattern_tokens(pat: &str) -> DFDLResult<()> {
    crate::schema::semantic::validate_zoned_pattern(pat)
}

/// Validates encoding compatibility for `dfdl:textNumberRep="zoned"` per DFDL §13.6.2.
pub(crate) fn validate_zoned_encoding(
    enc: &crate::encoding::EncodingKind,
    style: crate::schema::types::TextZonedSignStyle,
) -> DFDLResult<()> {
    if enc.is_sub_byte()
        || matches!(
            enc,
            crate::encoding::EncodingKind::Utf16Be
                | crate::encoding::EncodingKind::Utf16Le
                | crate::encoding::EncodingKind::Utf32Be
                | crate::encoding::EncodingKind::Utf32Le
        )
    {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: dfdl:encoding='{}' is not supported for textNumberRep='zoned'",
                enc
            ),
        ));
    }
    if *enc != crate::encoding::EncodingKind::Ebcdic
        && style == crate::schema::types::TextZonedSignStyle::AsciiTandemModified
        && matches!(
            enc,
            crate::encoding::EncodingKind::Utf8
                | crate::encoding::EncodingKind::Ascii
                | crate::encoding::EncodingKind::Cp1252
        )
    {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: textZonedSignStyle='asciiTandemModified' requires ISO-8859-1 compatible encoding, found '{}'",
                enc
            ),
        ));
    }
    Ok(())
}

fn diagnose_invalid_zoned_pattern(pat: &str) -> DFDLError {
    if pat.contains(';') {
        return DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: textNumberPattern for zoned number cannot contain multiple subpatterns: '{}'",
                pat
            ),
        );
    }
    if let Some((_, after_v)) = pat.split_once('V') {
        if after_v.trim_end_matches('+').contains('#') {
            return DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: textNumberPattern for zoned format cannot contain '#' after 'V': '{}'",
                    pat
                ),
            );
        }
    }
    match validate_zoned_pattern_tokens(pat) {
        Err(e) => e,
        Ok(()) => DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!("Schema Definition Error: Invalid textNumberPattern '{}'", pat),
        ),
    }
}

/// Decodes a zoned numeric text representation according to DFDL §13.6 and §13.6.2.
///
/// Supports leading overpunch (+pattern), trailing overpunch (pattern+), unsigned zoned numbers,
/// and virtual decimal point positioning via 'V' in `textNumberPattern`.
#[cfg(test)]
pub(crate) fn parse_zoned_number(
    input: &str,
    pattern_opt: Option<&str>,
    style: crate::schema::types::TextZonedSignStyle,
    is_ebcdic: bool,
    decimal_signed: bool,
    check_policy: crate::schema::types::TextNumberCheckPolicy,
) -> DFDLResult<String> {
    parse_zoned_number_with_compiled(
        input,
        None,
        pattern_opt,
        style,
        is_ebcdic,
        decimal_signed,
        check_policy,
    )
}

/// Decodes a zoned numeric text representation reusing a schema-compiled [`crate::schema::semantic::CompiledNumberPattern`] when available.
pub(crate) fn parse_zoned_number_with_compiled(
    input: &str,
    compiled_opt: Option<&crate::schema::semantic::CompiledNumberPattern>,
    pattern_opt: Option<&str>,
    style: crate::schema::types::TextZonedSignStyle,
    is_ebcdic: bool,
    decimal_signed: bool,
    check_policy: crate::schema::types::TextNumberCheckPolicy,
) -> DFDLResult<String> {
    use crate::schema::semantic::{CompiledNumberPattern, CompiledZonedPattern};

    let owned_compiled;
    let compiled_pat: Option<&CompiledNumberPattern>;
    let zoned_meta: &CompiledZonedPattern;
    let default_zoned = CompiledZonedPattern::default_plus_zero();

    if let Some(pat) = pattern_opt {
        let pat_ref = if let Some(c) = compiled_opt.filter(|c| c.raw == pat) {
            c
        } else {
            owned_compiled = CompiledNumberPattern::parse_lenient(pat);
            &owned_compiled
        };
        let Some(ref z) = pat_ref.zoned else {
            return Err(diagnose_invalid_zoned_pattern(pat));
        };
        compiled_pat = Some(pat_ref);
        zoned_meta = z;
    } else {
        compiled_pat = None;
        zoned_meta = &default_zoned;
    }

    let is_leading = zoned_meta.is_leading;
    let is_trailing = zoned_meta.is_trailing;
    if decimal_signed && !(is_leading || is_trailing) {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for signed numbers with textNumberRep='zoned'",
        ));
    }

    let clean = input;
    if clean.is_empty() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: Unable to parse empty string for zoned decimal",
        ));
    }

    let char_count = clean.chars().count();
    let overpunch_idx = if is_leading {
        Some(0usize)
    } else if is_trailing {
        Some(char_count.saturating_sub(1))
    } else {
        None
    };

    let mut digits = String::with_capacity(clean.len().saturating_add(2));
    let mut is_negative = false;
    let mut saw_overpunch_sign = false;

    for (idx, ch) in clean.chars().enumerate() {
        if Some(idx) == overpunch_idx {
            let (d, sign) = decode_zoned_overpunch_digit(ch, style, is_ebcdic)?;
            digits.push(d);
            if let Some(neg) = sign {
                saw_overpunch_sign = true;
                if neg {
                    is_negative = true;
                }
            }
        } else {
            if !ch.is_ascii_digit() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Invalid zoned digit: {}", ch),
                ));
            }
            digits.push(ch);
        }
    }

    if is_negative && !decimal_signed {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: signed zoned overpunch not allowed when dfdl:decimalSigned is 'no'",
        ));
    }
    if saw_overpunch_sign
        && !decimal_signed
        && check_policy == crate::schema::types::TextNumberCheckPolicy::Strict
    {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: signed zoned overpunch not allowed when dfdl:decimalSigned is 'no'",
        ));
    }
    if !saw_overpunch_sign
        && decimal_signed
        && check_policy == crate::schema::types::TextNumberCheckPolicy::Strict
        && (is_ebcdic || style == crate::schema::types::TextZonedSignStyle::AsciiTranslatedEbcdic)
    {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: signed zoned number requires overpunch sign when dfdl:textNumberCheckPolicy='strict'",
        ));
    }

    let num_str = if let Some(c_pat) = compiled_pat.filter(|c| c.has_vp) {
        apply_virtual_decimal_and_scaling_kind(&digits, c_pat.body_kind)
    } else {
        digits
    };

    if is_negative {
        let all_zeros = num_str.chars().all(|c| c == '0' || c == '.');
        if all_zeros {
            Ok(num_str)
        } else {
            Ok(alloc::format!("-{}", num_str))
        }
    } else {
        Ok(num_str)
    }
}

/// Encodes an overpunched digit character according to the configured zoned sign style (§13.6.2).
pub(crate) fn encode_zoned_overpunch_digit(
    digit: char,
    is_negative: bool,
    style: crate::schema::types::TextZonedSignStyle,
    is_ebcdic: bool,
) -> char {
    use crate::schema::types::TextZonedSignStyle;
    let d_val = digit.to_digit(10).unwrap_or(0);
    if is_ebcdic || style == TextZonedSignStyle::AsciiTranslatedEbcdic {
        if is_negative {
            if d_val == 0 {
                '}'
            } else {
                core::char::from_u32(('J' as u32).saturating_add(d_val.saturating_sub(1)))
                    .unwrap_or('J')
            }
        } else if d_val == 0 {
            '{'
        } else {
            core::char::from_u32(('A' as u32).saturating_add(d_val.saturating_sub(1)))
                .unwrap_or('A')
        }
    } else {
        match style {
            TextZonedSignStyle::AsciiStandard | TextZonedSignStyle::AsciiTranslatedEbcdic => {
                if is_negative {
                    if d_val == 0 {
                        'p'
                    } else {
                        core::char::from_u32(('q' as u32).saturating_add(d_val.saturating_sub(1)))
                            .unwrap_or('q')
                    }
                } else {
                    digit
                }
            }
            TextZonedSignStyle::AsciiCaRealiaModified => {
                if is_negative {
                    if d_val == 0 {
                        ' '
                    } else {
                        core::char::from_u32(('!' as u32).saturating_add(d_val.saturating_sub(1)))
                            .unwrap_or('!')
                    }
                } else {
                    digit
                }
            }
            TextZonedSignStyle::AsciiTandemModified => {
                if is_negative {
                    core::char::from_u32(0x80u32.saturating_add(d_val)).unwrap_or('\u{80}')
                } else {
                    digit
                }
            }
        }
    }
}

/// Encodes a numeric `DfdlValue` into zoned decimal text representation per DFDL §13.6 & §13.6.2.
#[cfg(test)]
pub(crate) fn encode_zoned_number(
    val: &crate::infoset::DfdlValue,
    pattern_opt: Option<&str>,
    style: crate::schema::types::TextZonedSignStyle,
    is_ebcdic: bool,
    decimal_signed: bool,
    rounding: crate::kernel::shared::rounding::NumberRounding<'_>,
) -> DFDLResult<String> {
    encode_zoned_number_with_compiled(val, None, pattern_opt, style, is_ebcdic, decimal_signed, rounding)
}

/// Encodes a numeric `DfdlValue` into zoned decimal text reusing a schema-compiled [`crate::schema::semantic::CompiledNumberPattern`].
pub(crate) fn encode_zoned_number_with_compiled(
    val: &crate::infoset::DfdlValue,
    compiled_opt: Option<&crate::schema::semantic::CompiledNumberPattern>,
    pattern_opt: Option<&str>,
    style: crate::schema::types::TextZonedSignStyle,
    is_ebcdic: bool,
    decimal_signed: bool,
    rounding: crate::kernel::shared::rounding::NumberRounding<'_>,
) -> DFDLResult<String> {
    use crate::kernel::shared::rounding::{round_fraction, round_to_increment};
    use crate::schema::semantic::CompiledZonedPattern;

    let owned_zoned;
    let default_zoned = CompiledZonedPattern::default_plus_zero();
    let zoned_meta: &CompiledZonedPattern = if let Some(pat) = pattern_opt {
        if let Some(c) = compiled_opt.filter(|c| c.raw == pat) {
            let Some(ref z) = c.zoned else {
                return Err(diagnose_invalid_zoned_pattern(pat));
            };
            z
        } else {
            validate_zoned_pattern_tokens(pat)?;
            let Some(z) = CompiledZonedPattern::compile_optional(pat) else {
                return Err(diagnose_invalid_zoned_pattern(pat));
            };
            owned_zoned = z;
            &owned_zoned
        }
    } else {
        &default_zoned
    };

    let raw_str = crate::kernel::shared::rounding::expand_exponent(&alloc::format!("{}", val));
    let trimmed = raw_str.trim();
    let (mut is_negative, unsigned_str) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    let (int_raw, frac_raw) = unsigned_str.split_once('.').unwrap_or((unsigned_str, ""));

    let is_leading = zoned_meta.is_leading;
    let is_trailing = zoned_meta.is_trailing;
    if decimal_signed && !(is_leading || is_trailing) {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for signed numbers with textNumberRep='zoned'",
        ));
    }

    if is_negative && !decimal_signed {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Unparse,
            "Unparse Error: negative zoned decimal not allowed when dfdl:decimalSigned is 'no'",
        ));
    }

    let req_digits = zoned_meta.req_digits;
    let digit_slots = zoned_meta.digit_slots;
    let v_scale = zoned_meta.v_scale;
    let p_left = zoned_meta.p_left;
    let p_right = zoned_meta.p_right;

    let mut work_int = String::from(int_raw);
    let mut work_frac = String::from(frac_raw);
    if let Some(inc) = if rounding.explicit {
        rounding.increment
    } else {
        zoned_meta.pattern_increment.as_deref()
    } {
        if let Some((i, f)) =
            round_to_increment(&work_int, &work_frac, inc, rounding.mode, is_negative)
        {
            work_int = i;
            work_frac = f;
        }
    }
    let digits = if v_scale > 0 {
        round_fraction(&mut work_int, &mut work_frac, v_scale, rounding.mode, is_negative);
        let mut scaled_digits =
            String::with_capacity(work_int.len().saturating_add(v_scale).saturating_add(2));
        scaled_digits.push_str(&work_int);
        let mut f_chars = work_frac.chars();
        for _ in 0..v_scale {
            scaled_digits.push(f_chars.next().unwrap_or('0'));
        }
        let trimmed_int = scaled_digits.trim_start_matches('0');
        let significant = if trimmed_int.is_empty() { "0" } else { trimmed_int };
        if significant == "0" {
            is_negative = false;
        }
        let pad_len = req_digits.saturating_sub(significant.len());
        let mut out = String::with_capacity(req_digits.max(significant.len()));
        for _ in 0..pad_len {
            out.push('0');
        }
        out.push_str(significant);
        out
    } else if p_left > 0 {
        let scaled = scale_decimal_str_pow10(
            &alloc::format!("{}.{}", work_int, work_frac),
            p_left as i32,
        );
        let (mut s_int, mut s_frac) = match scaled.split_once('.') {
            Some((i, f)) => (String::from(i), String::from(f)),
            None => (scaled, String::new()),
        };
        round_fraction(&mut s_int, &mut s_frac, digit_slots, rounding.mode, is_negative);
        while s_frac.len() > req_digits && s_frac.ends_with('0') {
            s_frac.pop();
        }
        while s_frac.len() < req_digits {
            s_frac.push('0');
        }
        let out = if s_int != "0" {
            alloc::format!("{}{}", s_int, s_frac)
        } else {
            s_frac
        };
        if out.bytes().all(|b| b == b'0') {
            is_negative = false;
        }
        out
    } else if p_right > 0 {
        let (mut p_int, mut p_frac) = if work_int.len() >= p_right {
            let trim_len = work_int.len().saturating_sub(p_right);
            let mut pf = String::from(work_int.get(trim_len..).unwrap_or(""));
            pf.push_str(&work_frac);
            (String::from(work_int.get(..trim_len).unwrap_or("")), pf)
        } else {
            let mut pf = alloc::string::String::from("0").repeat(p_right.saturating_sub(work_int.len()));
            pf.push_str(&work_int);
            pf.push_str(&work_frac);
            (String::from("0"), pf)
        };
        round_fraction(&mut p_int, &mut p_frac, 0, rounding.mode, is_negative);
        let trimmed_int = p_int.trim_start_matches('0');
        let significant = if trimmed_int.is_empty() { "0" } else { trimmed_int };
        if significant == "0" {
            is_negative = false;
        }
        let pad_len = req_digits.saturating_sub(significant.len());
        let mut out = String::with_capacity(req_digits.max(significant.len()));
        for _ in 0..pad_len {
            out.push('0');
        }
        out.push_str(significant);
        out
    } else {
        round_fraction(&mut work_int, &mut work_frac, 0, rounding.mode, is_negative);
        let trimmed_int = work_int.trim_start_matches('0');
        let significant = if trimmed_int.is_empty() { "0" } else { trimmed_int };
        if significant == "0" {
            is_negative = false;
        }
        let pad_len = req_digits.saturating_sub(significant.len());
        let mut out = String::with_capacity(req_digits.max(significant.len()));
        for _ in 0..pad_len {
            out.push('0');
        }
        out.push_str(significant);
        out
    };

    let mut chars: alloc::vec::Vec<char> = digits.chars().collect();
    if decimal_signed {
        if is_leading {
            if let Some(first) = chars.first_mut() {
                *first = encode_zoned_overpunch_digit(*first, is_negative, style, is_ebcdic);
            }
        } else if is_trailing {
            if let Some(last) = chars.last_mut() {
                *last = encode_zoned_overpunch_digit(*last, is_negative, style, is_ebcdic);
            }
        }
    }
    Ok(chars.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::types::TextZonedSignStyle;

    #[test]
    fn test_ascii_ca_realia_modified_trailing_space_negative_zero() {
        let parsed = parse_zoned_number(
            "123456789 ",
            Some("0000000000+"),
            TextZonedSignStyle::AsciiCaRealiaModified,
            false,
            true,
            crate::schema::types::TextNumberCheckPolicy::Strict,
        );
        assert_eq!(parsed.ok().as_deref(), Some("-1234567890"));
    }

    #[test]
    fn test_encode_zoned_v_pattern_and_roundtrip() {
        let val = crate::infoset::DfdlValue::Decimal("-9.99".into());
        let encoded_lead = encode_zoned_number(
            &val,
            Some("+0000000V00"),
            TextZonedSignStyle::AsciiStandard,
            false,
            true,
            crate::kernel::shared::rounding::NumberRounding::default(),
        );
        assert_eq!(encoded_lead.ok().as_deref(), Some("p00000999"));

        let encoded_trail = encode_zoned_number(
            &val,
            Some("0000000V00+"),
            TextZonedSignStyle::AsciiStandard,
            false,
            true,
            crate::kernel::shared::rounding::NumberRounding::default(),
        );
        assert_eq!(encoded_trail.as_deref().ok(), Some("00000099y"));

        if let Ok(ref txt) = encoded_trail {
            let reparsed = parse_zoned_number(
                txt,
                Some("0000000V00+"),
                TextZonedSignStyle::AsciiStandard,
                false,
                true,
                crate::schema::types::TextNumberCheckPolicy::Strict,
            );
            assert_eq!(reparsed.ok().as_deref(), Some("-0000009.99"));
        }
    }
}

