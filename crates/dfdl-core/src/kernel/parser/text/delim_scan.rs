//! Delimiter lookahead scanning, ASCII stop tables, UTF-8 character framing, and alignment checks.
//!
//! Normative reference: [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149), [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152), [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161).

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::io::traits::ByteSource;
use crate::util::try_push;

use super::super::ParserEngine;

impl<'a> ParserEngine<'a> {
    pub(super) fn is_at_any_active_delimiter(&mut self, sep_str: Option<&str>, term_str: Option<&str>) -> bool {
        if let Some(sep) = sep_str {
            if !sep.is_empty() && self.peek_literal_delimiter(sep) {
                return true;
            }
        }
        if let Some(term) = term_str {
            if !term.is_empty() && self.peek_literal_delimiter(term) {
                return true;
            }
        }
        self.peek_any_in_scope_delimiter()
    }

    pub(super) fn peek_active_delim_bits(
        &mut self,
        sep_str: Option<&str>,
        term_str: Option<&str>,
    ) -> Option<usize> {
        let mut max_bits: Option<usize> = None;
        if let Some(sep) = sep_str {
            if !sep.is_empty() {
                if let Some(bits) = Self::peek_literal_delimiter_bits_on(
                    self.reader,
                    &self.delim_encoding,
                    self.delim_ignore_case,
                    sep,
                ) {
                    max_bits = Some(max_bits.map_or(bits, |m| m.max(bits)));
                }
            }
        }
        if let Some(term) = term_str {
            if !term.is_empty() {
                if let Some(bits) = Self::peek_literal_delimiter_bits_on(
                    self.reader,
                    &self.delim_encoding,
                    self.delim_ignore_case,
                    term,
                ) {
                    max_bits = Some(max_bits.map_or(bits, |m| m.max(bits)));
                }
            }
        }
        let reader = &mut *self.reader;
        for d in self
            .in_scope_delimiters
            .iter()
            .rev()
            .chain(
                self.in_scope_terminators
                    .iter()
                    .rev()
                    .filter(|d| !d.mirrored_in_delimiters),
            )
        {
            if let Some(bits) = match d.compiled {
                Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                    reader,
                    &d.encoding,
                    d.ignore_case,
                    compiled,
                ),
                None => Self::peek_literal_delimiter_bits_on(
                    reader,
                    &d.encoding,
                    d.ignore_case,
                    &d.text,
                ),
            } {
                max_bits = Some(max_bits.map_or(bits, |m| m.max(bits)));
            }
        }
        max_bits
    }

    /// Peeks a simple literal delimiter directly from `reader.peek_bytes` (or streaming fallback) without heap allocation.
    #[inline]
    pub(super) fn peek_simple_ascii_delimiter_on(
        reader: &mut crate::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim: &str,
        ignore_case: bool,
    ) -> bool {
        if delim.is_empty() {
            return false;
        }
        let target = delim.as_bytes();
        if let Some(slice) = reader.peek_bytes(target.len()) {
            if slice.len() < target.len() {
                return false;
            }
            return if ignore_case {
                slice.eq_ignore_ascii_case(target)
            } else {
                slice == target
            };
        }
        let cp = reader.checkpoint();
        let mut ok = true;
        for &expected in target {
            match reader.read_bits(8) {
                Ok(b) if ignore_case && (b as u8).eq_ignore_ascii_case(&expected) => {}
                Ok(b) if !ignore_case && (b as u8) == expected => {}
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        let _ = reader.rollback(cp);
        ok
    }

    /// Checks active simple literal separators/terminators and in-scope delimiters with zero allocations.
    #[inline]
    pub(super) fn is_at_any_simple_ascii_delimiter(
        &mut self,
        sep_str: Option<&str>,
        term_str: Option<&str>,
    ) -> bool {
        if let Some(sep) = sep_str {
            if Self::peek_simple_ascii_delimiter_on(self.reader, sep, self.delim_ignore_case) {
                return true;
            }
        }
        if let Some(term) = term_str {
            if Self::peek_simple_ascii_delimiter_on(self.reader, term, self.delim_ignore_case) {
                return true;
            }
        }
        let reader = &mut *self.reader;
        self.in_scope_delimiters
            .iter()
            .rev()
            .chain(
                self.in_scope_terminators
                    .iter()
                    .rev()
                    .filter(|d| !d.mirrored_in_delimiters),
            )
            .any(|d| Self::peek_simple_ascii_delimiter_on(reader, &d.text, d.ignore_case))
    }

    pub(super) fn is_at_any_compiled_delimiter(
        &mut self,
        compiled_sep: Option<&crate::schema::semantic::CompiledDelimiter>,
        compiled_term: Option<&crate::schema::semantic::CompiledDelimiter>,
    ) -> bool {
        if let Some(sep) = compiled_sep {
            if Self::peek_compiled_delimiter_bits_on(
                self.reader,
                &self.delim_encoding,
                self.delim_ignore_case,
                sep,
            )
            .is_some()
            {
                return true;
            }
        }
        if let Some(term) = compiled_term {
            if Self::peek_compiled_delimiter_bits_on(
                self.reader,
                &self.delim_encoding,
                self.delim_ignore_case,
                term,
            )
            .is_some()
            {
                return true;
            }
        }
        self.peek_any_in_scope_delimiter()
    }

    fn mark_delimiter_stop_byte(table: &mut [bool; 256], byte: u8, ignore_case: bool) {
        if let Some(slot) = table.get_mut(byte as usize) {
            *slot = true;
        }
        if ignore_case {
            if let Some(slot) = table.get_mut(byte.to_ascii_lowercase() as usize) {
                *slot = true;
            }
            if let Some(slot) = table.get_mut(byte.to_ascii_uppercase() as usize) {
                *slot = true;
            }
        }
    }

    /// Builds a 256-entry first-byte stop table when all active delimiters are simple
    /// literal UTF-8/ASCII strings on a byte-aligned reader.
    pub(super) fn build_ascii_stop_table(
        &self,
        sep_str: Option<&str>,
        term_str: Option<&str>,
    ) -> Option<[bool; 256]> {
        if !self.reader.is_byte_aligned()
            || !matches!(
                self.delim_encoding,
                crate::encoding::EncodingKind::Utf8 | crate::encoding::EncodingKind::Ascii
            )
        {
            return None;
        }

        let mut table = [false; 256];
        for s in [sep_str, term_str].into_iter().flatten() {
            if !s.is_empty() {
                if !Self::is_simple_ascii_delimiter(s) || (self.delim_ignore_case && !s.is_ascii()) {
                    return None;
                }
                if let Some(&b0) = s.as_bytes().first() {
                    Self::mark_delimiter_stop_byte(&mut table, b0, self.delim_ignore_case);
                }
            }
        }
        for delim in self
            .in_scope_delimiters
            .iter()
            .chain(
                self.in_scope_terminators
                    .iter()
                    .filter(|d| !d.mirrored_in_delimiters),
            )
        {
            if !delim.text.is_empty() {
                if !matches!(
                    delim.encoding,
                    crate::encoding::EncodingKind::Utf8 | crate::encoding::EncodingKind::Ascii
                ) || !Self::is_simple_ascii_delimiter(&delim.text)
                    || (delim.ignore_case && !delim.text.is_ascii())
                {
                    return None;
                }
                if let Some(&b0) = delim.text.as_bytes().first() {
                    Self::mark_delimiter_stop_byte(&mut table, b0, delim.ignore_case);
                }
            }
        }
        Some(table)
    }

    fn mark_compiled_delimiter_stop_bytes(
        table: &mut [bool; 256],
        compiled: &crate::schema::semantic::CompiledDelimiter,
        enc: &crate::encoding::EncodingKind,
        ignore_case: bool,
        is_utf8_payload: bool,
    ) -> bool {
        use crate::schema::semantic::{CompiledDelimToken, DelimToken};
        if !matches!(
            enc,
            crate::encoding::EncodingKind::Utf8 | crate::encoding::EncodingKind::Ascii
        ) || compiled.alternatives.is_empty()
        {
            return false;
        }
        for alt in &compiled.alternatives {
            match alt.first() {
                Some(CompiledDelimToken::PreEncodedBytes(b)) => {
                    let Some(&b0) = b.first() else {
                        return false;
                    };
                    if ignore_case && !b.is_ascii() {
                        return false;
                    }
                    if is_utf8_payload && b0 >= 0x80 && (b0 & 0xC0) == 0x80 {
                        return false;
                    }
                    Self::mark_delimiter_stop_byte(table, b0, ignore_case);
                }
                Some(CompiledDelimToken::Control(DelimToken::NL)) => {
                    Self::mark_delimiter_stop_byte(table, b'\r', false);
                    Self::mark_delimiter_stop_byte(table, b'\n', false);
                    if *enc == crate::encoding::EncodingKind::Utf8 {
                        Self::mark_delimiter_stop_byte(table, 0xC2, false);
                        Self::mark_delimiter_stop_byte(table, 0xE2, false);
                    }
                }
                Some(CompiledDelimToken::Control(DelimToken::CR)) => {
                    Self::mark_delimiter_stop_byte(table, b'\r', false);
                }
                Some(CompiledDelimToken::Control(DelimToken::LF)) => {
                    Self::mark_delimiter_stop_byte(table, b'\n', false);
                }
                Some(CompiledDelimToken::Control(DelimToken::SP)) => {
                    Self::mark_delimiter_stop_byte(table, b' ', false);
                }
                Some(CompiledDelimToken::Control(DelimToken::HT)) => {
                    Self::mark_delimiter_stop_byte(table, b'\t', false);
                }
                Some(CompiledDelimToken::Control(DelimToken::NUL)) => {
                    Self::mark_delimiter_stop_byte(table, 0, false);
                }
                Some(CompiledDelimToken::Control(DelimToken::FF)) => {
                    Self::mark_delimiter_stop_byte(table, 0x0C, false);
                }
                Some(CompiledDelimToken::Control(DelimToken::VT)) => {
                    Self::mark_delimiter_stop_byte(table, 0x0B, false);
                }
                Some(CompiledDelimToken::Control(DelimToken::RawByte(rb)))
                    if !is_utf8_payload || *rb < 0x80 =>
                {
                    Self::mark_delimiter_stop_byte(table, *rb, false);
                }
                Some(CompiledDelimToken::Control(DelimToken::CharRef(v))) if *v < 0x80 => {
                    Self::mark_delimiter_stop_byte(table, *v as u8, ignore_case);
                }
                _ => return false,
            }
        }
        true
    }

    /// Builds a 256-entry first-byte stop table for pre-compiled UTF-8/ASCII delimiters
    /// (including `%NL;`, control entities, and multi-alternative literals).
    pub(super) fn build_compiled_stop_table(
        &self,
        compiled_sep: Option<&crate::schema::semantic::CompiledDelimiter>,
        compiled_term: Option<&crate::schema::semantic::CompiledDelimiter>,
        is_utf8_payload: bool,
    ) -> Option<[bool; 256]> {
        if !self.reader.is_byte_aligned()
            || !matches!(
                self.delim_encoding,
                crate::encoding::EncodingKind::Utf8 | crate::encoding::EncodingKind::Ascii
            )
        {
            return None;
        }
        let mut table = [false; 256];
        for compiled in [compiled_sep, compiled_term].into_iter().flatten() {
            if !Self::mark_compiled_delimiter_stop_bytes(
                &mut table,
                compiled,
                &self.delim_encoding,
                self.delim_ignore_case,
                is_utf8_payload,
            ) {
                return None;
            }
        }
        for delim in self.in_scope_delimiters.iter().chain(
            self.in_scope_terminators
                .iter()
                .filter(|d| !d.mirrored_in_delimiters),
        ) {
            if !delim.text.is_empty() {
                let compiled = delim.compiled.as_deref()?;
                if !Self::mark_compiled_delimiter_stop_bytes(
                    &mut table,
                    compiled,
                    &delim.encoding,
                    delim.ignore_case,
                    is_utf8_payload,
                ) {
                    return None;
                }
            }
        }
        Some(table)
    }

    pub(crate) fn read_utf8_char_bytes(
        &mut self,
        bytes: &mut Vec<u8>,
        needed_len: Option<usize>,
    ) -> DFDLResult<()> {
        let eof_err = || {
            if let Some(n) = needed_len {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Insufficient text data for explicit length scalar (needed {})",
                        n
                    ),
                )
            } else {
                DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Insufficient text data for explicit length scalar",
                )
            }
        };
        if self.reader.is_eof() {
            return Err(eof_err());
        }
        let lead = self.reader.read_bits(8)? as u8;
        try_push(bytes, lead)?;
        let extra = match lead {
            0x00..=0x7F => 0,
            0xC0..=0xDF => 1,
            0xE0..=0xEF => 2,
            0xF0..=0xF4 => 3,
            _ => 0,
        };
        for pos in 0..extra {
            if self.reader.available_bits() < 8 {
                break;
            }
            let cp = self.reader.checkpoint();
            let b = self.reader.read_bits(8)? as u8;
            let valid_cont = if pos == 0 {
                match lead {
                    0xC0 | 0xC1 => (0x80..=0xBF).contains(&b),
                    0xE0 => (0xA0..=0xBF).contains(&b),
                    0xED => (0x80..=0x9F).contains(&b),
                    0xF0 => (0x90..=0xBF).contains(&b),
                    0xF4 => (0x80..=0x8F).contains(&b),
                    _ => (0x80..=0xBF).contains(&b),
                }
            } else {
                (0x80..=0xBF).contains(&b)
            };
            if !valid_cont {
                // Malformed UTF-8 maximal subpart: rewind so `b` begins the next character.
                let _ = self.reader.rollback(cp);
                break;
            }
            try_push(bytes, b)?;
        }
        Ok(())
    }

    pub(crate) fn check_mandatory_alignment(&self, encoding: &crate::encoding::EncodingKind) -> DFDLResult<()> {
        let align = encoding.mandatory_alignment_bits();

        if align > 1 {
            let bit_pos = self.alignment_bit_position();
            if !bit_pos.is_multiple_of(align) {
                let bit_in_byte_1based = bit_pos.saturating_add(1);
                let msg = alloc::format!(
                    "Parse Error: charset not byte aligned: current bit position is {}",
                    bit_in_byte_1based
                );
                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
            }
        }
        Ok(())
    }

}
