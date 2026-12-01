//! Byte/bit scanning and in-scope delimiter matching helpers for [`ParserEngine`].

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::io::traits::ByteSource;
use crate::schema::ir::{
    parse_single_delim_tokens, split_delimiter_alternatives, CompiledDelimToken, CompiledDelimiter,
    DelimToken,
};

use super::super::ParserEngine;

impl<'a, S: ByteSource> ParserEngine<'a, S> {
    /// Returns `true` if `delimiter` is a non-empty literal ASCII/UTF-8 delimiter with no
    /// whitespace alternatives, DFDL `%` entities, or escape backslashes.
    #[inline]
    pub(crate) fn is_simple_ascii_delimiter(delimiter: &str) -> bool {
        crate::schema::ir::is_simple_ascii_delimiter(delimiter)
    }

    fn match_sub_byte_on(
        reader: &mut crate::io::bitstream::BitReader<S>,
        delim_encoding: &crate::encoding::EncodingKind,
        cb: usize,
        expected_bytes: &[u8],
        ignore_case: bool,
    ) -> DFDLResult<()> {
        for &b in expected_bytes {
            let code = reader.read_bits(cb).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Delimiter mismatch: end of data reached",
                )
            })?;
            let actual = crate::encoding::decode_sub_byte_char(code, delim_encoding);
            let expected = b as char;
            let same = if ignore_case {
                actual.eq_ignore_ascii_case(&expected)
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
        reader: &mut crate::io::bitstream::BitReader<S>,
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

    fn match_non_literal_token_on(
        reader: &mut crate::io::bitstream::BitReader<S>,
        delim_encoding: &crate::encoding::EncodingKind,
        token: &DelimToken,
        nl_candidates: Option<&[Vec<u8>]>,
    ) -> DFDLResult<()> {
        match token {
            DelimToken::Literal(_) => {}
            DelimToken::NL => {
                let is_standard_single_byte = matches!(
                    delim_encoding,
                    crate::encoding::EncodingKind::Utf8
                        | crate::encoding::EncodingKind::Ascii
                        | crate::encoding::EncodingKind::Iso8859_1
                );

                if is_standard_single_byte {
                    let cp = reader.checkpoint();
                    let b1 = reader.read_bits(8).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    if b1 == b'\r' {
                        let cp2 = reader.checkpoint();
                        if !matches!(reader.read_bits(8), Ok(b2) if b2 as u8 == b'\n') {
                            let _ = reader.rollback(cp2);
                        }
                    } else if b1 == b'\n' || b1 == 0x85 {
                        // matched LF or single-byte NEL (e.g. ISO-8859-1 / EBCDIC)
                    } else if b1 == 0xC2 {
                        let Ok(b2) = reader.read_bits(8) else {
                            let _ = reader.rollback(cp);
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Delimiter mismatch: end of data reached",
                            ));
                        };
                        if b2 as u8 != 0x85 {
                            let _ = reader.rollback(cp);
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Delimiter mismatch in bitstream",
                            ));
                        }
                    } else if b1 == 0xE2 {
                        let (Ok(b2), Ok(b3)) = (reader.read_bits(8), reader.read_bits(8)) else {
                            let _ = reader.rollback(cp);
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Delimiter mismatch: end of data reached",
                            ));
                        };
                        if b2 as u8 != 0x80 || b3 as u8 != 0xA8 {
                            let _ = reader.rollback(cp);
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Delimiter mismatch in bitstream",
                            ));
                        }
                    } else {
                        let _ = reader.rollback(cp);
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                } else {
                    let mut matched = false;
                    let cp = reader.checkpoint();
                    if let Some(pre) = nl_candidates {
                        for encoded in pre {
                            let trial_cp = reader.checkpoint();
                            if Self::match_byte_slice_on(reader, encoded, false).is_ok() {
                                matched = true;
                                break;
                            }
                            let _ = reader.rollback(trial_cp);
                        }
                    } else {
                        let candidates = ["\r\n", "\n", "\r", "\u{0085}", "\u{2028}"];
                        for cand in &candidates {
                            let encoded = crate::encoding::encode_text_string(cand, delim_encoding);
                            let trial_cp = reader.checkpoint();
                            if Self::match_byte_slice_on(reader, &encoded, false).is_ok() {
                                matched = true;
                                break;
                            }
                            let _ = reader.rollback(trial_cp);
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
            }
            DelimToken::CR => {
                    let b = reader.read_bits(8).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    if b != b'\r' {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                }
                DelimToken::LF => {
                    let b = reader.read_bits(8).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    if b != b'\n' {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                }
                DelimToken::NEL => {
                    let cp = reader.checkpoint();
                    let b1 = reader.read_bits(8).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    if b1 == 0x85 {
                        // ok
                    } else if b1 == 0xC2 {
                        let Ok(b2) = reader.read_bits(8) else {
                            let _ = reader.rollback(cp);
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Delimiter mismatch: end of data reached",
                            ));
                        };
                        if b2 as u8 != 0x85 {
                            let _ = reader.rollback(cp);
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Delimiter mismatch in bitstream",
                            ));
                        }
                    } else {
                        let _ = reader.rollback(cp);
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                }
                DelimToken::LS => {
                    let cp = reader.checkpoint();
                    let b1 = reader.read_bits(8).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    let b2 = reader.read_bits(8).map_err(|_| {
                        let _ = reader.rollback(cp);
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    let b3 = reader.read_bits(8).map_err(|_| {
                        let _ = reader.rollback(cp);
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    if b1 != 0xE2 || b2 != 0x80 || b3 != 0xA8 {
                        let _ = reader.rollback(cp);
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                }
                DelimToken::FF => {
                    let b = reader.read_bits(8).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    if b != 0x0C {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                }
                DelimToken::VT => {
                    let b = reader.read_bits(8).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    if b != 0x0B {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                }
                DelimToken::SP => {
                    let b = reader.read_bits(8).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    if b != b' ' {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                }
                DelimToken::HT => {
                    let b = reader.read_bits(8).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    if b != b'\t' {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                }
                DelimToken::NUL => {
                    let b = reader.read_bits(8).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    if b != 0 {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                }
                DelimToken::ES => {}
                DelimToken::WSP => {
                    let cp = reader.checkpoint();
                    let b = reader.read_bits(8).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    if b == b' ' || b == b'\t' || b == b'\n' || b == 0x85 {
                        // matched single byte whitespace
                    } else if b == b'\r' {
                        let cp2 = reader.checkpoint();
                        if !matches!(reader.read_bits(8), Ok(b2) if b2 as u8 == b'\n') {
                            let _ = reader.rollback(cp2);
                        }
                    } else {
                        let _ = reader.rollback(cp);
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                }
                DelimToken::WSPStar => {
                    loop {
                        let cp = reader.checkpoint();
                        let Ok(b) = reader.read_bits(8) else {
                            break;
                        };
                        let byte = b as u8;
                        if byte == b' ' || byte == b'\t' || byte == b'\n' || byte == 0x85 {
                            // consumed
                        } else if byte == b'\r' {
                            let cp2 = reader.checkpoint();
                            if !matches!(reader.read_bits(8), Ok(b2) if b2 as u8 == b'\n') {
                                let _ = reader.rollback(cp2);
                            }
                        } else {
                            let _ = reader.rollback(cp);
                            break;
                        }
                    }
                }
                DelimToken::WSPPlus => {
                    let cp = reader.checkpoint();
                    let b = reader.read_bits(8).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: end of data reached",
                        )
                    })? as u8;
                    if b == b' ' || b == b'\t' || b == b'\n' || b == 0x85 {
                        // matched
                    } else if b == b'\r' {
                        let cp2 = reader.checkpoint();
                        if !matches!(reader.read_bits(8), Ok(b2) if b2 as u8 == b'\n') {
                            let _ = reader.rollback(cp2);
                        }
                    } else {
                        let _ = reader.rollback(cp);
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch in bitstream",
                        ));
                    }
                    loop {
                        let cp = reader.checkpoint();
                        let Ok(b) = reader.read_bits(8) else {
                            break;
                        };
                        let byte = b as u8;
                        if byte == b' ' || byte == b'\t' || byte == b'\n' || byte == 0x85 {
                            // consumed
                        } else if byte == b'\r' {
                            let cp2 = reader.checkpoint();
                            if !matches!(reader.read_bits(8), Ok(b2) if b2 as u8 == b'\n') {
                                let _ = reader.rollback(cp2);
                            }
                        } else {
                            let _ = reader.rollback(cp);
                            break;
                        }
                    }
                }
                DelimToken::CharRef(val) => {
                    if *val <= 0xFF {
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
                        let mut buf = [0u8; 4];
                        if let Some(ch) = char::from_u32(*val) {
                            let str_bytes = ch.encode_utf8(&mut buf).as_bytes();
                            Self::match_byte_slice_on(reader, str_bytes, false)?;
                        }
                    }
                }
            }
        Ok(())
    }

    pub(crate) fn match_single_delim_tokens_on(
        reader: &mut crate::io::bitstream::BitReader<S>,
        delim_encoding: &crate::encoding::EncodingKind,
        tokens: &[DelimToken],
        ignore_case: bool,
    ) -> DFDLResult<()> {
        for token in tokens {
            match token {
                DelimToken::Literal(expected_bytes) => {
                    if let Some(cb) = crate::encoding::encoding_char_bits(delim_encoding) {
                        Self::match_sub_byte_on(
                            reader,
                            delim_encoding,
                            cb,
                            expected_bytes,
                            ignore_case,
                        )?;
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
                        Self::match_byte_slice_on(reader, slice, ignore_case)?;
                    }
                }
                other => Self::match_non_literal_token_on(reader, delim_encoding, other, None)?,
            }
        }
        Ok(())
    }

    pub(crate) fn match_compiled_tokens_on(
        reader: &mut crate::io::bitstream::BitReader<S>,
        delim_encoding: &crate::encoding::EncodingKind,
        tokens: &[CompiledDelimToken],
        ignore_case: bool,
        nl_candidates: Option<&[Vec<u8>]>,
    ) -> DFDLResult<()> {
        for token in tokens {
            match token {
                CompiledDelimToken::PreEncodedBytes(slice) => {
                    Self::match_byte_slice_on(reader, slice, ignore_case)?;
                }
                CompiledDelimToken::SubByteLiteral(expected_bytes) => {
                    if let Some(cb) = crate::encoding::encoding_char_bits(delim_encoding) {
                        Self::match_sub_byte_on(
                            reader,
                            delim_encoding,
                            cb,
                            expected_bytes,
                            ignore_case,
                        )?;
                    } else {
                        Self::match_byte_slice_on(reader, expected_bytes, ignore_case)?;
                    }
                }
                CompiledDelimToken::Control(tok) => {
                    Self::match_non_literal_token_on(reader, delim_encoding, tok, nl_candidates)?;
                }
            }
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
        // Byte-aligned fast-path for literal delimiter without % entities or whitespace alternatives
        if self.reader.is_byte_aligned()
            && matches!(
                self.delim_encoding,
                crate::encoding::EncodingKind::Utf8 | crate::encoding::EncodingKind::Ascii
            )
            && !delimiter.bytes().any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n' || b == b'%' || b == b'\\')
        {
            if let Some(slice) = self.reader.peek_bytes(delimiter.len()) {
                if let Some(cand) = slice.get(..delimiter.len()) {
                    let matched = if self.delim_ignore_case {
                        cand.eq_ignore_ascii_case(delimiter.as_bytes())
                    } else {
                        cand == delimiter.as_bytes()
                    };
                    if matched {
                        self.reader.skip_bits(delimiter.len().saturating_mul(8))?;
                        return Ok(());
                    }
                }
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
            if self.match_single_delim_tokens_with_case(&tokens, self.delim_ignore_case).is_ok() {
                let consumed = self
                    .reader
                    .position()
                    .0
                    .saturating_sub(start.bit_position.0);
                if best.is_none_or(|(len, _)| consumed > len) {
                    best = Some((consumed, alt));
                }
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
        reader: &mut crate::io::bitstream::BitReader<S>,
        delim_encoding: &crate::encoding::EncodingKind,
        delim_ignore_case: bool,
        compiled: &CompiledDelimiter,
    ) -> Option<usize> {
        if let Some(ref raw) = compiled.simple_ascii {
            if reader.is_byte_aligned() {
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
        reader: &mut crate::io::bitstream::BitReader<S>,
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

    pub(crate) fn find_longer_in_scope_terminator(&mut self, sep_match_len: usize) -> Option<String> {
        if self.in_scope_delimiters.is_empty() && self.in_scope_terminators.is_empty() {
            return None;
        }
        for delim in self
            .in_scope_delimiters
            .iter()
            .rev()
            .chain(self.in_scope_terminators.iter().rev())
        {
            let d_len = match delim.compiled {
                Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                    self.reader,
                    &delim.encoding,
                    delim.ignore_case,
                    compiled,
                ),
                None => Self::peek_literal_delimiter_bits_on(
                    self.reader,
                    &delim.encoding,
                    delim.ignore_case,
                    &delim.text,
                ),
            };
            if let Some(d_len) = d_len {
                if d_len > sep_match_len {
                    return Some(delim.text.clone());
                }
            }
        }
        None
    }

    pub(crate) fn is_in_scope_terminator_longer(&mut self, sep_match_len: usize) -> bool {
        self.find_longer_in_scope_terminator(sep_match_len).is_some()
    }

    pub(crate) fn peek_any_in_scope_delimiter(&mut self) -> bool {
        if self.in_scope_delimiters.is_empty() && self.in_scope_terminators.is_empty() {
            return false;
        }
        self.in_scope_delimiters
            .iter()
            .rev()
            .chain(self.in_scope_terminators.iter().rev())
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

    pub(crate) fn peek_only_separators_to_end(&mut self, delimiter: &str) -> bool {
        if delimiter.is_empty() {
            return false;
        }
        let cp = self.reader.checkpoint();
        let mut count: usize = 0;
        while !self.reader.is_eof() {
            if self.match_literal_delimiter(delimiter).is_err() {
                let _ = self.reader.rollback(cp);
                return false;
            }
            count = count.saturating_add(1);
        }
        let _ = self.reader.rollback(cp);
        count > 0
    }
}
