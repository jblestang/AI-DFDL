//! ISO-8859-1 (Latin-1) character encoding implementation.
//!
//! Normative reference: [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::DFDLResult;
use crate::util::try_push;
use super::traits::Encoding;

/// ISO-8859-1 (Latin-1 / CP1252 subset) character encoding handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Iso8859_1Encoding;

impl Encoding for Iso8859_1Encoding {
    #[inline]
    fn name(&self) -> &str {
        "ISO-8859-1"
    }

    fn decode_text_bytes(&self, bytes: &[u8]) -> DFDLResult<String> {
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            out.push(b as char);
        }
        Ok(out)
    }

    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        let text = self.decode_text_bytes(bytes).unwrap_or_default();
        let mut offsets = Vec::with_capacity(bytes.len().saturating_add(1));
        for i in 0..=bytes.len() {
            let _ = try_push(&mut offsets, i);
        }
        (text, offsets)
    }

    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len());
        for ch in text.chars() {
            let u = ch as u32;
            let b = if u <= 255 { u as u8 } else { b'?' };
            out.push(b);
        }
        out
    }

    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|c| (*c as u32) > 255)
    }

    #[inline]
    fn unit_bits(&self) -> usize {
        8
    }

    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        8
    }
}

/// Windows-1252 (`0x80..=0x9F` printable codepage extension over Latin-1) encoding handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Cp1252Encoding;

/// Microsoft Windows-1252 Unicode mapping table for bytes `0x80..=0x9F` (`U+FFFD` for undefined holes).
const CP1252_HIGH_MAP: [char; 32] = [
    '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{FFFD}', '\u{017D}', '\u{FFFD}',
    '\u{FFFD}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{FFFD}', '\u{017E}', '\u{0178}',
];

impl Cp1252Encoding {
    /// Decodes a single Windows-1252 byte into Unicode.
    #[inline]
    pub(crate) fn decode_byte(b: u8) -> char {
        if (0x80..=0x9F).contains(&b) {
            CP1252_HIGH_MAP
                .get(b.saturating_sub(0x80) as usize)
                .copied()
                .unwrap_or('\u{FFFD}')
        } else {
            b as char
        }
    }

    /// Encodes a Unicode scalar into a single Windows-1252 byte if representable.
    #[inline]
    pub(crate) fn encode_char(ch: char) -> Option<u8> {
        let u = ch as u32;
        if u <= 0x7F || (0xA0..=0xFF).contains(&u) {
            return Some(u as u8);
        }
        CP1252_HIGH_MAP
            .iter()
            .position(|&mapped| mapped != '\u{FFFD}' && mapped == ch)
            .map(|idx| 0x80u8.saturating_add(idx as u8))
    }

    /// Returns `true` if `bytes` contains any undefined Windows-1252 hole (`0x81`, `0x8D`, `0x8F`, `0x90`, `0x9D`).
    #[inline]
    pub(crate) fn has_malformed_bytes(bytes: &[u8]) -> bool {
        bytes
            .iter()
            .any(|&b| matches!(b, 0x81 | 0x8D | 0x8F | 0x90 | 0x9D))
    }
}

impl Encoding for Cp1252Encoding {
    #[inline]
    fn name(&self) -> &str {
        "windows-1252"
    }

    fn decode_text_bytes(&self, bytes: &[u8]) -> DFDLResult<String> {
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            out.push(Self::decode_byte(b));
        }
        Ok(out)
    }

    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        let text = self.decode_text_bytes(bytes).unwrap_or_default();
        let mut offsets = Vec::with_capacity(bytes.len().saturating_add(1));
        for i in 0..=bytes.len() {
            let _ = try_push(&mut offsets, i);
        }
        (text, offsets)
    }

    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len());
        for ch in text.chars() {
            out.push(Self::encode_char(ch).unwrap_or(b'?'));
        }
        out
    }

    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        text.chars().find(|&c| Self::encode_char(c).is_none())
    }

    #[inline]
    fn has_malformed_input(&self, bytes: &[u8]) -> bool {
        Self::has_malformed_bytes(bytes)
    }

    #[inline]
    fn unit_bits(&self) -> usize {
        8
    }

    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        8
    }
}
