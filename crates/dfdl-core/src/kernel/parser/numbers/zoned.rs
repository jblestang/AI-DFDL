//! EBCDIC / ASCII zoned overpunch numeric decoding.

extern crate alloc;
use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use super::apply_virtual_decimal_and_scaling;

/// Decodes an overpunched digit character according to the configured zoned sign style (§13.7.3).
///
/// Returns `Ok((digit, sign))` where `digit` is the decoded ASCII digit character `'0'..='9'`,
/// and `sign` is `Some(true)` if negative, `Some(false)` if positive, or `None` if unsigned.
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

pub(crate) fn decode_zoned_overpunch_digit(
    ch: char,
    style: crate::schema::ir::TextZonedSignStyle,
    is_ebcdic: bool,
) -> DFDLResult<(char, Option<bool>)> {
    use crate::schema::ir::TextZonedSignStyle;
    match style {
        TextZonedSignStyle::AsciiStandard => {
            if is_ebcdic {
                if let Some(d) = decode_ebcdic_alternate_negative_digit(ch) {
                    return Ok((d, Some(true)));
                }
            }
            match ch {
                '0'..='9' => Ok((ch, Some(false))),
                '{' => Ok(('0', Some(false))),
                'A'..='I' => {
                    let offset = (ch as u32).saturating_sub('A' as u32);
                    let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
                    Ok((d, Some(false)))
                }
                'p'..='y' if is_ebcdic => Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Invalid zoned digit: {}", ch),
                )),
                'p' => Ok(('0', Some(true))),
                'q'..='y' => {
                    let offset = (ch as u32).saturating_sub('q' as u32);
                    let d = core::char::from_u32(('1' as u32).saturating_add(offset)).unwrap_or('1');
                    Ok((d, Some(true)))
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
        TextZonedSignStyle::AsciiTranslatedEbcdic => {
            if is_ebcdic {
                if let Some(d) = decode_ebcdic_alternate_negative_digit(ch) {
                    return Ok((d, Some(true)));
                }
                match ch {
                    '0'..='9' => Ok((ch, Some(false))),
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
            } else {
                match ch {
                    '0'..='9' => Ok((ch, Some(false))),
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
        }
        TextZonedSignStyle::AsciiCaRealiaModified => match ch {
            '0'..='9' => Ok((ch, Some(false))),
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
            '0'..='9' => Ok((ch, Some(false))),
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

/// Decodes a zoned numeric text representation according to DFDL §13.7.2 and §13.7.3.
///
/// Supports leading overpunch (+pattern), trailing overpunch (pattern+), unsigned zoned numbers,
/// and virtual decimal point positioning via 'V' or 'v' in `textNumberPattern`.
pub(crate) fn parse_zoned_number(
    input: &str,
    pattern_opt: Option<&str>,
    style: crate::schema::ir::TextZonedSignStyle,
    is_ebcdic: bool,
    decimal_signed: bool,
) -> DFDLResult<String> {
    if let Some(pat) = pattern_opt {
        if pat.contains(';') {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: textNumberPattern for zoned number cannot contain multiple subpatterns: '{}'",
                    pat
                ),
            ));
        }
    }

    let pat = pattern_opt.unwrap_or("+0");
    let (pat_before_v, pat_after_v) = if let Some(idx) = pat.find(['V', 'v']) {
        (&pat[..idx], Some(&pat[idx.saturating_add(1)..]))
    } else {
        (pat, None)
    };

    if let Some(after_v) = pat_after_v {
        let after_clean = after_v.trim_end_matches('+');
        if after_clean.contains('#') {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: textNumberPattern for zoned format cannot contain '#' after 'V': '{}'",
                    pat
                ),
            ));
        }
    }

    let is_leading = pat_before_v.starts_with('+');
    let is_trailing = if let Some(after_v) = pat_after_v {
        after_v.ends_with('+')
    } else {
        pat_before_v.ends_with('+')
    };


    // Preserve ASCII space in AsciiCaRealiaModified where `' '` encodes negative zero overpunch.
    let clean = if style == crate::schema::ir::TextZonedSignStyle::AsciiCaRealiaModified {
        input.trim_matches(|c: char| c != ' ' && c.is_whitespace())
    } else {
        input.trim()
    };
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

    for (idx, ch) in clean.chars().enumerate() {
        if Some(idx) == overpunch_idx {
            let (d, sign) = decode_zoned_overpunch_digit(ch, style, is_ebcdic)?;
            digits.push(d);
            if let Some(neg) = sign {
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
            "Parse Error: negative zoned decimal not allowed when dfdl:decimalSigned is 'no'",
        ));
    }

    let num_str = if pat.contains(['V', 'v', 'P', 'p']) {
        apply_virtual_decimal_and_scaling(&digits, pat)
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

/// Encodes an overpunched digit character according to the configured zoned sign style (§13.7.3).
pub(crate) fn encode_zoned_overpunch_digit(
    digit: char,
    is_negative: bool,
    style: crate::schema::ir::TextZonedSignStyle,
    is_ebcdic: bool,
) -> char {
    use crate::schema::ir::TextZonedSignStyle;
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

/// Encodes a numeric `DfdlValue` into zoned decimal text representation per DFDL §13.7.2 & §13.7.3.
pub(crate) fn encode_zoned_number(
    val: &crate::infoset::DfdlValue,
    pattern_opt: Option<&str>,
    style: crate::schema::ir::TextZonedSignStyle,
    is_ebcdic: bool,
    decimal_signed: bool,
) -> DFDLResult<String> {
    let pat = pattern_opt.unwrap_or("+0");
    let raw_str = crate::kernel::parser::rounding::expand_exponent(&alloc::format!("{}", val));
    let (is_negative, unsigned_str) = if let Some(rest) = raw_str.strip_prefix('-') {
        (true, rest)
    } else {
        (false, raw_str.as_str())
    };
    let (int_part, frac_part) = unsigned_str.split_once('.').unwrap_or((unsigned_str, ""));

    let (pat_before_v, pat_after_v) = if let Some(idx) = pat.find(['V', 'v']) {
        (&pat[..idx], Some(&pat[idx.saturating_add(1)..]))
    } else {
        (pat, None)
    };
    let is_leading = pat_before_v.starts_with('+');
    let is_trailing = pat_after_v.unwrap_or(pat_before_v).ends_with('+');

    if is_negative && !decimal_signed {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Unparse,
            "Unparse Error: negative zoned decimal not allowed when dfdl:decimalSigned is 'no'",
        ));
    }

    let req_digits = pat
        .chars()
        .filter(|&c| c == '0')
        .count()
        .max(1);
    let v_scale = pat_after_v
        .map(|s| s.chars().take_while(|c| *c == '0' || *c == '#').count())
        .unwrap_or(0);

    let clean_pat = pat.trim_matches('+');
    let p_left = clean_pat
        .chars()
        .take_while(|&c| c == 'P' || c == 'p')
        .count();
    let p_right = clean_pat
        .chars()
        .rev()
        .take_while(|&c| c == 'P' || c == 'p')
        .count();

    let mut scaled_digits = String::with_capacity(int_part.len().saturating_add(frac_part.len()).saturating_add(4));
    if v_scale > 0 {
        scaled_digits.push_str(int_part);
        let mut f_chars = frac_part.chars();
        for _ in 0..v_scale {
            scaled_digits.push(f_chars.next().unwrap_or('0'));
        }
    } else if p_left > 0 {
        // Scaled value is 0.(p_left zeros)(digits) => strip leading p_left frac digits, keep remaining req_digits
        let total_needed = p_left.saturating_add(req_digits);
        let mut frac_buf: String = frac_part.chars().take(total_needed).collect();
        while frac_buf.len() < total_needed {
            frac_buf.push('0');
        }
        scaled_digits.push_str(frac_buf.get(p_left..).unwrap_or(""));
    } else if p_right > 0 {
        let trim_len = int_part.len().saturating_sub(p_right);
        scaled_digits.push_str(int_part.get(..trim_len).unwrap_or(""));
    } else {
        scaled_digits.push_str(int_part);
    }

    let trimmed_int = scaled_digits.trim_start_matches('0');
    let significant = if trimmed_int.is_empty() { "0" } else { trimmed_int };
    let pad_len = req_digits.saturating_sub(significant.len());
    let mut digits = String::with_capacity(req_digits.max(significant.len()));
    for _ in 0..pad_len {
        digits.push('0');
    }
    digits.push_str(significant);

    let mut chars: alloc::vec::Vec<char> = digits.chars().collect();
    if is_leading {
        if let Some(first) = chars.first_mut() {
            *first = encode_zoned_overpunch_digit(*first, is_negative, style, is_ebcdic);
        }
    } else if is_trailing {
        if let Some(last) = chars.last_mut() {
            *last = encode_zoned_overpunch_digit(*last, is_negative, style, is_ebcdic);
        }
    }
    Ok(chars.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::ir::TextZonedSignStyle;

    #[test]
    fn test_ascii_ca_realia_modified_trailing_space_negative_zero() {
        let parsed = parse_zoned_number(
            "123456789 ",
            Some("0000000000+"),
            TextZonedSignStyle::AsciiCaRealiaModified,
            false,
            true,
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
        );
        assert_eq!(encoded_lead.ok().as_deref(), Some("p00000999"));

        let encoded_trail = encode_zoned_number(
            &val,
            Some("0000000V00+"),
            TextZonedSignStyle::AsciiStandard,
            false,
            true,
        );
        assert_eq!(encoded_trail.as_deref().ok(), Some("00000099y"));

        if let Ok(ref txt) = encoded_trail {
            let reparsed = parse_zoned_number(
                txt,
                Some("0000000V00+"),
                TextZonedSignStyle::AsciiStandard,
                false,
                true,
            );
            assert_eq!(reparsed.ok().as_deref(), Some("-0000009.99"));
        }
    }
}

