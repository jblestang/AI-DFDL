//! Aviation DFI Alpha character encoding implementation (`X-DFDL-6-BIT-DFI-746`).
//!
//! Conforms to NATO and aviation standards (DFI 746, 747, 336, 769):
//! Codes `0..=25` represent uppercase letters `'A'..'Z'`.
//!
//! Normative reference: [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140), [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::encoding::traits::Encoding;
use crate::error::DFDLResult;
use crate::util::try_push;

/// Lookup table variant for DFI aviation encodings (`DFI-746`, `DFI-747`, `DFI-336`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DfiTable {
    /// Standard alpha table (`0..=25` -> `'A'..='Z'`).
    #[default]
    Alpha,
    /// 4-bit DFI-746-DUI-002 table (0..15 -> `'A'..'N', 'P'..'Q'`).
    Dfi746Bit4,
    /// 3-bit DFI-747-DUI-001 table (`b"ABGHJKLM"`).
    Dfi747Dui001,
    /// 3-bit DFI-336-DUI-001 table (`b"12345678"`).
    Dfi336Dui001,
}

impl DfiTable {
    #[inline]
    const fn lookup_slice(self) -> Option<&'static [u8]> {
        match self {
            Self::Alpha => None,
            Self::Dfi746Bit4 => Some(b"ABCDEFGHIJKLMNPQ"),
            Self::Dfi747Dui001 => Some(b"ABGHJKLM"),
            Self::Dfi336Dui001 => Some(b"12345678"),
        }
    }
}

/// Aviation DFI Alpha (DFI 746/747/336) character encoding handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DfiAlphaEncoding {
    /// Number of bits per character code unit (typically 6, 4, or 3).
    pub bit_width: usize,
    /// Lookup table variant for code-to-character mapping.
    pub table: DfiTable,
}

impl Default for DfiAlphaEncoding {
    fn default() -> Self {
        Self {
            bit_width: 6,
            table: DfiTable::Alpha,
        }
    }
}

impl Encoding for DfiAlphaEncoding {
    /// Canonical DFDL encoding identifier.
    #[inline]
    fn name(&self) -> &str {
        match self.table {
            DfiTable::Alpha => "X-DFDL-6-BIT-DFI-746",
            DfiTable::Dfi746Bit4 => "X-DFDL-4-BIT-DFI-746-DUI-002",
            DfiTable::Dfi747Dui001 => "X-DFDL-3-BIT-DFI-747-DUI-001",
            DfiTable::Dfi336Dui001 => "X-DFDL-3-BIT-DFI-336-DUI-001",
        }
    }

    /// Decodes raw bytes into uppercase ASCII letters.
    fn decode_text_bytes(&self, bytes: &[u8]) -> DFDLResult<String> {
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            out.push(self.decode_sub_byte_char(b as u64));
        }
        Ok(out)
    }

    /// Decodes raw bytes into text with character offset mappings.
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        let text = self.decode_text_bytes(bytes).unwrap_or_default();
        let mut offsets = Vec::with_capacity(bytes.len().saturating_add(1));
        for i in 0..=bytes.len() {
            let _ = try_push(&mut offsets, i);
        }
        (text, offsets)
    }

    /// Encodes uppercase letters into individual code point bytes.
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len());
        for ch in text.chars() {
            let (code, _) = self
                .encode_sub_byte_char(ch)
                .unwrap_or((self.sub_byte_replacement_code(), 8));
            out.push(code as u8);
        }
        out
    }

    /// Returns the first non-alphabetic character that cannot be encoded.
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|&c| self.strict_sub_byte_code(c).is_none())
    }

    /// Number of bits per character code unit (`bit_width`).
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Some(self.bit_width)
    }

    /// Unit alignment in bits (1 bit for sub-byte streams).
    #[inline]
    fn unit_bits(&self) -> usize {
        1
    }

    /// Mandatory bit alignment (1 bit for packed representations).
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Strictly decodes integer code using the configured DFI lookup table (`None` if unmapped).
    #[inline]
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        if let Some(tbl) = self.table.lookup_slice() {
            return tbl.get(code as usize).copied().map(char::from);
        }
        if code < 26 {
            Some((b'A'.saturating_add(code as u8)) as char)
        } else {
            None
        }
    }

    /// Decodes integer code using the configured DFI lookup table.
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        self.decode_sub_byte_char_strict(code).unwrap_or('\u{FFFD}')
    }

    /// Strictly maps character to code according to the configured DFI table.
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        if let Some(tbl) = self.table.lookup_slice() {
            let target = match self.table {
                DfiTable::Dfi336Dui001 => ch,
                _ => ch.to_ascii_uppercase(),
            };
            if !target.is_ascii() {
                return None;
            }
            return tbl
                .iter()
                .position(|&b| b == target as u8)
                .map(|i| i as u64);
        }
        let up = ch.to_ascii_uppercase();
        up.is_ascii_uppercase()
            .then(|| (up as u64).saturating_sub('A' as u64))
    }

    /// Default replacement code point (`0` = 'A').
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        0
    }
}
