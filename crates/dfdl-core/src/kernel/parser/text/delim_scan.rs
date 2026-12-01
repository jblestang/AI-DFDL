//! Delimiter lookahead scanning, ASCII stop tables, UTF-8 character framing, and alignment checks.

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::io::traits::ByteSource;
use crate::util::try_push;

use super::super::ParserEngine;

impl<'a, S: ByteSource> ParserEngine<'a, S> {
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

    /// Peeks a simple literal delimiter directly from `reader.peek_bytes` without heap allocation.
    #[inline]
    pub(super) fn peek_simple_ascii_delimiter(&self, delim: &str, ignore_case: bool) -> bool {
        if delim.is_empty() {
            return false;
        }
        let target = delim.as_bytes();
        let Some(slice) = self.reader.peek_bytes(target.len()) else {
            return false;
        };
        if slice.len() < target.len() {
            return false;
        }
        if ignore_case {
            slice.eq_ignore_ascii_case(target)
        } else {
            slice == target
        }
    }

    /// Checks active simple literal separators/terminators and in-scope delimiters with zero allocations.
    #[inline]
    pub(super) fn is_at_any_simple_ascii_delimiter(
        &self,
        sep_str: Option<&str>,
        term_str: Option<&str>,
    ) -> bool {
        if let Some(sep) = sep_str {
            if self.peek_simple_ascii_delimiter(sep, self.delim_ignore_case) {
                return true;
            }
        }
        if let Some(term) = term_str {
            if self.peek_simple_ascii_delimiter(term, self.delim_ignore_case) {
                return true;
            }
        }
        self.in_scope_delimiters
            .iter()
            .rev()
            .chain(self.in_scope_terminators.iter().rev())
            .any(|d| self.peek_simple_ascii_delimiter(&d.text, d.ignore_case))
    }

    pub(super) fn is_at_any_compiled_delimiter(
        &mut self,
        compiled_sep: Option<&crate::schema::ir::CompiledDelimiter>,
        compiled_term: Option<&crate::schema::ir::CompiledDelimiter>,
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
            .chain(self.in_scope_terminators.iter())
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
            0xF0..=0xF7 => 3,
            _ => 0,
        };
        for _ in 0..extra {
            if self.reader.is_eof() {
                return Err(eof_err());
            }
            let cp = self.reader.checkpoint();
            let b = self.reader.read_bits(8)? as u8;
            if b & 0xC0 != 0x80 {
                // Malformed sequence: this byte starts the next character.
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
            let bit_pos = self.reader.position().0;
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
