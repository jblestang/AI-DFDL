//! Aviation DFI Alpha character encoding implementation (`X-DFDL-6-BIT-DFI-746` and variants).
//!
//! # Architecture & Role
//! Implements the `Encoding` trait for NATO / aviation Data Field Identifier (DFI)
//! sub-byte character encodings (`DFI-746`, `DFI-747`, `DFI-336`, `DFI-769`) within
//! `crate::sub_byte`.
//!
//! # Key Invariants
//! - Standard `DfiTable::Alpha` maps codes `0..=25` to uppercase ASCII `'A'..='Z'`
//!   and is case-insensitive on input (intentional extension; DFDL §11 `ignoreCase`
//!   applies only on parse).
//! - Table-backed variants (`Dfi746Bit4`, `Dfi747Dui001`, `Dfi336Dui001`) map
//!   0-based integer indices into fixed ASCII lookup tables.
//! - Valid `bit_width` range is `1..=6` (width `0` yields an empty code space `max_codes = 0`).
//! - Sub-byte bit packing and unpacking are driven by `char_bits()` (`bit_width`),
//!   `unit_bits()` (`1`), and `mandatory_alignment_bits()` (`1`), while byte-slice
//!   methods (`decode_text_bytes`, `encode_text_string`) treat each `u8` as one
//!   unpacked code point.
//! - Strict decoding returns `None` for out-of-range codes; lossy decoding emits
//!   U+FFFD (`'\u{FFFD}'`); lossy encoding substitutes code `0`.
//!
//! # Normative References (GFD-R-P.240)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
//! - [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{try_push, try_push_char, try_reserve_string, try_reserve_vec, EncodingResult};
use crate::traits::Encoding;

/// Selects the character mapping table used by `DfiAlphaEncoding`.
///
/// Each variant corresponds to a specific NATO / aviation Data Field Identifier
/// (DFI) / Data Use Identifier (DUI) sub-byte alphabet and determines both the
/// canonical `X-DFDL-*` encoding name and the code-to-character mapping rules.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DfiTable {
    /// Standard alphabetic table mapping codes `0..=25` to ASCII `'A'..='Z'`.
    ///
    /// Used by `X-DFDL-6-BIT-DFI-746` (and related 5/6-bit alpha fields). Codes
    /// `>= 26` are unmapped.
    #[default]
    Alpha,
    /// 4-bit `DFI-746-DUI-002` lookup table (`b"ABCDEFGHIJKLMNPQ"`).
    ///
    /// Maps 4-bit codes `0..=15` to `'A'..='N'` and `'P'..='Q'`, intentionally
    /// omitting `'O'` to prevent confusion with zero (`'0'`).
    Dfi746Bit4,
    /// 3-bit `DFI-747-DUI-001` lookup table (`b"ABGHJKLM"`).
    ///
    /// Maps 3-bit codes `0..=7` to the eight tactical indicator letters
    /// `'A'`, `'B'`, `'G'`, `'H'`, `'J'`, `'K'`, `'L'`, and `'M'`.
    Dfi747Dui001,
    /// 3-bit `DFI-336-DUI-001` lookup table (`b"12345678"`).
    ///
    /// Maps 3-bit codes `0..=7` to 1-based ASCII digits `'1'..='8'`.
    Dfi336Dui001,
}

impl DfiTable {
    /// Returns the fixed ASCII lookup slice for table-driven DFI variants.
    ///
    /// # Returns
    /// - `None` for `DfiTable::Alpha`, whose `0..=25` codes are computed
    ///   arithmetically relative to `b'A'`.
    /// - `Some(&'static [u8])` indexed by 0-based code value for fixed-table
    ///   variants (`Dfi746Bit4`, `Dfi747Dui001`, `Dfi336Dui001`).
    #[inline]
    const fn lookup_slice(self) -> Option<&'static [u8]> {
        match self {
            // `Alpha` derives characters directly via `'A' + code` rather than a static table.
            Self::Alpha => None,
            Self::Dfi746Bit4 => Some(b"ABCDEFGHIJKLMNPQ"),
            Self::Dfi747Dui001 => Some(b"ABGHJKLM"),
            Self::Dfi336Dui001 => Some(b"12345678"),
        }
    }
}

/// Aviation DFI Alpha (`DFI 746/747/336`) character encoding handler.
///
/// Combines a bit width (`bit_width` bits per character) with a `DfiTable`
/// mapping strategy to implement `Encoding` for packed sub-byte DFI fields.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DfiAlphaEncoding {
    /// Number of bits per character code unit in the packed stream (typically `6`, `4`, or `3`).
    pub bit_width: usize,
    /// Lookup table variant governing code-to-character mapping and canonical DFDL name.
    pub table: DfiTable,
}

impl Default for DfiAlphaEncoding {
    /// Creates the default 6-bit DFI-746 alpha encoding (`X-DFDL-6-BIT-DFI-746`).
    ///
    /// # Returns
    /// A `DfiAlphaEncoding` configured with `bit_width = 6` and `table = DfiTable::Alpha`.
    fn default() -> Self {
        Self {
            bit_width: 6,
            table: DfiTable::Alpha,
        }
    }
}

impl DfiAlphaEncoding {
    /// Returns the exclusive upper bound on representable code values for `self.bit_width`.
    ///
    /// Width `0` returns `0` (no valid codes); widths `>= 64` saturate to `u64::MAX`.
    #[inline]
    fn max_codes(&self) -> u64 {
        if self.bit_width == 0 {
            return 0;
        }
        u32::try_from(self.bit_width)
            .ok()
            .and_then(|w| 1u64.checked_shl(w))
            .unwrap_or(u64::MAX)
    }
}

/// Implements DFDL `Encoding` semantics for aviation DFI sub-byte alphabets.
impl Encoding for DfiAlphaEncoding {
    /// Returns the canonical DFDL encoding name for the configured `DfiTable`.
    ///
    /// # Returns
    /// A static string slice matching the `X-DFDL-*-BIT-DFI-*` identifier.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    #[inline]
    fn name(&self) -> &str {
        match self.table {
            DfiTable::Alpha if self.bit_width == 3 => "X-DFDL-3-BIT-DFI-746-DUI-002",
            DfiTable::Alpha => "X-DFDL-6-BIT-DFI-746",
            DfiTable::Dfi746Bit4 => "X-DFDL-4-BIT-DFI-746-DUI-002",
            DfiTable::Dfi747Dui001 => "X-DFDL-3-BIT-DFI-747-DUI-001",
            DfiTable::Dfi336Dui001 => "X-DFDL-3-BIT-DFI-336-DUI-001",
        }
    }

    /// Decodes a slice of unpacked 1-byte-per-codepoint values into a `String`.
    ///
    /// Each byte in `bytes` is zero-extended to `u64` and decoded via
    /// `decode_sub_byte_char`, yielding U+FFFD (`'\u{FFFD}'`) for unmapped codes.
    ///
    /// # Arguments
    /// - `bytes`: Slice of unpacked raw code bytes (one code point per byte).
    ///
    /// # Returns
    /// `Ok(String)` containing one decoded Unicode scalar per input byte.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        let mut out = String::new();
        try_reserve_string(&mut out, bytes.len())?;
        for &b in bytes {
            try_push_char(&mut out, self.decode_sub_byte_char(u64::from(b)))?;
        }
        Ok(out)
    }

    /// Decodes unpacked code bytes into text along with 1:1 byte offset mappings.
    ///
    /// On OOM, stops cleanly keeping `offsets` aligned with decoded characters.
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        let mut text = String::new();
        let mut offsets = Vec::new();
        let _ = try_reserve_string(&mut text, bytes.len());
        let _ = try_reserve_vec(&mut offsets, bytes.len().saturating_add(1));
        for (i, &b) in bytes.iter().enumerate() {
            if try_push(&mut offsets, i).is_err()
                || try_push_char(&mut text, self.decode_sub_byte_char(u64::from(b))).is_err()
            {
                if offsets.len() > text.chars().count() {
                    offsets.pop();
                }
                return (text, offsets);
            }
        }
        let _ = try_push(&mut offsets, bytes.len());
        (text, offsets)
    }

    /// Encodes a Unicode string into unpacked 1-byte-per-codepoint values.
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = try_reserve_vec(&mut out, text.len());
        for ch in text.chars() {
            let (code, _) = self
                .encode_sub_byte_char(ch)
                .unwrap_or((self.sub_byte_replacement_code(), 8));
            if try_push(&mut out, code as u8).is_err() {
                break;
            }
        }
        out
    }

    /// Returns `true` if any unpacked byte in `bytes` is unmapped in this DFI table.
    #[inline]
    fn has_malformed_input(&self, bytes: &[u8]) -> bool {
        bytes
            .iter()
            .any(|&b| self.decode_sub_byte_char_strict(u64::from(b)).is_none())
    }

    /// Finds the first character in `text` that cannot be represented in this DFI table.
    ///
    /// # Arguments
    /// - `text`: Input UTF-8 string slice to validate under strict encoding rules.
    ///
    /// # Returns
    /// `Some(char)` for the first unmappable scalar, or `None` if all characters map cleanly.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars()
            .find(|&c| self.strict_sub_byte_code(c).is_none())
    }

    /// Returns the configured bit width per character code unit (`Some(self.bit_width)`).
    ///
    /// # Returns
    /// `Some(usize)` indicating this encoding operates at sub-byte bit granularity.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Some(self.bit_width)
    }

    /// Returns the minimum addressable unit width in bits (`1` bit for packed sub-byte streams).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn unit_bits(&self) -> usize {
        1
    }

    /// Returns the mandatory bit alignment (`1` bit; no byte-boundary alignment required).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Strictly decodes an integer sub-byte code using the configured `DfiTable`.
    ///
    /// # Arguments
    /// - `code`: Unsigned integer code value extracted from a `bit_width`-wide field.
    ///
    /// # Returns
    /// `Some(char)` when `code` lies within the active table's defined domain, or
    /// `None` if `code` is out of range (`>= tbl.len()` or `>= 26` for `Alpha`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        let max_codes = self.max_codes();
        if code >= max_codes {
            return None;
        }
        // Table-backed variants index directly into their static ASCII slice without truncation.
        if let Some(tbl) = self.table.lookup_slice() {
            let idx = usize::try_from(code).ok()?;
            return tbl.get(idx).copied().map(char::from);
        }
        // Standard `Alpha` only defines codes `0..26` (bounded by `bit_width`) for uppercase `'A'..='Z'`.
        if code < 26 {
            Some((b'A'.saturating_add(code as u8)) as char)
        } else {
            None
        }
    }

    /// Lossily decodes an integer sub-byte code using the configured `DfiTable`.
    ///
    /// # Arguments
    /// - `code`: Unsigned integer code value extracted from a `bit_width`-wide field.
    ///
    /// # Returns
    /// The mapped ASCII character, or `'\u{FFFD}'` when `decode_sub_byte_char_strict`
    /// returns `None`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        self.decode_sub_byte_char_strict(code).unwrap_or('\u{FFFD}')
    }

    /// Strictly encodes a character into its 0-based DFI code point.
    ///
    /// Alphabetic variants fold ASCII lowercase letters to uppercase before lookup,
    /// whereas `DfiTable::Dfi336Dui001` matches digits `'1'..='8'` verbatim.
    ///
    /// # Arguments
    /// - `ch`: Unicode scalar value to map to a DFI code point.
    ///
    /// # Returns
    /// `Some(u64)` with the 0-based table index, or `None` if `ch` is non-ASCII or
    /// absent from the active DFI table.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        let max_codes = self.max_codes();
        if max_codes == 0 {
            return None;
        }
        if let Some(tbl) = self.table.lookup_slice() {
            // Preserve digits verbatim for `Dfi336Dui001`; uppercase letters for alpha tables.
            let target = match self.table {
                DfiTable::Dfi336Dui001 => ch,
                _ => ch.to_ascii_uppercase(),
            };
            // Reject non-ASCII scalars before casting `target as u8` to prevent truncation.
            if !target.is_ascii() {
                return None;
            }
            let code = tbl
                .iter()
                .position(|&b| b == target as u8)
                .map(|i| i as u64)?;
            return (code < max_codes).then_some(code);
        }
        // Standard `Alpha` accepts `'A'..='Z'` (case-insensitive) mapped to `0..=25`, bounded by `bit_width`.
        let up = ch.to_ascii_uppercase();
        if !up.is_ascii_uppercase() {
            return None;
        }
        let code = (up as u64).saturating_sub('A' as u64);
        (code < max_codes).then_some(code)
    }

    /// Returns the replacement code point (`0`) substituted for unmappable characters.
    ///
    /// Code `0` corresponds to `'A'` in alphabetic tables and `'1'` in `Dfi336Dui001`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        0
    }
}
