//! Byte/bit scanning and in-scope delimiter matching helpers for [`ParserEngine`].
//!
//! Normative reference: [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072), [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149), [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::io::traits::ByteSource;
use crate::schema::semantic::{
    parse_single_delim_tokens, split_delimiter_alternatives, CompiledDelimToken, CompiledDelimiter,
    DelimToken,
};

use super::super::ParserEngine;

impl<'a> ParserEngine<'a> {
    /// Returns `true` if `delimiter` is a non-empty literal ASCII/UTF-8 delimiter with no
    /// whitespace alternatives, DFDL `%` entities, or escape backslashes.
    #[inline]
    pub(crate) fn is_simple_ascii_delimiter(delimiter: &str) -> bool {
        crate::schema::semantic::is_simple_ascii_delimiter(delimiter)
    }

    fn match_sub_byte_on(
        reader: &mut crate::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &crate::encoding::EncodingKind,
        cb: usize,
        expected_bytes: &[u8],
        ignore_case: bool,
    ) -> DFDLResult<()> {
        let Ok(expected_str) = core::str::from_utf8(expected_bytes) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Delimiter mismatch in bitstream",
            ));
        };
        for expected in expected_str.chars() {
            let code = reader.read_bits(cb).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Delimiter mismatch: end of data reached",
                )
            })?;
            let Some(actual) = crate::encoding::decode_sub_byte_char_strict(code, delim_encoding)
            else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Delimiter mismatch in bitstream",
                ));
            };
            let same = if ignore_case {
                actual.to_lowercase().eq(expected.to_lowercase())
            } else {
                actual == expected
            };
            if !same {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Delimiter mismatch in bitstream",
                ));
            }
        }
        Ok(())
    }

    fn match_byte_slice_on(
        reader: &mut crate::io::bitstream::BitReader<dyn ByteSource + '_>,
        slice: &[u8],
        ignore_case: bool,
    ) -> DFDLResult<()> {
        if reader.is_byte_aligned() {
            if let Some(buf) = reader.peek_bytes(slice.len()) {
                if buf.len() >= slice.len() {
                    if let Some(cand) = buf.get(..slice.len()) {
                        let matched = if ignore_case {
                            cand.eq_ignore_ascii_case(slice)
                        } else {
                            cand == slice
                        };
                        return if matched {
                            reader.skip_bits(slice.len().saturating_mul(8))
                        } else {
                            Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Delimiter mismatch in bitstream",
                            ))
                        };
                    }
                }
            }
        }
        for &b in slice {
            let actual = reader.read_bits(8).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Delimiter mismatch: end of data reached",
                )
            })? as u8;
            let matches = if ignore_case {
                actual.eq_ignore_ascii_case(&b)
            } else {
                actual == b
            };
            if !matches {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Delimiter mismatch in bitstream",
                ));
            }
        }
        Ok(())
    }

    fn match_delim_char_on(
        reader: &mut crate::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &crate::encoding::EncodingKind,
        expected: char,
    ) -> DFDLResult<()> {
        if let Some(cb) = crate::encoding::encoding_char_bits(delim_encoding) {
            let code = reader.read_bits(cb).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Delimiter mismatch: end of data reached",
                )
            })?;
            if crate::encoding::decode_sub_byte_char_strict(code, delim_encoding) == Some(expected) {
                return Ok(());
            }
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Delimiter mismatch in bitstream",
            ));
        }
        if (expected as u32) <= 0x7F
            && matches!(
                delim_encoding,
                crate::encoding::EncodingKind::Utf8
                    | crate::encoding::EncodingKind::Ascii
                    | crate::encoding::EncodingKind::Iso8859_1
                    | crate::encoding::EncodingKind::Iso8859_13
                    | crate::encoding::EncodingKind::Cp1252
            )
        {
            let b = reader.read_bits(8).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Delimiter mismatch: end of data reached",
                )
            })? as u8;
            if b == expected as u8 {
                return Ok(());
            }
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Delimiter mismatch in bitstream",
            ));
        }
        let mut buf = [0u8; 4];
        let ch_str = expected.encode_utf8(&mut buf);
        if crate::encoding::find_unmappable_char(ch_str, delim_encoding).is_some() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Delimiter mismatch in bitstream",
            ));
        }
        let encoded = crate::encoding::encode_text_string(ch_str, delim_encoding);
        Self::match_byte_slice_on(reader, &encoded, false)
    }

    /// Reads one decoded Unicode scalar value from `reader` under `delim_encoding`,
    /// rolling back on EOF or invalid encoding so callers can safely backtrack.
    fn read_one_char_on(
        reader: &mut crate::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &crate::encoding::EncodingKind,
    ) -> Option<char> {
        let cp = reader.checkpoint();
        if let Some(cb) = crate::encoding::encoding_char_bits(delim_encoding) {
            let Ok(code) = reader.read_bits(cb) else {
                let _ = reader.rollback(cp);
                return None;
            };
            let ch_opt = crate::encoding::decode_sub_byte_char_strict(code, delim_encoding);
            if ch_opt.is_none() {
                let _ = reader.rollback(cp);
            }
            return ch_opt;
        }
        match delim_encoding {
            crate::encoding::EncodingKind::Utf8 => {
                let Ok(b0_u64) = reader.read_bits(8) else {
                    let _ = reader.rollback(cp);
                    return None;
                };
                let b0 = b0_u64 as u8;
                if b0 < 0x80 {
                    return Some(b0 as char);
                }
                let seq_len = if (b0 & 0xE0) == 0xC0 {
                    2
                } else if (b0 & 0xF0) == 0xE0 {
                    3
                } else if (b0 & 0xF8) == 0xF0 {
                    4
                } else {
                    let _ = reader.rollback(cp);
                    return None;
                };
                let mut utf8_buf = [0u8; 4];
                utf8_buf[0] = b0;
                for slot in utf8_buf.get_mut(1..seq_len).unwrap_or(&mut []) {
                    let Ok(bx) = reader.read_bits(8) else {
                        let _ = reader.rollback(cp);
                        return None;
                    };
                    *slot = bx as u8;
                }
                if let Some(ch) = core::str::from_utf8(utf8_buf.get(..seq_len).unwrap_or(&[]))
                    .ok()
                    .and_then(|s| s.chars().next())
                {
                    Some(ch)
                } else {
                    let _ = reader.rollback(cp);
                    None
                }
            }
            crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le => {
                let (Ok(b0), Ok(b1)) = (reader.read_bits(8), reader.read_bits(8)) else {
                    let _ = reader.rollback(cp);
                    return None;
                };
                let pair = [b0 as u8, b1 as u8];
                let u1 = if *delim_encoding == crate::encoding::EncodingKind::Utf16Be {
                    u16::from_be_bytes(pair)
                } else {
                    u16::from_le_bytes(pair)
                };
                if (0xD800..=0xDBFF).contains(&u1) {
                    if let (Ok(b2), Ok(b3)) = (reader.read_bits(8), reader.read_bits(8)) {
                        let p2 = [b2 as u8, b3 as u8];
                        let u2 = if *delim_encoding == crate::encoding::EncodingKind::Utf16Be {
                            u16::from_be_bytes(p2)
                        } else {
                            u16::from_le_bytes(p2)
                        };
                        if let Some(Ok(ch)) = char::decode_utf16([u1, u2]).next() {
                            return Some(ch);
                        }
                    }
                    let _ = reader.rollback(cp);
                    return None;
                }
                if let Some(ch) = char::from_u32(u32::from(u1)) {
                    Some(ch)
                } else {
                    let _ = reader.rollback(cp);
                    None
                }
            }
            crate::encoding::EncodingKind::Utf32Be | crate::encoding::EncodingKind::Utf32Le => {
                let mut quad = [0u8; 4];
                for slot in &mut quad {
                    let Ok(b) = reader.read_bits(8) else {
                        let _ = reader.rollback(cp);
                        return None;
                    };
                    *slot = b as u8;
                }
                let unit = if *delim_encoding == crate::encoding::EncodingKind::Utf32Be {
                    u32::from_be_bytes(quad)
                } else {
                    u32::from_le_bytes(quad)
                };
                if let Some(ch) = char::from_u32(unit) {
                    Some(ch)
                } else {
                    let _ = reader.rollback(cp);
                    None
                }
            }
            _ => {
                let Ok(b0) = reader.read_bits(8) else {
                    let _ = reader.rollback(cp);
                    return None;
                };
                let byte = [b0 as u8];
                let ch_opt = crate::encoding::decode_text_bytes(&byte, delim_encoding)
                    .ok()
                    .and_then(|s| s.chars().next());
                if ch_opt.is_none() {
                    let _ = reader.rollback(cp);
                }
                ch_opt
            }
        }
    }

    /// Matches `expected` character-by-character using Unicode case folding across any encoding.
    fn match_str_ignore_case_on(
        reader: &mut crate::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &crate::encoding::EncodingKind,
        expected: &str,
    ) -> DFDLResult<()> {
        let cp = reader.checkpoint();
        for exp_ch in expected.chars() {
            let Some(actual_ch) = Self::read_one_char_on(reader, delim_encoding) else {
                let _ = reader.rollback(cp);
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Delimiter mismatch in bitstream",
                ));
            };
            if !actual_ch.to_lowercase().eq(exp_ch.to_lowercase()) {
                let _ = reader.rollback(cp);
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Delimiter mismatch in bitstream",
                ));
            }
        }
        Ok(())
    }

    /// Consumes exactly ONE DFDL whitespace character (DFDL §6.3.1.2 Table 2).
    fn consume_one_wsp_on(
        reader: &mut crate::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &crate::encoding::EncodingKind,
    ) -> bool {
        let cp = reader.checkpoint();
        if matches!(delim_encoding, crate::encoding::EncodingKind::Ascii) {
            let Ok(b0) = reader.read_bits(8) else {
                let _ = reader.rollback(cp);
                return false;
            };
            let ok = matches!(b0 as u8, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r');
            if !ok {
                let _ = reader.rollback(cp);
            }
            return ok;
        }
        if let Some(ch) = Self::read_one_char_on(reader, delim_encoding) {
            if super::is_dfdl_whitespace(ch) {
                return true;
            }
        }
        let _ = reader.rollback(cp);
        false
    }

    /// Fast byte-aligned `%NL;` probe using `reader.peek_bytes(3)`.
    /// Returns `Some(Some(bits))` on definite match (`8`, `16`, or `24`),
    /// `Some(None)` on definite mismatch, or `None` to fall back to streaming/checkpoint matching.
    #[inline]
    fn peek_nl_bits_fast(
        reader: &crate::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &crate::encoding::EncodingKind,
    ) -> Option<Option<usize>> {
        if !reader.is_byte_aligned()
            || !matches!(
                delim_encoding,
                crate::encoding::EncodingKind::Utf8
                    | crate::encoding::EncodingKind::Ascii
                    | crate::encoding::EncodingKind::Cp1252
                    | crate::encoding::EncodingKind::Iso8859_1
                    | crate::encoding::EncodingKind::Iso8859_13
            )
        {
            return None;
        }
        let slice = reader.peek_bytes(3)?;
        let rem = reader.remaining_bytes();
        let Some(&b0) = slice.first() else {
            return if rem == 0 { Some(None) } else { None };
        };
        match b0 {
            b'\n' => Some(Some(8)),
            b'\r' => {
                if slice.get(1) == Some(&b'\n') {
                    Some(Some(16))
                } else if slice.len() >= 2 || rem <= 1 {
                    Some(Some(8))
                } else {
                    None
                }
            }
            0xC2 if *delim_encoding == crate::encoding::EncodingKind::Utf8 => {
                if slice.get(1) == Some(&0x85) {
                    Some(Some(16))
                } else if slice.len() >= 2 || rem <= 1 {
                    Some(None)
                } else {
                    None
                }
            }
            0xE2 if *delim_encoding == crate::encoding::EncodingKind::Utf8 => {
                if slice.get(1) == Some(&0x80) && slice.get(2) == Some(&0xA8) {
                    Some(Some(24))
                } else if slice.len() >= 3 || rem <= 2 {
                    Some(None)
                } else {
                    None
                }
            }
            0x85 if matches!(
                delim_encoding,
                crate::encoding::EncodingKind::Iso8859_1 | crate::encoding::EncodingKind::Iso8859_13
            ) =>
            {
                Some(Some(8))
            }
            _ => Some(None),
        }
    }

    fn match_non_literal_token_on(
        reader: &mut crate::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &crate::encoding::EncodingKind,
        token: &DelimToken,
        ignore_case: bool,
        nl_candidates: Option<&[Vec<u8>]>,
    ) -> DFDLResult<()> {
        match token {
            DelimToken::Literal(_) => {}
            DelimToken::NL => {
                if nl_candidates.is_none() {
                    if let Some(res) = Self::peek_nl_bits_fast(reader, delim_encoding) {
                        return match res {
                            Some(bits) => reader.skip_bits(bits),
                            None => Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Delimiter mismatch in bitstream",
                            )),
                        };
                    }
                }
                let cp = reader.checkpoint();
                if let Some(cb) = crate::encoding::encoding_char_bits(delim_encoding) {
                    let mut matched = false;
                    for cand in [&b"\r\n"[..], &b"\n"[..], &b"\r"[..]] {
                        let trial = reader.checkpoint();
                        if Self::match_sub_byte_on(reader, delim_encoding, cb, cand, false).is_ok() {
                            matched = true;
                            break;
                        }
                        let _ = reader.rollback(trial);
                    }
                    if !matched {
                        let _ = reader.rollback(cp);
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                    return Ok(());
                }

                let mut matched = false;
                if let Some(pre) = nl_candidates {
                    for encoded in pre {
                        let trial = reader.checkpoint();
                        if Self::match_byte_slice_on(reader, encoded, false).is_ok() {
                            matched = true;
                            break;
                        }
                        let _ = reader.rollback(trial);
                    }
                } else {
                    match delim_encoding {
                        crate::encoding::EncodingKind::Utf8 => {
                            // DFDL §6.3.1.2 Table 2: %NL; does NOT match U+2029.
                            let cands: [&[u8]; 5] = [
                                b"\r\n",
                                b"\n",
                                b"\r",
                                &[0xC2, 0x85],
                                &[0xE2, 0x80, 0xA8],
                            ];
                            for cand in cands {
                                let trial = reader.checkpoint();
                                if Self::match_byte_slice_on(reader, cand, false).is_ok() {
                                    matched = true;
                                    break;
                                }
                                let _ = reader.rollback(trial);
                            }
                        }
                        crate::encoding::EncodingKind::Ascii
                        | crate::encoding::EncodingKind::Cp1252 => {
                            for cand in [&b"\r\n"[..], &b"\n"[..], &b"\r"[..]] {
                                let trial = reader.checkpoint();
                                if Self::match_byte_slice_on(reader, cand, false).is_ok() {
                                    matched = true;
                                    break;
                                }
                                let _ = reader.rollback(trial);
                            }
                        }
                        crate::encoding::EncodingKind::Iso8859_1
                        | crate::encoding::EncodingKind::Iso8859_13 => {
                            for cand in [&b"\r\n"[..], &b"\n"[..], &b"\r"[..], &[0x85][..]] {
                                let trial = reader.checkpoint();
                                if Self::match_byte_slice_on(reader, cand, false).is_ok() {
                                    matched = true;
                                    break;
                                }
                                let _ = reader.rollback(trial);
                            }
                        }
                        _ => {
                            // Only test newlines representable in `delim_encoding` (skip e.g. U+2028 on EBCDIC).
                            for cand in ["\r\n", "\n", "\r", "\u{0085}", "\u{2028}"] {
                                if crate::encoding::find_unmappable_char(cand, delim_encoding)
                                    .is_some()
                                {
                                    continue;
                                }
                                let encoded =
                                    crate::encoding::encode_text_string(cand, delim_encoding);
                                let trial = reader.checkpoint();
                                if Self::match_byte_slice_on(reader, &encoded, false).is_ok() {
                                    matched = true;
                                    break;
                                }
                                let _ = reader.rollback(trial);
                            }
                        }
                    }
                }
                if !matched {
                    let _ = reader.rollback(cp);
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Delimiter mismatch in bitstream",
                    ));
                }
            }
            DelimToken::CR => Self::match_delim_char_on(reader, delim_encoding, '\r')?,
            DelimToken::LF => Self::match_delim_char_on(reader, delim_encoding, '\n')?,
            DelimToken::NEL => Self::match_delim_char_on(reader, delim_encoding, '\u{0085}')?,
            DelimToken::LS => Self::match_delim_char_on(reader, delim_encoding, '\u{2028}')?,
            DelimToken::FF => Self::match_delim_char_on(reader, delim_encoding, '\u{000C}')?,
            DelimToken::VT => Self::match_delim_char_on(reader, delim_encoding, '\u{000B}')?,
            DelimToken::SP => Self::match_delim_char_on(reader, delim_encoding, ' ')?,
            DelimToken::HT => Self::match_delim_char_on(reader, delim_encoding, '\t')?,
            DelimToken::NUL => Self::match_delim_char_on(reader, delim_encoding, '\0')?,
            DelimToken::ES => {}
            DelimToken::WSP => {
                if !Self::consume_one_wsp_on(reader, delim_encoding) {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Delimiter mismatch in bitstream",
                    ));
                }
            }
            DelimToken::WSPStar => {
                while Self::consume_one_wsp_on(reader, delim_encoding) {}
            }
            DelimToken::WSPPlus => {
                if !Self::consume_one_wsp_on(reader, delim_encoding) {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Delimiter mismatch in bitstream",
                    ));
                }
                while Self::consume_one_wsp_on(reader, delim_encoding) {}
            }
            DelimToken::RawByte(raw_b) => {
                let b = reader.read_bits(8).map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Delimiter mismatch: end of data reached",
                    )
                })? as u8;
                if b != *raw_b {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Delimiter mismatch in bitstream",
                    ));
                }
            }
            DelimToken::CharRef(val) => {
                let Some(ch) = char::from_u32(*val) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Delimiter mismatch in bitstream",
                    ));
                };
                if ignore_case {
                    let mut buf = [0u8; 4];
                    let ch_str = ch.encode_utf8(&mut buf);
                    Self::match_str_ignore_case_on(reader, delim_encoding, ch_str)?;
                    return Ok(());
                }
                let is_latin1_direct =
                    *val <= 0xFF
                        && matches!(delim_encoding, crate::encoding::EncodingKind::Iso8859_1);
                let is_ascii_direct = *val < 0x80
                    && matches!(
                        delim_encoding,
                        crate::encoding::EncodingKind::Utf8
                            | crate::encoding::EncodingKind::Ascii
                            | crate::encoding::EncodingKind::Iso8859_13
                            | crate::encoding::EncodingKind::Cp1252
                    );
                if crate::encoding::encoding_char_bits(delim_encoding).is_none()
                    && (is_latin1_direct || is_ascii_direct)
                {
                    let b = reader.read_bits(8).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    if b != *val as u8 {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                } else {
                    Self::match_delim_char_on(reader, delim_encoding, ch)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn match_single_delim_tokens_on(
        reader: &mut crate::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &crate::encoding::EncodingKind,
        tokens: &[DelimToken],
        ignore_case: bool,
    ) -> DFDLResult<()> {
        // TDML-governed (DelimitedTests.tdml::delimsCheck): %WSP*; / %WSP+; are greedy
        // and consume any trailing whitespace including '\n' without backtracking.
        let req_bo = delim_encoding.required_bit_order();
        let prev_bo = reader.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bo);
        let start_cp = reader.checkpoint();
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bo) {
            crate::kernel::shared::framing::check_bit_order_byte_boundary(reader.position().0)?;
            reader.set_bit_order(bo);
        }
        for token in tokens {
            let res = match token {
                DelimToken::Literal(expected_bytes) => {
                    if let Some(cb) = crate::encoding::encoding_char_bits(delim_encoding) {
                        Self::match_sub_byte_on(
                            reader,
                            delim_encoding,
                            cb,
                            expected_bytes,
                            ignore_case,
                        )
                    } else if !matches!(delim_encoding, crate::encoding::EncodingKind::Utf8)
                        && core::str::from_utf8(expected_bytes).is_ok_and(|s| {
                            crate::encoding::find_unmappable_char(s, delim_encoding).is_some()
                        })
                    {
                        Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch in bitstream",
                        ))
                    } else if ignore_case
                        && (!expected_bytes.is_ascii()
                            || !matches!(
                                delim_encoding,
                                crate::encoding::EncodingKind::Utf8
                                    | crate::encoding::EncodingKind::Ascii
                            ))
                    {
                        if let Ok(s) = core::str::from_utf8(expected_bytes) {
                            Self::match_str_ignore_case_on(reader, delim_encoding, s)
                        } else {
                            Self::match_byte_slice_on(reader, expected_bytes, ignore_case)
                        }
                    } else {
                        let dyn_bytes;
                        let slice: &[u8] = if !matches!(
                            delim_encoding,
                            crate::encoding::EncodingKind::Utf8
                                | crate::encoding::EncodingKind::Ascii
                        ) {
                            if let Ok(s) = core::str::from_utf8(expected_bytes) {
                                dyn_bytes = crate::encoding::encode_text_string(s, delim_encoding);
                                &dyn_bytes
                            } else {
                                expected_bytes.as_slice()
                            }
                        } else {
                            expected_bytes.as_slice()
                        };
                        Self::match_byte_slice_on(reader, slice, ignore_case)
                    }
                }
                other => Self::match_non_literal_token_on(
                    reader,
                    delim_encoding,
                    other,
                    ignore_case,
                    None,
                ),
            };
            if let Err(e) = res {
                let _ = reader.rollback(start_cp);
                return Err(e);
            }
        }
        if switched_bo && reader.is_byte_aligned() {
            reader.set_bit_order(prev_bo);
        }
        Ok(())
    }

    pub(crate) fn match_compiled_tokens_on(
        reader: &mut crate::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &crate::encoding::EncodingKind,
        tokens: &[CompiledDelimToken],
        ignore_case: bool,
        nl_candidates: Option<&[Vec<u8>]>,
    ) -> DFDLResult<()> {
        let req_bo = delim_encoding.required_bit_order();
        let prev_bo = reader.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bo);
        let start_cp = reader.checkpoint();
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bo) {
            crate::kernel::shared::framing::check_bit_order_byte_boundary(reader.position().0)?;
            reader.set_bit_order(bo);
        }
        for token in tokens {
            let res = match token {
                CompiledDelimToken::PreEncodedBytes(slice) => {
                    if ignore_case
                        && (!slice.is_ascii()
                            || !matches!(
                                delim_encoding,
                                crate::encoding::EncodingKind::Utf8
                                    | crate::encoding::EncodingKind::Ascii
                            ))
                    {
                        if let Ok(decoded) =
                            crate::encoding::decode_text_bytes(slice, delim_encoding)
                        {
                            Self::match_str_ignore_case_on(reader, delim_encoding, &decoded)
                        } else {
                            Self::match_byte_slice_on(reader, slice, ignore_case)
                        }
                    } else {
                        Self::match_byte_slice_on(reader, slice, ignore_case)
                    }
                }
                CompiledDelimToken::SubByteLiteral(expected_bytes) => {
                    if let Some(cb) = crate::encoding::encoding_char_bits(delim_encoding) {
                        Self::match_sub_byte_on(
                            reader,
                            delim_encoding,
                            cb,
                            expected_bytes,
                            ignore_case,
                        )
                    } else {
                        Self::match_byte_slice_on(reader, expected_bytes, ignore_case)
                    }
                }
                CompiledDelimToken::Control(tok) => Self::match_non_literal_token_on(
                    reader,
                    delim_encoding,
                    tok,
                    ignore_case,
                    nl_candidates,
                ),
                CompiledDelimToken::Unmatchable => Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Delimiter mismatch in bitstream",
                )),
            };
            if let Err(e) = res {
                let _ = reader.rollback(start_cp);
                return Err(e);
            }
        }
        if switched_bo && reader.is_byte_aligned() {
            reader.set_bit_order(prev_bo);
        }
        Ok(())
    }

    pub(crate) fn match_single_delim_tokens_with_case(
        &mut self,
        tokens: &[DelimToken],
        ignore_case: bool,
    ) -> DFDLResult<()> {
        Self::match_single_delim_tokens_on(self.reader, &self.delim_encoding, tokens, ignore_case)
    }

    /// Matches one of the whitespace-separated delimiter alternatives, preferring the longest
    /// match when several alternatives apply (DFDL §12.3.2).
    fn peek_found_delim_preview(&mut self) -> String {
        if self.reader.is_eof() {
            return String::from("end of input");
        }
        if self.reader.is_byte_aligned() {
            if let Some(&b) = self.reader.peek_bytes(1).and_then(|s| s.first()) {
                return if b.is_ascii_graphic() || b == b' ' {
                    alloc::format!("{}", b as char)
                } else {
                    alloc::format!("0x{:02X}", b)
                };
            }
        } else if let Ok(v) = self
            .reader
            .lookahead_bits(0, 8.min(self.reader.available_bits()))
        {
            return alloc::format!("0x{:02X}", v);
        }
        String::from("EOF")
    }

    pub(crate) fn match_literal_delimiter(&mut self, delimiter: &str) -> DFDLResult<()> {
        if delimiter.is_empty() {
            return Ok(());
        }
        if delimiter == "%NL;" {
            if let Some(res) = Self::peek_nl_bits_fast(self.reader, &self.delim_encoding) {
                if let Some(bits) = res {
                    return self.reader.skip_bits(bits);
                }
                let found = self.peek_found_delim_preview();
                let err_msg = alloc::format!(
                    "Delimiter not found! Was looking for ({}) but found \"{}\" instead (Delimiter mismatch in bitstream: delimiter='{}')",
                    delimiter, found, delimiter
                );
                return Err(DFDLError::new(DFDLErrorKind::Parse, &err_msg));
            }
        }
        // Byte-aligned fast-path for literal delimiter without % entities or whitespace alternatives
        if self.reader.is_byte_aligned()
            && (matches!(self.delim_encoding, crate::encoding::EncodingKind::Utf8)
                || (matches!(self.delim_encoding, crate::encoding::EncodingKind::Ascii)
                    && delimiter.is_ascii()))
            && (!self.delim_ignore_case || delimiter.is_ascii())
            && !delimiter.bytes().any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n' || b == b'%' || b == b'\\')
        {
            let matched = if let Some(slice) = self.reader.peek_bytes(delimiter.len()) {
                slice.get(..delimiter.len()).is_some_and(|cand| {
                    if self.delim_ignore_case {
                        cand.eq_ignore_ascii_case(delimiter.as_bytes())
                    } else {
                        cand == delimiter.as_bytes()
                    }
                })
            } else {
                let cp = self.reader.checkpoint();
                let mut ok = true;
                for &expected in delimiter.as_bytes() {
                    match self.reader.read_bits(8) {
                        Ok(b) if self.delim_ignore_case && (b as u8).eq_ignore_ascii_case(&expected) => {}
                        Ok(b) if !self.delim_ignore_case && (b as u8) == expected => {}
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
                let _ = self.reader.rollback(cp);
                ok
            };
            if matched {
                self.reader.skip_bits(delimiter.len().saturating_mul(8))?;
                return Ok(());
            }
            let found = self.peek_found_delim_preview();
            let err_msg = alloc::format!(
                "Delimiter not found! Was looking for ({}) but found \"{}\" instead (Delimiter mismatch in bitstream: delimiter='{}')",
                delimiter, found, delimiter
            );
            return Err(DFDLError::new(DFDLErrorKind::Parse, &err_msg));
        }

        let alternatives = split_delimiter_alternatives(delimiter);
        if alternatives.is_empty() {
            return Ok(());
        }

        // Single-alternative fast-path: match once directly without redundant token re-parsing
        if alternatives.len() == 1 {
            let alt = match alternatives.first() {
                Some(a) => a,
                None => return Ok(()),
            };
            let cp = self.reader.checkpoint();
            let tokens = parse_single_delim_tokens(alt)?;
            match self.match_single_delim_tokens_with_case(&tokens, self.delim_ignore_case) {
                Ok(()) => return Ok(()),
                Err(e) if e.is_fatal() => {
                    let _ = self.reader.rollback(cp);
                    return Err(e);
                }
                Err(_) => {
                    let _ = self.reader.rollback(cp);
                    let found = self.peek_found_delim_preview();
                    let err_msg = alloc::format!(
                        "Delimiter not found! Was looking for ({}) but found \"{}\" instead (Delimiter mismatch in bitstream: delimiter='{}')",
                        delimiter, found, delimiter
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &err_msg));
                }
            }
        }

        let start = self.reader.checkpoint();
        let mut best: Option<(usize, &String)> = None; // (consumed bits, alternative)
        for alt in &alternatives {
            let cp = self.reader.checkpoint();
            let tokens = parse_single_delim_tokens(alt)?;
            match self.match_single_delim_tokens_with_case(&tokens, self.delim_ignore_case) {
                Ok(()) => {
                    let consumed = self
                        .reader
                        .position()
                        .0
                        .saturating_sub(start.bit_position.0);
                    if best.is_none_or(|(len, _)| consumed > len) {
                        best = Some((consumed, alt));
                    }
                }
                Err(e) if e.is_fatal() => {
                    let _ = self.reader.rollback(cp);
                    return Err(e);
                }
                Err(_) => {}
            }
            let _ = self.reader.rollback(cp);
        }
        if let Some((_, alt)) = best {
            let tokens = parse_single_delim_tokens(alt)?;
            return self.match_single_delim_tokens_with_case(&tokens, self.delim_ignore_case);
        }
        let found = self.peek_found_delim_preview();
        let err_msg = alloc::format!(
            "Delimiter not found! Was looking for ({}) but found \"{}\" instead (Delimiter mismatch in bitstream: delimiter='{}')",
            delimiter, found, delimiter
        );
        Err(DFDLError::new(DFDLErrorKind::Parse, &err_msg))

    }

    pub(crate) fn peek_compiled_delimiter_bits_on(
        reader: &mut crate::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &crate::encoding::EncodingKind,
        delim_ignore_case: bool,
        compiled: &CompiledDelimiter,
    ) -> Option<usize> {
        if let Some(ref raw) = compiled.simple_ascii {
            if reader.is_byte_aligned() && (!delim_ignore_case || raw.is_ascii()) {
                if let Some(slice) = reader.peek_bytes(raw.len()) {
                    let matched = slice.get(..raw.len()).is_some_and(|cand| {
                        if delim_ignore_case {
                            cand.eq_ignore_ascii_case(raw)
                        } else {
                            cand == raw.as_slice()
                        }
                    });
                    return if matched {
                        Some(raw.len().saturating_mul(8))
                    } else {
                        None
                    };
                }
            }
        }

        if compiled.nl_candidates.is_none()
            && matches!(
                compiled.alternatives.as_slice(),
                [single] if matches!(single.as_slice(), [CompiledDelimToken::Control(DelimToken::NL)])
            )
        {
            if let Some(res) = Self::peek_nl_bits_fast(reader, delim_encoding) {
                return res;
            }
        }

        if let [single] = compiled.alternatives.as_slice() {
            let cp = reader.checkpoint();
            let matched = Self::match_compiled_tokens_on(
                reader,
                delim_encoding,
                single,
                delim_ignore_case,
                compiled.nl_candidates.as_deref(),
            )
            .is_ok();
            let consumed = if matched {
                Some(reader.position().0.saturating_sub(cp.bit_position.0))
            } else {
                None
            };
            let _ = reader.rollback(cp);
            return consumed;
        }

        let cp = reader.checkpoint();
        let mut best_len: Option<usize> = None;
        for alt_tokens in &compiled.alternatives {
            let trial_cp = reader.checkpoint();
            if Self::match_compiled_tokens_on(
                reader,
                delim_encoding,
                alt_tokens,
                delim_ignore_case,
                compiled.nl_candidates.as_deref(),
            )
            .is_ok()
            {
                let consumed = reader.position().0.saturating_sub(trial_cp.bit_position.0);
                if best_len.is_none() || Some(consumed) > best_len {
                    best_len = Some(consumed);
                }
            }
            let _ = reader.rollback(trial_cp);
        }
        let _ = reader.rollback(cp);
        best_len
    }

    pub(crate) fn peek_literal_delimiter_bits_on(
        reader: &mut crate::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &crate::encoding::EncodingKind,
        delim_ignore_case: bool,
        delimiter: &str,
    ) -> Option<usize> {
        if delimiter.is_empty() {
            return None;
        }
        // Byte-aligned zero-allocation fast-path for single literal delimiter without % entities or whitespace
        if reader.is_byte_aligned()
            && matches!(
                delim_encoding,
                crate::encoding::EncodingKind::Utf8 | crate::encoding::EncodingKind::Ascii
            )
            && (!delim_ignore_case || delimiter.is_ascii())
            && Self::is_simple_ascii_delimiter(delimiter)
        {
            if let Some(slice) = reader.peek_bytes(delimiter.len()) {
                let matched = slice.get(..delimiter.len()).is_some_and(|cand| {
                    if delim_ignore_case {
                        cand.eq_ignore_ascii_case(delimiter.as_bytes())
                    } else {
                        cand == delimiter.as_bytes()
                    }
                });
                return if matched {
                    Some(delimiter.len().saturating_mul(8))
                } else {
                    None
                };
            }
        }

        if delimiter == "%NL;" {
            if let Some(res) = Self::peek_nl_bits_fast(reader, delim_encoding) {
                return res;
            }
        }
        // Single-alternative path without splitting Vec<String>
        if !delimiter
            .bytes()
            .any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
        {
            let tokens = parse_single_delim_tokens(delimiter).ok()?;
            let cp = reader.checkpoint();
            let matched = Self::match_single_delim_tokens_on(
                reader,
                delim_encoding,
                &tokens,
                delim_ignore_case,
            )
            .is_ok();
            let consumed = if matched {
                Some(reader.position().0.saturating_sub(cp.bit_position.0))
            } else {
                None
            };
            let _ = reader.rollback(cp);
            return consumed;
        }

        let alternatives = split_delimiter_alternatives(delimiter);
        if alternatives.is_empty() {
            return None;
        }
        let cp = reader.checkpoint();
        let mut best_len: Option<usize> = None;
        for alt in &alternatives {
            let trial_cp = reader.checkpoint();
            if let Ok(tokens) = parse_single_delim_tokens(alt) {
                if Self::match_single_delim_tokens_on(
                    reader,
                    delim_encoding,
                    &tokens,
                    delim_ignore_case,
                )
                .is_ok()
                {
                    let consumed = reader.position().0.saturating_sub(trial_cp.bit_position.0);
                    if best_len.is_none() || Some(consumed) > best_len {
                        best_len = Some(consumed);
                    }
                }
            }
            let _ = reader.rollback(trial_cp);
        }
        let _ = reader.rollback(cp);
        best_len
    }

    pub(crate) fn peek_literal_delimiter(&mut self, delimiter: &str) -> bool {
        Self::peek_literal_delimiter_bits_on(
            self.reader,
            &self.delim_encoding,
            self.delim_ignore_case,
            delimiter,
        )
        .is_some()
    }

    pub(crate) fn peek_delimiter_match_length(&mut self, delimiter: &str) -> Option<usize> {
        Self::peek_literal_delimiter_bits_on(
            self.reader,
            &self.delim_encoding,
            self.delim_ignore_case,
            delimiter,
        )
    }

    fn find_longer_in_delim_iter<'b, I>(
        reader: &mut crate::io::bitstream::BitReader<dyn ByteSource + '_>,
        delims: I,
        match_len: usize,
    ) -> Option<String>
    where
        I: Iterator<Item = &'b crate::schema::semantic::InScopeDelimiter>,
    {
        for delim in delims {
            let d_len = match delim.compiled {
                Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                    reader,
                    &delim.encoding,
                    delim.ignore_case,
                    compiled,
                ),
                None => Self::peek_literal_delimiter_bits_on(
                    reader,
                    &delim.encoding,
                    delim.ignore_case,
                    &delim.text,
                ),
            };
            if let Some(d_len) = d_len {
                if d_len > match_len {
                    return Some(delim.text.clone());
                }
            }
        }
        None
    }

    pub(crate) fn find_longer_in_scope_terminator(&mut self, sep_match_len: usize) -> Option<String> {
        if self.in_scope_delimiters.is_empty() && self.in_scope_terminators.is_empty() {
            return None;
        }
        let reader = &mut *self.reader;
        Self::find_longer_in_delim_iter(
            reader,
            self.in_scope_delimiters
                .iter()
                .rev()
                .chain(
                    self.in_scope_terminators
                        .iter()
                        .rev()
                        .filter(|d| !d.mirrored_in_delimiters),
                ),
            sep_match_len,
        )
    }

    /// Checks only enclosing component terminators (excluding outer sequence separators),
    /// because an outer separator such as ADEXP's `%WSP*;-%WSP*; -` must not preempt a child's
    /// required own terminator (`%WSP+; %SP;`) before a nested `-SUBFIELD`.
    pub(crate) fn find_longer_enclosing_terminator(
        &mut self,
        term_match_len: usize,
    ) -> Option<String> {
        if self.in_scope_terminators.is_empty() {
            return None;
        }
        let reader = &mut *self.reader;
        Self::find_longer_in_delim_iter(reader, self.in_scope_terminators.iter().rev(), term_match_len)
    }

    pub(crate) fn is_in_scope_terminator_longer(&mut self, sep_match_len: usize) -> bool {
        self.find_longer_in_scope_terminator(sep_match_len).is_some()
    }

    /// Matches a component's own terminator, enforcing DFDL §12.2/§12.3.2 longest-match
    /// against strictly longer enclosing terminators.
    pub(crate) fn match_own_terminator(&mut self, terminator: &str) -> DFDLResult<()> {
        if !self.in_scope_terminators.is_empty() {
            if let Some(t_len) = self.peek_delimiter_match_length(terminator) {
                if t_len > 0 {
                    if let Some(longer) = self.find_longer_enclosing_terminator(t_len) {
                        let msg = alloc::format!(
                            "Parse Error: Terminator '{}' preempted by longer enclosing delimiter '{}'",
                            terminator, longer
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                    }
                }
            }
        }
        self.match_literal_delimiter(terminator)
    }

    pub(crate) fn peek_any_in_scope_terminator(&mut self) -> bool {
        self.in_scope_terminators.iter().rev().any(|delim| match delim.compiled {
            Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                self.reader,
                &delim.encoding,
                delim.ignore_case,
                compiled,
            )
            .is_some(),
            None => Self::peek_literal_delimiter_bits_on(
                self.reader,
                &delim.encoding,
                delim.ignore_case,
                &delim.text,
            )
            .is_some(),
        })
    }

    pub(crate) fn peek_any_in_scope_delimiter(&mut self) -> bool {
        if self.in_scope_delimiters.is_empty() && self.in_scope_terminators.is_empty() {
            return false;
        }
        self.in_scope_delimiters
            .iter()
            .rev()
            .chain(
                self.in_scope_terminators
                    .iter()
                    .rev()
                    .filter(|d| !d.mirrored_in_delimiters),
            )
            .any(|delim| match delim.compiled {
                Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                    self.reader,
                    &delim.encoding,
                    delim.ignore_case,
                    compiled,
                )
                .is_some(),
                None => Self::peek_literal_delimiter_bits_on(
                    self.reader,
                    &delim.encoding,
                    delim.ignore_case,
                    &delim.text,
                )
                .is_some(),
            })
    }

    pub(crate) fn peek_outer_in_scope_delimiter(&mut self, outer_delims_len: usize) -> bool {
        let Some(outer_delims) = self.in_scope_delimiters.get(..outer_delims_len) else {
            return false;
        };
        outer_delims.iter().rev().any(|delim| match delim.compiled {
            Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                self.reader,
                &delim.encoding,
                delim.ignore_case,
                compiled,
            )
            .is_some(),
            None => Self::peek_literal_delimiter_bits_on(
                self.reader,
                &delim.encoding,
                delim.ignore_case,
                &delim.text,
            )
            .is_some(),
        })
    }

    /// Returns `true` when zero or more occurrences of `delimiter` lead directly to EOF or an
    /// outer enclosing delimiter (other than `delimiter`), used for `trailingEmptyStrict` checks.
    pub(crate) fn peek_only_separators_to_group_end(&mut self, delimiter: &str) -> bool {
        if delimiter.is_empty() {
            return false;
        }
        let cp = self.reader.checkpoint();
        while !self.reader.is_eof() {
            let at_outer_delim = self.in_scope_delimiters.iter().rev().any(|d| {
                !d.text.is_empty()
                    && d.text != "%ES;"
                    && d.text != delimiter
                    && match d.compiled {
                        Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                            self.reader,
                            &d.encoding,
                            d.ignore_case,
                            compiled,
                        )
                        .is_some(),
                        None => Self::peek_literal_delimiter_bits_on(
                            self.reader,
                            &d.encoding,
                            d.ignore_case,
                            &d.text,
                        )
                        .is_some(),
                    }
            });
            if at_outer_delim {
                break;
            }
            let pre_sep_bit = self.reader.position().0;
            if self.match_literal_delimiter(delimiter).is_err() {
                let _ = self.reader.rollback(cp);
                return false;
            }
            if self.reader.position().0 == pre_sep_bit {
                break;
            }
        }
        let _ = self.reader.rollback(cp);
        true
    }

    /// Returns `true` when ONE or more occurrences of `delimiter` lead directly to EOF or an
    /// outer enclosing delimiter (other than `delimiter`), used for `trailingEmpty`/`trailingEmptyStrict`.
    pub(crate) fn peek_one_or_more_separators_to_group_end(&mut self, delimiter: &str) -> bool {
        if delimiter.is_empty() {
            return false;
        }
        let cp = self.reader.checkpoint();
        let mut count: usize = 0;
        while !self.reader.is_eof() {
            let at_outer_delim = self.in_scope_delimiters.iter().rev().any(|d| {
                !d.text.is_empty()
                    && d.text != "%ES;"
                    && d.text != delimiter
                    && match d.compiled {
                        Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                            self.reader,
                            &d.encoding,
                            d.ignore_case,
                            compiled,
                        )
                        .is_some(),
                        None => Self::peek_literal_delimiter_bits_on(
                            self.reader,
                            &d.encoding,
                            d.ignore_case,
                            &d.text,
                        )
                        .is_some(),
                    }
            });
            if at_outer_delim {
                break;
            }
            let pre_sep_bit = self.reader.position().0;
            if self.match_literal_delimiter(delimiter).is_err() {
                let _ = self.reader.rollback(cp);
                return false;
            }
            count = count.saturating_add(1);
            if self.reader.position().0 == pre_sep_bit {
                break;
            }
        }
        let _ = self.reader.rollback(cp);
        count > 0
    }
}
