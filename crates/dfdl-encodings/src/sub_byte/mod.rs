//! Sub-byte and packed bit-level character encoding implementations.
//!
//! Conforms to DFDL 1.0 Specification §11 (`dfdl:encoding`) for non-byte-aligned
//! and packed character representations whose code units are 1 to 8 bits wide and
//! aligned on 1-bit boundaries rather than 8-bit octet boundaries.
//!
//! # Architecture Role
//!
//! This module serves two roles in `dfdl-encodings`:
//! 1. It organizes each concrete encoding into an isolated, zero-sized (or small
//!    parameterized) handler module implementing the `Encoding` trait.
//! 2. It exposes `SubByteVariant` and `SubByteEncoding`, a static enum-dispatch
//!    facade that implements `Encoding` without heap allocation or dynamic
//!    trait objects (`no_std` + `alloc` compatible, `Copy + Send + Sync + 'static`).
//!
//! # Code-Unit vs. Bitstream Contract
//!
//! Sub-byte character encodings split bit-level framing from code-point mapping:
//! - **Bit-stream framing** (`unit_bits() == 1`, `mandatory_alignment_bits() == 1`,
//!   `char_bits() == Some(width)`) informs the parser/unparser bit-reader and
//!   bit-writer how many bits to extract or pack per character.
//! - **Code-unit mapping** (`decode_sub_byte_char`, `decode_sub_byte_char_strict`,
//!   `strict_sub_byte_code`, `sub_byte_replacement_code`) translates between
//!   right-aligned `u64` code words and Unicode scalar `char` values.
//! - **Unpacked byte-slice helpers** (`decode_text_bytes`,
//!   `decode_text_bytes_with_offsets`, `encode_text_string`) treat each `&[u8]`
//!   element as one already-unpacked code-unit byte for callers operating on
//!   pre-extracted code arrays.
//!
//! # Submodules
//!
//! - `bits`: 1-bit binary representation (`X-DFDL-BITS`)
//! - `base4`: 2-bit base-4 representation (`X-DFDL-BASE4`)
//! - `octal`: 3-bit octal representation (`X-DFDL-OCTAL`)
//! - `hex`: 4-bit hexadecimal representation (`X-DFDL-HEX`)
//! - `packed_5bit`: 5-bit packed representation (`X-DFDL-5-BIT-PACKED`)
//! - `packed_6bit`: 6-bit US-ASCII packed representation (`X-DFDL-US-ASCII-6-BIT-PACKED`)
//! - `icao`: 6-bit ICAO Annex 10 representation (`X-DFDL-ICAO-6-BIT`)
//! - `packed_7bit`: 7-bit US-ASCII packed representation (`X-DFDL-US-ASCII-7-BIT-PACKED`)
//! - `packed_8bit`: 8-bit packed representation (`X-DFDL-8-BIT-PACKED`)
//! - `packed_8bit_reverse`: 8-bit bitwise-inverted representation (`X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE`)
//! - `dfi_alpha`: Aviation DFI 746/747/336 alpha representation (`X-DFDL-6-BIT-DFI-746` and variants)
//! - `dfi_264`: Tactical DFI-264-DUI-001 representation (`X-DFDL-6-BIT-DFI-264-DUI-001`)
//! - `dfi_1661`: Tactical DFI-1661-DUI-001 representation (`X-DFDL-5-BIT-DFI-1661-DUI-001`)
//!
//! # Normative References (GFD-R-P.240)
//!
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) — Common Content and Framing Properties (`dfdl:encoding`, `dfdl:bitOrder`)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Character Encoding and Decoding Errors
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Aligned Data & Mandatory Text Alignment
//! - [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252) — DFDL Standard Encodings
//! - [DFDL 1.0 §33.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570256) — `X-DFDL-US-ASCII-7-BIT-PACKED`
//! - [DFDL 1.0 §33.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570264) — `X-DFDL-US-ASCII-6-BIT-PACKED`

// `alloc` is required for `String` and `Vec` return types in `#![no_std]` builds.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{try_push, try_push_char, try_reserve_string, try_reserve_vec, EncodingResult};
use crate::traits::Encoding;

/// Shared `decode_text_bytes` implementation for sub-byte encodings over unpacked code bytes.
#[inline]
pub(crate) fn sub_byte_decode_text_bytes<E: Encoding>(
    enc: &E,
    bytes: &[u8],
) -> EncodingResult<String> {
    let mut out = String::new();
    try_reserve_string(&mut out, bytes.len())?;
    for &b in bytes {
        try_push_char(&mut out, enc.decode_sub_byte_char(u64::from(b)))?;
    }
    Ok(out)
}

/// Shared `decode_text_bytes_with_offsets` implementation keeping `offsets` aligned on OOM.
#[inline]
pub(crate) fn sub_byte_decode_text_bytes_with_offsets<E: Encoding>(
    enc: &E,
    bytes: &[u8],
) -> (String, Vec<usize>) {
    let mut text = String::new();
    let mut offsets = Vec::new();
    let _ = try_reserve_string(&mut text, bytes.len());
    let _ = try_reserve_vec(&mut offsets, bytes.len().saturating_add(1));
    for (i, &b) in bytes.iter().enumerate() {
        if try_push(&mut offsets, i).is_err()
            || try_push_char(&mut text, enc.decode_sub_byte_char(u64::from(b))).is_err()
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

/// Shared `encode_text_string` implementation emitting unpacked per-character code-unit bytes.
#[inline]
pub(crate) fn sub_byte_encode_text_string<E: Encoding>(enc: &E, text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = try_reserve_vec(&mut out, text.len());
    for ch in text.chars() {
        let (code, _) = enc
            .encode_sub_byte_char(ch)
            .unwrap_or((enc.sub_byte_replacement_code(), 8));
        if try_push(&mut out, code as u8).is_err() {
            break;
        }
    }
    out
}

/// Implements the 5 boilerplate `Encoding` slice/validation methods by delegating to
/// the shared `sub_byte_*` helpers in [`crate::sub_byte`].
macro_rules! impl_sub_byte_common_encoding_methods {
    () => {
        /// Decodes unpacked per-character code-unit bytes using `decode_sub_byte_char`.
        #[inline]
        fn decode_text_bytes(
            &self,
            bytes: &[u8],
        ) -> crate::error::EncodingResult<alloc::string::String> {
            crate::sub_byte::sub_byte_decode_text_bytes(self, bytes)
        }

        /// Decodes unpacked code-unit bytes alongside 0-based byte offset mappings.
        #[inline]
        fn decode_text_bytes_with_offsets(
            &self,
            bytes: &[u8],
        ) -> (alloc::string::String, alloc::vec::Vec<usize>) {
            crate::sub_byte::sub_byte_decode_text_bytes_with_offsets(self, bytes)
        }

        /// Encodes characters into unpacked per-character code-unit bytes.
        #[inline]
        fn encode_text_string(&self, text: &str) -> alloc::vec::Vec<u8> {
            crate::sub_byte::sub_byte_encode_text_string(self, text)
        }

        /// Returns `true` if any unpacked byte in `bytes` fails strict sub-byte decoding.
        #[inline]
        fn has_malformed_input(&self, bytes: &[u8]) -> bool {
            bytes
                .iter()
                .any(|&b| self.decode_sub_byte_char_strict(u64::from(b)).is_none())
        }

        /// Returns the first character in `text` that cannot be strictly encoded.
        #[inline]
        fn find_unmappable_char(&self, text: &str) -> Option<char> {
            text.chars()
                .find(|&c| self.strict_sub_byte_code(c).is_none())
        }
    };
}
pub(crate) use impl_sub_byte_common_encoding_methods;

// Concrete sub-byte and packed encoding submodules, ordered by category/width.
pub mod base4;
pub mod bits;
pub mod dfi_1661;
pub mod dfi_264;
pub mod dfi_alpha;
pub mod hex;
pub mod icao;
pub mod octal;
pub mod packed_5bit;
pub mod packed_6bit;
pub mod packed_7bit;
pub mod packed_8bit;
pub mod packed_8bit_reverse;

// Re-export concrete handler types and lookup tables for direct callers.
pub use base4::Base4Encoding;
pub use bits::BitsEncoding;
pub use dfi_1661::Dfi1661Dui001Encoding;
pub use dfi_264::Dfi264Dui001Encoding;
pub use dfi_alpha::{DfiAlphaEncoding, DfiTable};
pub use hex::HexEncoding;
pub use icao::IcaoEncoding;
pub use octal::OctalEncoding;
pub use packed_5bit::{Packed5BitEncoding, PACKED_5BIT_CHARS};
pub use packed_6bit::Packed6BitEncoding;
pub use packed_7bit::Packed7BitEncoding;
pub use packed_8bit::Packed8BitEncoding;
pub use packed_8bit_reverse::Packed8BitReverseEncoding;

/// Discriminated union selecting a concrete sub-byte or packed character encoding.
///
/// Used by `SubByteEncoding` to dispatch `Encoding` trait operations statically
/// across all supported DFDL sub-byte radix, packed ASCII/ICAO, and aviation/tactical
/// DFI encodings.
///
/// # Normative References
///
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubByteVariant {
    /// 1-bit binary radix encoding (`X-DFDL-BITS`), 1 bit per character.
    ///
    /// Maps code `0` to `'0'` and `1` to `'1'`. Unmapped characters fall back
    /// to replacement code `0` when encoding.
    Bits,
    /// 2-bit quaternary radix encoding (`X-DFDL-BASE4`), 2 bits per character.
    ///
    /// Maps codes `0..=3` to `'0'..='3'` (masking higher bits with `& 0x03` on
    /// non-strict decode) and uses replacement code `0`.
    Base4,
    /// 3-bit octal radix encoding (`X-DFDL-OCTAL`), 3 bits per character.
    ///
    /// Maps codes `0..=7` to `'0'..='7'` (masking higher bits with `& 0x07` on
    /// non-strict decode) and uses replacement code `0`.
    Octal,
    /// 4-bit hexadecimal radix encoding (`X-DFDL-HEX`), 4 bits per character.
    ///
    /// Maps codes `0..=15` to uppercase `'0'..='9'` and `'A'..='F'` on decode;
    /// accepts both uppercase and lowercase hex digits on encode (`replacement = 0`).
    Hex,
    /// 5-bit packed alphanumeric encoding (`X-DFDL-5-BIT-PACKED`), 5 bits per character.
    ///
    /// Uses `PACKED_5BIT_CHARS`: codes `0..=7` represent `'0'..='7'`, and codes
    /// `8..=31` represent `'A'..='Z'` omitting `'I'` and `'O'`. On encode, `'O'`
    /// and `'I'` alias to codes `0` and `1` (`'0'` and `'1'`); replacement code is `29`.
    Packed5Bit,
    /// 6-bit packed US-ASCII encoding (`X-DFDL-US-ASCII-6-BIT-PACKED`), 6 bits per character.
    ///
    /// Encodes printable ASCII `0x20..=0x5F` via `ch & 0x3F`. On decode, 6-bit
    /// codes `< 32` are shifted by `+ 0x40` back into `0x40..=0x5F`; replacement
    /// code is `0x1F` (`'_'` / `0x5F & 0x3F`).
    ///
    /// Reference: [DFDL 1.0 Appendix D.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570264).
    Packed6Bit,
    /// 6-bit ICAO Annex 10 encoding (`X-DFDL-ICAO-6-BIT`), 6 bits per character.
    ///
    /// Maps `1..=26` to `'A'..='Z'`, `48..=57` to `'0'..='9'`, and `0` or `32` to `' '`.
    /// Unmapped codes decode strictly as `None` or leniently as `'\u{FFFD}'`;
    /// replacement code on encode is `32` (`' '`).
    Icao,
    /// 7-bit packed US-ASCII encoding (`X-DFDL-US-ASCII-7-BIT-PACKED`), 7 bits per character.
    ///
    /// Maps 7-bit ASCII `0..=127`; codes `> 127` decode to `'?'`, and unmappable
    /// non-ASCII characters encode as replacement code `0x3F` (`'?'`).
    ///
    /// Reference: [DFDL 1.0 Appendix D.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570256).
    Packed7Bit,
    /// 8-bit packed ISO-8859-1-compatible encoding (`X-DFDL-8-BIT-PACKED`), 8 bits per character.
    ///
    /// Maps codes `0..=255` directly to Unicode scalar points `U+0000..=U+00FF`
    /// on 1-bit boundaries (`unit_bits = 1`), with replacement code `0`.
    Packed8Bit,
    /// 8-bit packed bitwise-inverted encoding (`X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE`),
    /// 8 bits per character.
    ///
    /// Applies an octet complement (`255 - code`) for both decoding and encoding
    /// of ISO-8859-1 characters `0..=255`, with replacement code `0`.
    Packed8BitReverse,
    /// Parameterized NATO/aviation DFI alpha character encoding (`DFI-746`, `DFI-747`, `DFI-336`).
    ///
    /// Selects between the standard 6-bit `'A'..='Z'` alpha mapping and compact
    /// 3-bit or 4-bit tactical DUI lookup tables via `table`.
    DfiAlpha {
        /// Number of bits per character code unit (typically `6`, `4`, or `3` bits).
        bit_width: usize,
        /// Lookup table selector governing the DFDL encoding name and code mapping.
        table: DfiTable,
    },
    /// Tactical datalink DFI-264-DUI-001 encoding (`X-DFDL-6-BIT-DFI-264-DUI-001`).
    ///
    /// Maps `0..=9` to `'0'..='9'`, `10` to `' '`, and `11..=36` to `'A'..='Z'`
    /// (case-insensitive on encode).
    Dfi264Dui001 {
        /// Number of bits per character code unit (typically `6` bits).
        bit_width: usize,
    },
    /// Tactical datalink DFI-1661-DUI-001 encoding (`X-DFDL-5-BIT-DFI-1661-DUI-001`).
    ///
    /// Maps `0` to non-breaking space `'\u{00A0}'` and `1..=26` to `'A'..='Z'`
    /// (case-insensitive on encode).
    Dfi1661Dui001 {
        /// Number of bits per character code unit (typically `5` bits).
        bit_width: usize,
    },
}

/// Unified static dispatcher for all sub-byte and bit-packed DFDL character encodings.
///
/// Wraps a `SubByteVariant` value and forwards all `Encoding` trait methods to
/// the corresponding concrete handler without heap allocation. Fixed-parameter
/// variants are available as associated constants (`SubByteEncoding::BITS`, etc.),
/// whereas parameterized DFI encodings are constructed directly with their
/// `bit_width` (and `table` for `SubByteVariant::DfiAlpha`).
///
/// # Normative References
///
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubByteEncoding {
    /// Selected sub-byte encoding variant and any bit-width/table parameters.
    pub variant: SubByteVariant,
}

impl SubByteEncoding {
    /// Preconfigured 1-bit binary encoding (`X-DFDL-BITS`).
    pub const BITS: Self = Self {
        variant: SubByteVariant::Bits,
    };
    /// Preconfigured 2-bit base-4 encoding (`X-DFDL-BASE4`).
    pub const BASE4: Self = Self {
        variant: SubByteVariant::Base4,
    };
    /// Preconfigured 3-bit octal encoding (`X-DFDL-OCTAL`).
    pub const OCTAL: Self = Self {
        variant: SubByteVariant::Octal,
    };
    /// Preconfigured 4-bit hexadecimal encoding (`X-DFDL-HEX`).
    pub const HEX: Self = Self {
        variant: SubByteVariant::Hex,
    };
    /// Preconfigured 5-bit packed encoding (`X-DFDL-5-BIT-PACKED`).
    pub const PACKED_5BIT: Self = Self {
        variant: SubByteVariant::Packed5Bit,
    };
    /// Preconfigured 6-bit packed US-ASCII encoding (`X-DFDL-US-ASCII-6-BIT-PACKED`).
    pub const PACKED_6BIT: Self = Self {
        variant: SubByteVariant::Packed6Bit,
    };
    /// Preconfigured 6-bit ICAO Annex 10 encoding (`X-DFDL-ICAO-6-BIT`).
    pub const ICAO: Self = Self {
        variant: SubByteVariant::Icao,
    };
    /// Preconfigured 7-bit packed US-ASCII encoding (`X-DFDL-US-ASCII-7-BIT-PACKED`).
    pub const PACKED_7BIT: Self = Self {
        variant: SubByteVariant::Packed7Bit,
    };
    /// Preconfigured 8-bit packed encoding (`X-DFDL-8-BIT-PACKED`).
    pub const PACKED_8BIT: Self = Self {
        variant: SubByteVariant::Packed8Bit,
    };
    /// Preconfigured 8-bit bitwise-inverted packed encoding
    /// (`X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE`).
    pub const PACKED_8BIT_REVERSE: Self = Self {
        variant: SubByteVariant::Packed8BitReverse,
    };
}

impl Encoding for SubByteEncoding {
    /// Returns the canonical DFDL `dfdl:encoding` identifier for the active variant.
    ///
    /// For `SubByteVariant::DfiAlpha`, the canonical name is determined by `table`
    /// regardless of any custom `bit_width` override on the variant.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    #[inline]
    fn name(&self) -> &str {
        match self.variant {
            // Simple power-of-two radix and packed ASCII/ICAO identifiers.
            SubByteVariant::Bits => "X-DFDL-BITS",
            SubByteVariant::Base4 => "X-DFDL-BASE4",
            SubByteVariant::Octal => "X-DFDL-OCTAL",
            SubByteVariant::Hex => "X-DFDL-HEX",
            SubByteVariant::Packed5Bit => "X-DFDL-5-BIT-PACKED",
            SubByteVariant::Packed6Bit => "X-DFDL-US-ASCII-6-BIT-PACKED",
            SubByteVariant::Icao => "X-DFDL-ICAO-6-BIT",
            SubByteVariant::Packed7Bit => "X-DFDL-US-ASCII-7-BIT-PACKED",
            SubByteVariant::Packed8Bit => "X-DFDL-8-BIT-PACKED",
            SubByteVariant::Packed8BitReverse => "X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE",
            // DFI Alpha name depends on both the selected aviation DUI table and bit width.
            SubByteVariant::DfiAlpha { bit_width, table } => match table {
                DfiTable::Alpha if bit_width == 3 => "X-DFDL-3-BIT-DFI-746-DUI-002",
                DfiTable::Alpha => "X-DFDL-6-BIT-DFI-746",
                DfiTable::Dfi746Bit4 => "X-DFDL-4-BIT-DFI-746-DUI-002",
                DfiTable::Dfi747Dui001 => "X-DFDL-3-BIT-DFI-747-DUI-001",
                DfiTable::Dfi336Dui001 => "X-DFDL-3-BIT-DFI-336-DUI-001",
            },
            SubByteVariant::Dfi264Dui001 { .. } => "X-DFDL-6-BIT-DFI-264-DUI-001",
            SubByteVariant::Dfi1661Dui001 { .. } => "X-DFDL-5-BIT-DFI-1661-DUI-001",
        }
    }

    /// Decodes a slice of unpacked code-unit bytes into a Unicode `String`.
    ///
    /// # Arguments
    ///
    /// * `bytes` - Slice where each `u8` holds one already-extracted sub-byte
    ///   code word (right-aligned in the byte). Callers reading bit-packed
    ///   streams unpack bits beforehand using `char_bits()`.
    ///
    /// # Returns
    ///
    /// Decoded `String` of length `bytes.len()` in characters (or multi-byte UTF-8
    /// when replacement `'\u{FFFD}'` or Latin-1 `'\u{0080}'..='\u{00FF}'` is emitted).
    ///
    /// # Errors
    ///
    /// Concrete sub-byte decoders apply replacement characters on out-of-range
    /// byte values and currently return `Ok(...)`; strict failure is exposed via
    /// `decode_sub_byte_char_strict`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        match self.variant {
            // Delegate per-byte code decoding to the concrete variant handler.
            SubByteVariant::Bits => BitsEncoding.decode_text_bytes(bytes),
            SubByteVariant::Base4 => Base4Encoding.decode_text_bytes(bytes),
            SubByteVariant::Octal => OctalEncoding.decode_text_bytes(bytes),
            SubByteVariant::Hex => HexEncoding.decode_text_bytes(bytes),
            SubByteVariant::Packed5Bit => Packed5BitEncoding.decode_text_bytes(bytes),
            SubByteVariant::Packed6Bit => Packed6BitEncoding.decode_text_bytes(bytes),
            SubByteVariant::Icao => IcaoEncoding.decode_text_bytes(bytes),
            SubByteVariant::Packed7Bit => Packed7BitEncoding.decode_text_bytes(bytes),
            SubByteVariant::Packed8Bit => Packed8BitEncoding.decode_text_bytes(bytes),
            SubByteVariant::Packed8BitReverse => Packed8BitReverseEncoding.decode_text_bytes(bytes),
            // Parameterized DFI handlers reconstruct their temporary config structs on the stack.
            SubByteVariant::DfiAlpha { bit_width, table } => {
                DfiAlphaEncoding { bit_width, table }.decode_text_bytes(bytes)
            }
            SubByteVariant::Dfi264Dui001 { bit_width } => {
                Dfi264Dui001Encoding { bit_width }.decode_text_bytes(bytes)
            }
            SubByteVariant::Dfi1661Dui001 { bit_width } => {
                Dfi1661Dui001Encoding { bit_width }.decode_text_bytes(bytes)
            }
        }
    }

    /// Decodes unpacked code-unit bytes and records 0-based byte offsets per character.
    ///
    /// # Arguments
    ///
    /// * `bytes` - Slice of unpacked code-unit bytes (`1` byte per code unit).
    ///
    /// # Returns
    ///
    /// A `(String, Vec<usize>)` tuple where `offsets[i]` is the 0-based index in
    /// `bytes` where character `i` begins and the trailing entry equals `bytes.len()`.
    /// For an empty slice, returns `(String::new(), vec![0])` (or empty if push fails).
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        match self.variant {
            // Fixed-width 1-byte-per-unit unpacked offsets (`0..=bytes.len()`).
            SubByteVariant::Bits => BitsEncoding.decode_text_bytes_with_offsets(bytes),
            SubByteVariant::Base4 => Base4Encoding.decode_text_bytes_with_offsets(bytes),
            SubByteVariant::Octal => OctalEncoding.decode_text_bytes_with_offsets(bytes),
            SubByteVariant::Hex => HexEncoding.decode_text_bytes_with_offsets(bytes),
            SubByteVariant::Packed5Bit => Packed5BitEncoding.decode_text_bytes_with_offsets(bytes),
            SubByteVariant::Packed6Bit => Packed6BitEncoding.decode_text_bytes_with_offsets(bytes),
            SubByteVariant::Icao => IcaoEncoding.decode_text_bytes_with_offsets(bytes),
            SubByteVariant::Packed7Bit => Packed7BitEncoding.decode_text_bytes_with_offsets(bytes),
            SubByteVariant::Packed8Bit => Packed8BitEncoding.decode_text_bytes_with_offsets(bytes),
            SubByteVariant::Packed8BitReverse => {
                Packed8BitReverseEncoding.decode_text_bytes_with_offsets(bytes)
            }
            SubByteVariant::DfiAlpha { bit_width, table } => {
                DfiAlphaEncoding { bit_width, table }.decode_text_bytes_with_offsets(bytes)
            }
            SubByteVariant::Dfi264Dui001 { bit_width } => {
                Dfi264Dui001Encoding { bit_width }.decode_text_bytes_with_offsets(bytes)
            }
            SubByteVariant::Dfi1661Dui001 { bit_width } => {
                Dfi1661Dui001Encoding { bit_width }.decode_text_bytes_with_offsets(bytes)
            }
        }
    }

    /// Encodes a Unicode string into unpacked code-unit bytes using replacement fallback.
    ///
    /// # Arguments
    ///
    /// * `text` - Input Unicode string; each `char` is mapped independently.
    ///
    /// # Returns
    ///
    /// A `Vec<u8>` with one byte per input `char`. Any character not representable
    /// in the variant's repertoire is substituted with `sub_byte_replacement_code()`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        match self.variant {
            // Map each scalar char to its right-aligned code byte (or replacement code).
            SubByteVariant::Bits => BitsEncoding.encode_text_string(text),
            SubByteVariant::Base4 => Base4Encoding.encode_text_string(text),
            SubByteVariant::Octal => OctalEncoding.encode_text_string(text),
            SubByteVariant::Hex => HexEncoding.encode_text_string(text),
            SubByteVariant::Packed5Bit => Packed5BitEncoding.encode_text_string(text),
            SubByteVariant::Packed6Bit => Packed6BitEncoding.encode_text_string(text),
            SubByteVariant::Icao => IcaoEncoding.encode_text_string(text),
            SubByteVariant::Packed7Bit => Packed7BitEncoding.encode_text_string(text),
            SubByteVariant::Packed8Bit => Packed8BitEncoding.encode_text_string(text),
            SubByteVariant::Packed8BitReverse => Packed8BitReverseEncoding.encode_text_string(text),
            SubByteVariant::DfiAlpha { bit_width, table } => {
                DfiAlphaEncoding { bit_width, table }.encode_text_string(text)
            }
            SubByteVariant::Dfi264Dui001 { bit_width } => {
                Dfi264Dui001Encoding { bit_width }.encode_text_string(text)
            }
            SubByteVariant::Dfi1661Dui001 { bit_width } => {
                Dfi1661Dui001Encoding { bit_width }.encode_text_string(text)
            }
        }
    }

    /// Scans `text` and returns the first character that cannot be strictly encoded.
    ///
    /// Used before unparsing to enforce `dfdl:encodingErrorPolicy="error"` without
    /// silently substituting replacement codes.
    ///
    /// # Arguments
    ///
    /// * `text` - Candidate Unicode string to validate against the encoding alphabet.
    ///
    /// # Returns
    ///
    /// `Some(ch)` for the first unmappable `char` in `text`, or `None` if every
    /// character has a valid strict mapping (including accepted case/alias rules).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        match self.variant {
            // Check each character via `strict_sub_byte_code` without replacement fallback.
            SubByteVariant::Bits => BitsEncoding.find_unmappable_char(text),
            SubByteVariant::Base4 => Base4Encoding.find_unmappable_char(text),
            SubByteVariant::Octal => OctalEncoding.find_unmappable_char(text),
            SubByteVariant::Hex => HexEncoding.find_unmappable_char(text),
            SubByteVariant::Packed5Bit => Packed5BitEncoding.find_unmappable_char(text),
            SubByteVariant::Packed6Bit => Packed6BitEncoding.find_unmappable_char(text),
            SubByteVariant::Icao => IcaoEncoding.find_unmappable_char(text),
            SubByteVariant::Packed7Bit => Packed7BitEncoding.find_unmappable_char(text),
            SubByteVariant::Packed8Bit => Packed8BitEncoding.find_unmappable_char(text),
            SubByteVariant::Packed8BitReverse => {
                Packed8BitReverseEncoding.find_unmappable_char(text)
            }
            SubByteVariant::DfiAlpha { bit_width, table } => {
                DfiAlphaEncoding { bit_width, table }.find_unmappable_char(text)
            }
            SubByteVariant::Dfi264Dui001 { bit_width } => {
                Dfi264Dui001Encoding { bit_width }.find_unmappable_char(text)
            }
            SubByteVariant::Dfi1661Dui001 { bit_width } => {
                Dfi1661Dui001Encoding { bit_width }.find_unmappable_char(text)
            }
        }
    }

    /// Checks whether any unpacked code byte in `bytes` is unmapped or out-of-range
    /// for this sub-byte encoding under `dfdl:encodingErrorPolicy="error"`.
    #[inline]
    fn has_malformed_input(&self, bytes: &[u8]) -> bool {
        bytes
            .iter()
            .any(|&b| self.decode_sub_byte_char_strict(u64::from(b)).is_none())
    }

    /// Returns the bit width of a single character code unit for bit-stream packing.
    ///
    /// # Returns
    ///
    /// Always `Some(bits)` (in bits, `1..=8` for standard variants or `bit_width`
    /// for parameterized DFI variants), signalling to the bit-stream layer that
    /// characters are read/written at sub-byte bit granularity.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        match self.variant {
            // Static bit widths (1..=8 bits) vs. caller-specified DFI widths.
            SubByteVariant::Bits => BitsEncoding.char_bits(),
            SubByteVariant::Base4 => Base4Encoding.char_bits(),
            SubByteVariant::Octal => OctalEncoding.char_bits(),
            SubByteVariant::Hex => HexEncoding.char_bits(),
            SubByteVariant::Packed5Bit => Packed5BitEncoding.char_bits(),
            SubByteVariant::Packed6Bit => Packed6BitEncoding.char_bits(),
            SubByteVariant::Icao => IcaoEncoding.char_bits(),
            SubByteVariant::Packed7Bit => Packed7BitEncoding.char_bits(),
            SubByteVariant::Packed8Bit => Packed8BitEncoding.char_bits(),
            SubByteVariant::Packed8BitReverse => Packed8BitReverseEncoding.char_bits(),
            SubByteVariant::DfiAlpha { bit_width, table } => {
                DfiAlphaEncoding { bit_width, table }.char_bits()
            }
            SubByteVariant::Dfi264Dui001 { bit_width } => {
                Dfi264Dui001Encoding { bit_width }.char_bits()
            }
            SubByteVariant::Dfi1661Dui001 { bit_width } => {
                Dfi1661Dui001Encoding { bit_width }.char_bits()
            }
        }
    }

    /// Returns the character encoding unit width in bits (`1` bit for all sub-byte encodings).
    ///
    /// Unlike byte-aligned encodings (`unit_bits() == 8`), sub-byte and packed
    /// encodings advance the bit cursor in 1-bit increments.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
    #[inline]
    fn unit_bits(&self) -> usize {
        1
    }

    /// Returns the mandatory alignment in bits (`1` bit for all sub-byte encodings).
    ///
    /// Per DFDL 1.0, packed sub-byte text encodings require only 1-bit alignment
    /// rather than 8-bit byte alignment.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147)
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        1
    }

    /// Strictly decodes an unsigned integer code word into a `char`.
    ///
    /// # Arguments
    ///
    /// * `code` - Right-aligned unsigned code word extracted from the bitstream.
    ///
    /// # Returns
    ///
    /// `Some(ch)` when `code` is a valid, mapped entry in the variant's table or
    /// range; `None` when `code` is out of range or corresponds to an unassigned
    /// slot (used under `dfdl:encodingErrorPolicy="error"`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        match self.variant {
            // Strict lookup returns `None` for out-of-range or unmapped bit patterns.
            SubByteVariant::Bits => BitsEncoding.decode_sub_byte_char_strict(code),
            SubByteVariant::Base4 => Base4Encoding.decode_sub_byte_char_strict(code),
            SubByteVariant::Octal => OctalEncoding.decode_sub_byte_char_strict(code),
            SubByteVariant::Hex => HexEncoding.decode_sub_byte_char_strict(code),
            SubByteVariant::Packed5Bit => Packed5BitEncoding.decode_sub_byte_char_strict(code),
            SubByteVariant::Packed6Bit => Packed6BitEncoding.decode_sub_byte_char_strict(code),
            SubByteVariant::Icao => IcaoEncoding.decode_sub_byte_char_strict(code),
            SubByteVariant::Packed7Bit => Packed7BitEncoding.decode_sub_byte_char_strict(code),
            SubByteVariant::Packed8Bit => Packed8BitEncoding.decode_sub_byte_char_strict(code),
            SubByteVariant::Packed8BitReverse => {
                Packed8BitReverseEncoding.decode_sub_byte_char_strict(code)
            }
            SubByteVariant::DfiAlpha { bit_width, table } => {
                DfiAlphaEncoding { bit_width, table }.decode_sub_byte_char_strict(code)
            }
            SubByteVariant::Dfi264Dui001 { bit_width } => {
                Dfi264Dui001Encoding { bit_width }.decode_sub_byte_char_strict(code)
            }
            SubByteVariant::Dfi1661Dui001 { bit_width } => {
                Dfi1661Dui001Encoding { bit_width }.decode_sub_byte_char_strict(code)
            }
        }
    }

    /// Leniently decodes an unsigned integer code word into a `char`.
    ///
    /// # Arguments
    ///
    /// * `code` - Right-aligned unsigned code word extracted from the bitstream.
    ///
    /// # Returns
    ///
    /// The mapped `char`, or a variant-specific fallback character (`'?'`,
    /// `'\u{FFFD}'`, or masked digit) when `code` is invalid under
    /// `dfdl:encodingErrorPolicy="replace"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        match self.variant {
            // Lenient decode never fails; invalid codes yield variant-defined placeholders.
            SubByteVariant::Bits => BitsEncoding.decode_sub_byte_char(code),
            SubByteVariant::Base4 => Base4Encoding.decode_sub_byte_char(code),
            SubByteVariant::Octal => OctalEncoding.decode_sub_byte_char(code),
            SubByteVariant::Hex => HexEncoding.decode_sub_byte_char(code),
            SubByteVariant::Packed5Bit => Packed5BitEncoding.decode_sub_byte_char(code),
            SubByteVariant::Packed6Bit => Packed6BitEncoding.decode_sub_byte_char(code),
            SubByteVariant::Icao => IcaoEncoding.decode_sub_byte_char(code),
            SubByteVariant::Packed7Bit => Packed7BitEncoding.decode_sub_byte_char(code),
            SubByteVariant::Packed8Bit => Packed8BitEncoding.decode_sub_byte_char(code),
            SubByteVariant::Packed8BitReverse => {
                Packed8BitReverseEncoding.decode_sub_byte_char(code)
            }
            SubByteVariant::DfiAlpha { bit_width, table } => {
                DfiAlphaEncoding { bit_width, table }.decode_sub_byte_char(code)
            }
            SubByteVariant::Dfi264Dui001 { bit_width } => {
                Dfi264Dui001Encoding { bit_width }.decode_sub_byte_char(code)
            }
            SubByteVariant::Dfi1661Dui001 { bit_width } => {
                Dfi1661Dui001Encoding { bit_width }.decode_sub_byte_char(code)
            }
        }
    }

    /// Strictly encodes a single Unicode `char` into its sub-byte code word.
    ///
    /// # Arguments
    ///
    /// * `ch` - Input Unicode scalar character. Case-insensitive or alias rules
    ///   apply where specified by the encoding (e.g., lowercase hex in `Hex`,
    ///   `'I'`/`'O'` aliasing in `Packed5Bit`, ASCII uppercasing in `Icao` and DFI).
    ///
    /// # Returns
    ///
    /// `Some(code)` fitting within the variant's `char_bits()` width, or `None`
    /// if `ch` has no valid representation in this encoding.
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        match self.variant {
            // Strict encode returns `None` for unmappable characters (no replacement).
            SubByteVariant::Bits => BitsEncoding.strict_sub_byte_code(ch),
            SubByteVariant::Base4 => Base4Encoding.strict_sub_byte_code(ch),
            SubByteVariant::Octal => OctalEncoding.strict_sub_byte_code(ch),
            SubByteVariant::Hex => HexEncoding.strict_sub_byte_code(ch),
            SubByteVariant::Packed5Bit => Packed5BitEncoding.strict_sub_byte_code(ch),
            SubByteVariant::Packed6Bit => Packed6BitEncoding.strict_sub_byte_code(ch),
            SubByteVariant::Icao => IcaoEncoding.strict_sub_byte_code(ch),
            SubByteVariant::Packed7Bit => Packed7BitEncoding.strict_sub_byte_code(ch),
            SubByteVariant::Packed8Bit => Packed8BitEncoding.strict_sub_byte_code(ch),
            SubByteVariant::Packed8BitReverse => Packed8BitReverseEncoding.strict_sub_byte_code(ch),
            SubByteVariant::DfiAlpha { bit_width, table } => {
                DfiAlphaEncoding { bit_width, table }.strict_sub_byte_code(ch)
            }
            SubByteVariant::Dfi264Dui001 { bit_width } => {
                Dfi264Dui001Encoding { bit_width }.strict_sub_byte_code(ch)
            }
            SubByteVariant::Dfi1661Dui001 { bit_width } => {
                Dfi1661Dui001Encoding { bit_width }.strict_sub_byte_code(ch)
            }
        }
    }

    /// Returns the replacement code word emitted when encoding an unmappable `char`.
    ///
    /// # Returns
    ///
    /// Right-aligned `u64` code word used under `dfdl:encodingErrorPolicy="replace"`
    /// (for example `29` in `Packed5Bit`, `0x1F` in `Packed6Bit`, `32` in `Icao`,
    /// `0x3F` in `Packed7Bit`, and `0` in radix/8-bit variants).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        match self.variant {
            // Variant-specific fallback code word within `0..(1 << char_bits)`.
            SubByteVariant::Bits => BitsEncoding.sub_byte_replacement_code(),
            SubByteVariant::Base4 => Base4Encoding.sub_byte_replacement_code(),
            SubByteVariant::Octal => OctalEncoding.sub_byte_replacement_code(),
            SubByteVariant::Hex => HexEncoding.sub_byte_replacement_code(),
            SubByteVariant::Packed5Bit => Packed5BitEncoding.sub_byte_replacement_code(),
            SubByteVariant::Packed6Bit => Packed6BitEncoding.sub_byte_replacement_code(),
            SubByteVariant::Icao => IcaoEncoding.sub_byte_replacement_code(),
            SubByteVariant::Packed7Bit => Packed7BitEncoding.sub_byte_replacement_code(),
            SubByteVariant::Packed8Bit => Packed8BitEncoding.sub_byte_replacement_code(),
            SubByteVariant::Packed8BitReverse => {
                Packed8BitReverseEncoding.sub_byte_replacement_code()
            }
            SubByteVariant::DfiAlpha { bit_width, table } => {
                DfiAlphaEncoding { bit_width, table }.sub_byte_replacement_code()
            }
            SubByteVariant::Dfi264Dui001 { bit_width } => {
                Dfi264Dui001Encoding { bit_width }.sub_byte_replacement_code()
            }
            SubByteVariant::Dfi1661Dui001 { bit_width } => {
                Dfi1661Dui001Encoding { bit_width }.sub_byte_replacement_code()
            }
        }
    }
}

/// Unit tests for concrete sub-byte and packed encoding implementations.
///
/// Verifies canonical DFDL names, `char_bits()` widths, forward/reverse
/// character mappings, strict vs. aliased encoding, and replacement codes
/// across every submodule re-exported by `sub_byte`.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Verifies `BitsEncoding` (`X-DFDL-BITS`) 1-bit binary mapping and unmappable detection.
    #[test]
    fn test_individual_bits_encoding() {
        // Arrange: 1-bit binary handler.
        let enc = BitsEncoding;
        // Act & Assert: metadata and `'0'`/`'1'` round-trip.
        assert_eq!(enc.name(), "X-DFDL-BITS");
        assert_eq!(enc.char_bits(), Some(1));
        assert_eq!(enc.decode_sub_byte_char(0), '0');
        assert_eq!(enc.decode_sub_byte_char(1), '1');
        assert_eq!(enc.strict_sub_byte_code('0'), Some(0));
        assert_eq!(enc.strict_sub_byte_code('1'), Some(1));
        // Assert: non-binary digits fail strict lookup and are flagged in strings.
        assert_eq!(enc.strict_sub_byte_code('2'), None);
        assert_eq!(enc.find_unmappable_char("0101"), None);
        assert_eq!(enc.find_unmappable_char("0120"), Some('2'));
    }

    /// Verifies `Base4Encoding` (`X-DFDL-BASE4`) 2-bit quaternary mapping and bounds.
    #[test]
    fn test_individual_base4_encoding() {
        // Arrange: 2-bit base-4 handler.
        let enc = Base4Encoding;
        // Assert: metadata, valid `'0'..'3'` codes, and rejection of `'4'`.
        assert_eq!(enc.name(), "X-DFDL-BASE4");
        assert_eq!(enc.char_bits(), Some(2));
        assert_eq!(enc.decode_sub_byte_char(0), '0');
        assert_eq!(enc.decode_sub_byte_char(3), '3');
        assert_eq!(enc.strict_sub_byte_code('3'), Some(3));
        assert_eq!(enc.strict_sub_byte_code('4'), None);
    }

    /// Verifies `OctalEncoding` (`X-DFDL-OCTAL`) 3-bit octal mapping and bounds.
    #[test]
    fn test_individual_octal_encoding() {
        // Arrange: 3-bit octal handler.
        let enc = OctalEncoding;
        // Assert: metadata, max octal code `7`, and rejection of `'8'`.
        assert_eq!(enc.name(), "X-DFDL-OCTAL");
        assert_eq!(enc.char_bits(), Some(3));
        assert_eq!(enc.decode_sub_byte_char(7), '7');
        assert_eq!(enc.strict_sub_byte_code('7'), Some(7));
        assert_eq!(enc.strict_sub_byte_code('8'), None);
    }

    /// Verifies `HexEncoding` (`X-DFDL-HEX`) 4-bit uppercase decode and case-insensitive encode.
    #[test]
    fn test_individual_hex_encoding() {
        // Arrange: 4-bit hexadecimal handler.
        let enc = HexEncoding;
        // Assert: uppercase decode (`10 -> 'A'`, `15 -> 'F'`), lowercase encode, out-of-range `'G'`.
        assert_eq!(enc.name(), "X-DFDL-HEX");
        assert_eq!(enc.char_bits(), Some(4));
        assert_eq!(enc.decode_sub_byte_char(10), 'A');
        assert_eq!(enc.decode_sub_byte_char(15), 'F');
        assert_eq!(enc.strict_sub_byte_code('f'), Some(15));
        assert_eq!(enc.strict_sub_byte_code('G'), None);
    }

    /// Verifies `Packed5BitEncoding` (`X-DFDL-5-BIT-PACKED`) table lookup, `'I'`/`'O'` aliasing, and replacement code.
    #[test]
    fn test_individual_packed_5bit_encoding() {
        // Arrange: 5-bit packed handler.
        let enc = Packed5BitEncoding;
        // Assert: table indices (`0 -> '0'`, `8 -> 'A'`, `31 -> 'Z'`).
        assert_eq!(enc.name(), "X-DFDL-5-BIT-PACKED");
        assert_eq!(enc.char_bits(), Some(5));
        assert_eq!(enc.decode_sub_byte_char(0), '0');
        assert_eq!(enc.decode_sub_byte_char(8), 'A');
        // Assert: omitted letters `'O'` and `'I'` alias to `'0'` and `'1'`; replacement is `29`.
        assert_eq!(enc.strict_sub_byte_code('O'), Some(0));
        assert_eq!(enc.strict_sub_byte_code('I'), Some(1));
        assert_eq!(enc.strict_sub_byte_code('Z'), Some(31));
        assert_eq!(enc.sub_byte_replacement_code(), 29);
    }

    /// Verifies `Packed6BitEncoding` (`X-DFDL-US-ASCII-6-BIT-PACKED`) shifted range and replacement code.
    #[test]
    fn test_individual_packed_6bit_encoding() {
        // Arrange: 6-bit packed US-ASCII handler.
        let enc = Packed6BitEncoding;
        // Assert: codes `>= 32` stay in `0x20..=0x3F`, while `< 32` shift `+ 0x40` (`1 -> 'A'`).
        assert_eq!(enc.name(), "X-DFDL-US-ASCII-6-BIT-PACKED");
        assert_eq!(enc.char_bits(), Some(6));
        assert_eq!(enc.decode_sub_byte_char(0x20), ' ');
        assert_eq!(enc.decode_sub_byte_char(1), 'A');
        assert_eq!(enc.strict_sub_byte_code(' '), Some(0x20));
        assert_eq!(enc.strict_sub_byte_code('A'), Some(0x01));
        // Assert: lowercase `'a'` (`0x61`) is outside `0x20..=0x5F`; replacement is `0x1F`.
        assert_eq!(enc.strict_sub_byte_code('a'), None);
        assert_eq!(enc.sub_byte_replacement_code(), 0x1F);
    }

    /// Verifies `IcaoEncoding` (`X-DFDL-ICAO-6-BIT`) letter, digit, space, and replacement mappings.
    #[test]
    fn test_individual_icao_encoding() {
        // Arrange: 6-bit ICAO Annex 10 handler.
        let enc = IcaoEncoding;
        // Assert: letters (`1..=26`), digits (`48..=57`), and space (`32`).
        assert_eq!(enc.name(), "X-DFDL-ICAO-6-BIT");
        assert_eq!(enc.char_bits(), Some(6));
        assert_eq!(enc.decode_sub_byte_char(1), 'A');
        assert_eq!(enc.decode_sub_byte_char(26), 'Z');
        assert_eq!(enc.decode_sub_byte_char(48), '0');
        assert_eq!(enc.decode_sub_byte_char(32), ' ');
        // Assert: strict encode round-trip, unmapped punctuation `'.'`, and space replacement (`32`).
        assert_eq!(enc.strict_sub_byte_code('A'), Some(1));
        assert_eq!(enc.strict_sub_byte_code(' '), Some(32));
        assert_eq!(enc.strict_sub_byte_code('.'), None);
        assert_eq!(enc.sub_byte_replacement_code(), 32);
    }

    /// Verifies `Packed7BitEncoding` (`X-DFDL-US-ASCII-7-BIT-PACKED`) 7-bit ASCII bounds and replacement code.
    #[test]
    fn test_individual_packed_7bit_encoding() {
        // Arrange: 7-bit packed US-ASCII handler.
        let enc = Packed7BitEncoding;
        // Assert: ASCII `'A'` (`65`) succeeds while Latin-1 NBSP (`U+00A0`) is rejected; replacement is `0x3F`.
        assert_eq!(enc.name(), "X-DFDL-US-ASCII-7-BIT-PACKED");
        assert_eq!(enc.char_bits(), Some(7));
        assert_eq!(enc.decode_sub_byte_char(65), 'A');
        assert_eq!(enc.strict_sub_byte_code('A'), Some(65));
        assert_eq!(enc.strict_sub_byte_code('\u{A0}'), None);
        assert_eq!(enc.sub_byte_replacement_code(), 0x3F);
    }

    /// Verifies `Packed8BitEncoding` (`X-DFDL-8-BIT-PACKED`) 8-bit Latin-1 range and upper bound.
    #[test]
    fn test_individual_packed_8bit_encoding() {
        // Arrange: 8-bit packed handler.
        let enc = Packed8BitEncoding;
        // Assert: `0xFF` maps to `'\u{FF}'` while `U+0100` exceeds 8 bits; replacement is `b'?'`.
        assert_eq!(enc.name(), "X-DFDL-8-BIT-PACKED");
        assert_eq!(enc.char_bits(), Some(8));
        assert_eq!(enc.decode_sub_byte_char(255), '\u{FF}');
        assert_eq!(enc.strict_sub_byte_code('\u{FF}'), Some(255));
        assert_eq!(enc.strict_sub_byte_code('\u{100}'), None);
        assert_eq!(enc.sub_byte_replacement_code(), 0x3F);
        assert_eq!(
            enc.decode_sub_byte_char(enc.sub_byte_replacement_code()),
            '?'
        );
    }

    /// Verifies `Packed8BitReverseEncoding` bitwise complement (`255 - code`) and replacement behavior.
    #[test]
    fn test_individual_packed_8bit_reverse_encoding() {
        // Arrange: 8-bit bitwise-inverted packed handler.
        let enc = Packed8BitReverseEncoding;
        // Assert: endpoints (`0 <-> '\u{FF}'`, `255 <-> '\0'`) invert cleanly.
        assert_eq!(
            enc.name(),
            "X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE"
        );
        assert_eq!(enc.char_bits(), Some(8));
        assert_eq!(enc.decode_sub_byte_char(0), '\u{FF}');
        assert_eq!(enc.decode_sub_byte_char(255), '\0');
        assert_eq!(enc.strict_sub_byte_code('\u{FF}'), Some(0));
        assert_eq!(enc.strict_sub_byte_code('\0'), Some(255));
        // Assert: replacement code `0xC0` round-trips back to `'?'` (`255 - 0xC0 == 0x3F`).
        assert_eq!(enc.sub_byte_replacement_code(), 0xC0);
        assert_eq!(
            enc.decode_sub_byte_char(enc.sub_byte_replacement_code()),
            '?'
        );
        // Assert: `encode_text_string` inverts `'A'` and substitutes `sub_byte_replacement_code()` for `U+0100`.
        assert_eq!(
            enc.encode_text_string("A\u{100}"),
            alloc::vec![255u8 - b'A', enc.sub_byte_replacement_code() as u8]
        );
    }

    /// Verifies all DFI aviation/tactical encodings (`DfiAlphaEncoding`, `Dfi264Dui001Encoding`, `Dfi1661Dui001Encoding`).
    #[test]
    fn test_individual_dfi_encodings() {
        // Test 6-bit DFI-746 alpha (`0..=25` -> `'A'..='Z'`).
        let alpha = DfiAlphaEncoding {
            bit_width: 6,
            table: DfiTable::Alpha,
        };
        assert_eq!(alpha.name(), "X-DFDL-6-BIT-DFI-746");
        assert_eq!(alpha.char_bits(), Some(6));
        assert_eq!(alpha.decode_sub_byte_char(0), 'A');
        assert_eq!(alpha.decode_sub_byte_char(25), 'Z');
        assert_eq!(alpha.strict_sub_byte_code('A'), Some(0));
        assert_eq!(alpha.strict_sub_byte_code('0'), None);

        // Test 4-bit DFI-746-DUI-002 table (`'A'..'N'`, `'P'..'Q'`, skipping `'O'`).
        let dfi746_4 = DfiAlphaEncoding {
            bit_width: 4,
            table: DfiTable::Dfi746Bit4,
        };
        assert_eq!(dfi746_4.decode_sub_byte_char(10), 'K');
        assert_eq!(dfi746_4.decode_sub_byte_char(14), 'P');
        assert_eq!(dfi746_4.decode_sub_byte_char(15), 'Q');
        assert_eq!(dfi746_4.strict_sub_byte_code('Q'), Some(15));
        assert_eq!(dfi746_4.strict_sub_byte_code('O'), None);

        // Test 3-bit DFI-747-DUI-001 table (`"ABGHJKLM"`).
        let dfi747 = DfiAlphaEncoding {
            bit_width: 3,
            table: DfiTable::Dfi747Dui001,
        };
        assert_eq!(dfi747.decode_sub_byte_char(2), 'G');
        assert_eq!(dfi747.decode_sub_byte_char(3), 'H');
        assert_eq!(dfi747.decode_sub_byte_char(7), 'M');

        // Test 3-bit DFI-336-DUI-001 table (`"12345678"`).
        let dfi336 = DfiAlphaEncoding {
            bit_width: 3,
            table: DfiTable::Dfi336Dui001,
        };
        assert_eq!(dfi336.decode_sub_byte_char(0), '1');
        assert_eq!(dfi336.decode_sub_byte_char(6), '7');
        assert_eq!(dfi336.decode_sub_byte_char(7), '8');

        // Test 6-bit DFI-264-DUI-001 (`0..=9`, `' '` at `10`, `'A'..='Z'` at `11..=36`).
        let dfi264 = Dfi264Dui001Encoding { bit_width: 6 };
        assert_eq!(dfi264.name(), "X-DFDL-6-BIT-DFI-264-DUI-001");
        assert_eq!(dfi264.char_bits(), Some(6));
        assert_eq!(dfi264.decode_sub_byte_char(0), '0');
        assert_eq!(dfi264.decode_sub_byte_char(10), ' ');
        assert_eq!(dfi264.decode_sub_byte_char(11), 'A');
        assert_eq!(dfi264.strict_sub_byte_code(' '), Some(10));
        assert_eq!(dfi264.strict_sub_byte_code('A'), Some(11));

        // Test 5-bit DFI-1661-DUI-001 (`'\u{00A0}'` at `0`, `'A'..='Z'` at `1..=26`).
        let dfi1661 = Dfi1661Dui001Encoding { bit_width: 5 };
        assert_eq!(dfi1661.name(), "X-DFDL-5-BIT-DFI-1661-DUI-001");
        assert_eq!(dfi1661.char_bits(), Some(5));
        assert_eq!(dfi1661.decode_sub_byte_char(0), '\u{00A0}');
        assert_eq!(dfi1661.decode_sub_byte_char(1), 'A');
        assert_eq!(dfi1661.strict_sub_byte_code('\u{00A0}'), Some(0));
        assert_eq!(dfi1661.strict_sub_byte_code('A'), Some(1));
    }
}
