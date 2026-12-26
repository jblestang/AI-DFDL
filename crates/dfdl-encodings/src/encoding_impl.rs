//! Codec encode/decode/peek methods and `Encoding` trait implementation for `EncodingKind`.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::ascii::AsciiEncoding;
use crate::ebcdic::EbcdicEncoding;
use crate::error::{self, EncodingError, EncodingResult};
use crate::iso8859_1::{Cp1252Encoding, Iso8859_1Encoding};
use crate::iso8859_13::Iso8859_13Encoding;
use crate::kind::EncodingKind;
use crate::sub_byte::{SubByteEncoding, SubByteVariant};
use crate::traits::Encoding;
use crate::utf16::{self, Ucs2Encoding, Utf16Encoding};
use crate::utf32::{self, Utf32Encoding};
use crate::utf8::Utf8Encoding;

impl EncodingKind {
    /// Checks malformed input respecting `dfdl:utf16Width` per GFD-R-P.240 §11.2.
    ///
    /// For `Utf16Be`/`Utf16Le` with `is_utf16_variable_width == false` (`dfdl:utf16Width="fixed"`),
    /// surrogates are explicitly **non-errors**; only an odd trailing byte is malformed.
    #[inline]
    #[must_use]
    pub fn has_malformed_input_with_utf16_width(
        &self,
        bytes: &[u8],
        is_utf16_variable_width: bool,
    ) -> bool {
        match self {
            Self::Utf16Be => {
                utf16::utf16_has_malformed_with_width(bytes, true, is_utf16_variable_width)
            }
            Self::Utf16Le => {
                utf16::utf16_has_malformed_with_width(bytes, false, is_utf16_variable_width)
            }
            other => Encoding::has_malformed_input(other, bytes),
        }
    }

    /// Strictly decodes raw bytes into a Unicode `String`, failing with `MalformedInput`
    /// when `bytes` violates this encoding under `dfdl:encodingErrorPolicy="error"`.
    #[inline]
    pub fn decode_text_bytes_strict(&self, bytes: &[u8]) -> EncodingResult<String> {
        if Encoding::has_malformed_input(self, bytes) {
            return Err(EncodingError::MalformedInput { encoding: *self });
        }
        self.decode_text_bytes(bytes)
    }

    /// Strictly decodes raw bytes into a Unicode `String`, respecting `dfdl:utf16Width`.
    ///
    /// Under `is_utf16_variable_width == false` (`dfdl:utf16Width="fixed"`), unpaired UTF-16 surrogates
    /// are non-errors per GFD-R-P.240 §11.2 (p. 84) and are preserved bijectively via
    /// `U+E800..=U+EFFF` PUA mapping (`AUD-F10`); odd trailing bytes still return
    /// [`EncodingError::MalformedInput`].
    ///
    /// # Errors
    /// Returns [`EncodingError::MalformedInput`] on malformed input, or
    /// [`EncodingError::AllocationFailed`] on allocation failure.
    #[inline]
    pub fn decode_text_bytes_strict_with_utf16_width(
        &self,
        bytes: &[u8],
        is_utf16_variable_width: bool,
    ) -> EncodingResult<String> {
        if self.has_malformed_input_with_utf16_width(bytes, is_utf16_variable_width) {
            return Err(EncodingError::MalformedInput { encoding: *self });
        }
        self.decode_text_bytes_with_utf16_width(bytes, is_utf16_variable_width)
    }

    /// Decodes raw bytes into a Unicode `String`, preserving lone UTF-16 surrogates via PUA
    /// (`U+E800..=U+EFFF`) when `is_utf16_variable_width == false` (`AUD-F10`).
    #[inline]
    pub fn decode_text_bytes_with_utf16_width(
        &self,
        bytes: &[u8],
        is_utf16_variable_width: bool,
    ) -> EncodingResult<String> {
        match self {
            Self::Utf16Be | Self::Utf16Le if !is_utf16_variable_width => {
                crate::utf16::decode_utf16_with_width(bytes, matches!(self, Self::Utf16Be), false)
            }
            _ => self.decode_text_bytes(bytes),
        }
    }

    /// Fallible variant of [`Self::decode_text_bytes_with_offsets_and_utf16_width`] (`SF-10`).
    #[inline]
    pub fn try_decode_text_bytes_with_offsets_and_utf16_width(
        &self,
        bytes: &[u8],
        is_utf16_variable_width: bool,
    ) -> EncodingResult<(String, Vec<usize>)> {
        match self {
            Self::Utf16Be | Self::Utf16Le if !is_utf16_variable_width => {
                crate::utf16::try_decode_utf16_with_offsets_and_width(
                    bytes,
                    matches!(self, Self::Utf16Be),
                    false,
                )
            }
            _ => Encoding::try_decode_text_bytes_with_offsets(self, bytes),
        }
    }

    /// Decodes raw bytes with per-character byte offsets, preserving lone UTF-16 surrogates
    /// via PUA when `is_utf16_variable_width == false` (`AUD-F10`).
    #[inline]
    #[must_use]
    pub fn decode_text_bytes_with_offsets_and_utf16_width(
        &self,
        bytes: &[u8],
        is_utf16_variable_width: bool,
    ) -> (String, Vec<usize>) {
        self.try_decode_text_bytes_with_offsets_and_utf16_width(bytes, is_utf16_variable_width)
            .unwrap_or_default()
    }

    /// Fallible variant of [`Self::encode_text_string_with_utf16_width`] (`SF-10`).
    #[inline]
    pub fn try_encode_text_string_with_utf16_width(
        &self,
        s: &str,
        is_utf16_variable_width: bool,
    ) -> EncodingResult<Vec<u8>> {
        match self {
            Self::Utf16Be | Self::Utf16Le if !is_utf16_variable_width => {
                crate::utf16::try_encode_utf16_with_width(s, matches!(self, Self::Utf16Be), false)
            }
            _ => Encoding::try_encode_text_string(self, s),
        }
    }

    /// Encodes a Unicode string into raw bytes, restoring PUA-encoded lone UTF-16 surrogates
    /// (`U+E800..=U+EFFF` -> `0xD800..=0xDFFF`) when `is_utf16_variable_width == false` (`AUD-F10`).
    #[inline]
    #[must_use]
    pub fn encode_text_string_with_utf16_width(
        &self,
        s: &str,
        is_utf16_variable_width: bool,
    ) -> Vec<u8> {
        self.try_encode_text_string_with_utf16_width(s, is_utf16_variable_width)
            .unwrap_or_default()
    }

    /// Returns whether each character occupies strictly fewer than 8 bits (`char_bits() < 8`).
    ///
    /// Distinguishes true sub-byte encodings (`1..=7` bits) from 8-bit packed encodings.
    ///
    /// # Returns
    /// `true` when `char_bits()` is `Some(cb)` with `cb < 8`; `false` otherwise.
    #[inline]
    #[must_use]
    pub const fn is_sub_byte(&self) -> bool {
        matches!(self.char_bits(), Some(cb) if cb < 8)
    }

    /// Peeks the first Unicode `char` from `slice` in **O(1)** time with zero heap allocation.
    ///
    /// For byte/multi-byte encodings, `slice` holds raw wire bytes starting at the character.
    /// For sub-byte/packed encodings, `slice[0]` is treated as an already-unpacked code word.
    /// Uses `utf16Width="variable"` semantics for UTF-16; see [`Self::peek_one_char_with_utf16_width`].
    #[inline]
    pub fn peek_one_char(
        self,
        slice: &[u8],
        error_policy_error: bool,
    ) -> EncodingResult<Option<char>> {
        self.peek_one_char_with_utf16_width(slice, error_policy_error, true)
    }

    /// Peeks the first Unicode `char` from `slice` in **O(1)** time, respecting `dfdl:utf16Width`.
    ///
    /// Clamps UTF-8 inspection to at most 4 bytes so callers passing large buffers never incur
    /// O(N) scanning. Under `is_utf16_variable_width == false` (`dfdl:utf16Width="fixed"`), unpaired
    /// surrogates do not raise `MalformedInput` per GFD-R-P.240 §11.2 (note Rust `char` cannot
    /// hold lone surrogates, so they return `Ok(Some('\u{FFFD}'))`).
    /// For sub-byte/packed variants, `slice[0]` is expected to be an already-unpacked code word.
    pub fn peek_one_char_with_utf16_width(
        self,
        slice: &[u8],
        error_policy_error: bool,
        is_utf16_variable_width: bool,
    ) -> EncodingResult<Option<char>> {
        // Empty input yields `Ok(None)` regardless of error policy.
        let Some(&b0) = slice.first() else {
            return Ok(None);
        };
        // Helper closures enforce uniform error vs U+FFFD replacement handling.
        let malformed = || Err(EncodingError::MalformedInput { encoding: self });
        let replace_or_err = || {
            if error_policy_error {
                malformed()
            } else {
                Ok(Some('\u{FFFD}'))
            }
        };
        match self {
            Self::Ascii => {
                // Only 7-bit bytes (`0x00..=0x7F`) are valid in US-ASCII.
                if b0 <= 0x7F {
                    Ok(Some(char::from(b0)))
                } else {
                    replace_or_err()
                }
            }
            // ISO-8859-1 maps every byte `0x00..=0xFF` losslessly to `U+0000..=U+00FF`.
            Self::Iso8859_1 => Ok(Some(char::from(b0))),
            Self::Cp1252 => {
                // Decode byte via CP1252 table, rejecting the 5 undefined holes under strict policy.
                let ch = Cp1252Encoding::decode_byte(b0);
                if error_policy_error && Cp1252Encoding::has_malformed_bytes(&[b0]) {
                    malformed()
                } else {
                    Ok(Some(ch))
                }
            }
            // ISO-8859-13 and EBCDIC IBM037 are total 256-entry single-byte mappings.
            Self::Iso8859_13 => Ok(Some(Iso8859_13Encoding::decode_byte(b0))),
            Self::Ebcdic => Ok(Some(EbcdicEncoding::decode_byte(b0))),
            Self::Utf8 => {
                // ASCII fast path avoids UTF-8 validation.
                if b0 < 0x80 {
                    return Ok(Some(char::from(b0)));
                }
                // Clamp to at most 4 bytes so single-character peek is strictly O(1).
                let head = slice.get(..slice.len().min(4)).unwrap_or(slice);
                match core::str::from_utf8(head) {
                    Ok(s) => Ok(s.chars().next()),
                    Err(e) if e.valid_up_to() > 0 => Ok(head
                        .get(..e.valid_up_to())
                        .and_then(|v| core::str::from_utf8(v).ok())
                        .and_then(|s| s.chars().next())),
                    Err(_) => replace_or_err(),
                }
            }
            Self::Ucs2Be | Self::Ucs2Le => {
                let is_be = matches!(self, Self::Ucs2Be);
                let Some(&b1) = slice.get(1) else {
                    return replace_or_err();
                };
                let u0 = if is_be {
                    u16::from_be_bytes([b0, b1])
                } else {
                    u16::from_le_bytes([b0, b1])
                };
                if let Some(ch) = char::from_u32(u32::from(u0)) {
                    Ok(Some(ch))
                } else {
                    replace_or_err()
                }
            }
            Self::Utf16Be | Self::Utf16Le => {
                let is_be = matches!(self, Self::Utf16Be);
                // Need at least 2 bytes for the first 16-bit UTF-16 code unit.
                let Some(&b1) = slice.get(1) else {
                    return replace_or_err();
                };
                let u0 = if is_be {
                    u16::from_be_bytes([b0, b1])
                } else {
                    u16::from_le_bytes([b0, b1])
                };
                // Non-surrogate BMP code units decode directly in 2 bytes.
                if !(0xD800..=0xDFFF).contains(&u0) {
                    return Ok(char::from_u32(u32::from(u0)));
                }
                // Under `utf16Width="fixed"`, surrogates are non-errors (GFD-R-P.240 §11.2)
                // and lone surrogates map bijectively to `U+E800..=U+EFFF` (`AUD-F10`).
                if !is_utf16_variable_width {
                    if let (Some(&b2), Some(&b3)) = (slice.get(2), slice.get(3)) {
                        let u1 = if is_be {
                            u16::from_be_bytes([b2, b3])
                        } else {
                            u16::from_le_bytes([b2, b3])
                        };
                        if let Some(Ok(ch)) = char::decode_utf16([u0, u1]).next() {
                            return Ok(Some(ch));
                        }
                    }
                    return Ok(crate::utf16::lone_surrogate_to_pua(u0).or(Some('\u{FFFD}')));
                }
                // Lone trailing low surrogate (`0xDC00..=0xDFFF`) is always malformed in variable mode.
                if (0xDC00..=0xDFFF).contains(&u0) {
                    return replace_or_err();
                }
                // High surrogate (`0xD800..=0xDBFF`) requires a second 16-bit code unit.
                let (Some(&b2), Some(&b3)) = (slice.get(2), slice.get(3)) else {
                    return replace_or_err();
                };
                let u1 = if is_be {
                    u16::from_be_bytes([b2, b3])
                } else {
                    u16::from_le_bytes([b2, b3])
                };
                // Combine surrogate pair via `char::decode_utf16` and reject invalid trail units.
                if let Some(Ok(ch)) = char::decode_utf16([u0, u1]).next() {
                    Ok(Some(ch))
                } else {
                    replace_or_err()
                }
            }
            Self::Utf32Be | Self::Utf32Le => {
                // UTF-32 requires 4 full bytes per code point.
                let (Some(&b1), Some(&b2), Some(&b3)) = (slice.get(1), slice.get(2), slice.get(3))
                else {
                    return replace_or_err();
                };
                let is_be = matches!(self, Self::Utf32Be);
                let cp = if is_be {
                    u32::from_be_bytes([b0, b1, b2, b3])
                } else {
                    u32::from_le_bytes([b0, b1, b2, b3])
                };
                // Reject surrogates (`0xD800..=0xDFFF`) and values above `0x10FFFF`.
                if let Some(ch) = char::from_u32(cp) {
                    Ok(Some(ch))
                } else {
                    replace_or_err()
                }
            }
            _ => {
                // Sub-byte/packed fallback expects `b0` to be an already-unpacked code word.
                if let Some(code_ch) = self.decode_sub_byte_char_strict(u64::from(b0)) {
                    Ok(Some(code_ch))
                } else {
                    replace_or_err()
                }
            }
        }
    }

    /// Encodes `text` directly into `out` honoring `dfdl:utf16Width` for UTF-16 encodings (`AUD-05`).
    ///
    /// When `utf16_variable` is `false` (`utf16Width="fixed"`), PUA-encoded lone surrogates
    /// (`U+E800..=U+EFFF`) round-trip back to raw `0xD800..=0xDFFF` code units.
    ///
    /// # Errors
    /// Returns `EncodingError::AllocationFailed` if `out` cannot reserve the required bytes.
    pub fn encode_into_with_utf16_width(
        self,
        text: &str,
        out: &mut Vec<u8>,
        utf16_variable: bool,
    ) -> EncodingResult<()> {
        if matches!(self, Self::Utf16Be | Self::Utf16Le) {
            let encoded = crate::utf16::encode_utf16_with_width(
                text,
                matches!(self, Self::Utf16Be),
                utf16_variable,
            );
            return error::try_extend_from_slice(out, &encoded);
        }
        self.encode_into(text, out)
    }

    /// Encodes `text` directly into `out` using fallible `try_reserve` with zero intermediate
    /// heap allocation across all supported encodings.
    ///
    /// # Errors
    /// Returns `EncodingError::AllocationFailed` if `out` cannot reserve the required bytes.
    pub fn encode_into(self, text: &str, out: &mut Vec<u8>) -> EncodingResult<()> {
        // Zero-copy fast path when UTF-8 bytes are already valid in the target encoding.
        if self.is_utf8() || (text.is_ascii() && self.is_ascii_superset()) {
            return error::try_extend_from_slice(out, text.as_bytes());
        }
        match self {
            Self::Utf8 => error::try_extend_from_slice(out, text.as_bytes()),
            Self::Ascii => {
                error::try_reserve_vec(out, text.len())?;
                for ch in text.chars() {
                    let b = if ch.is_ascii() { ch as u8 } else { b'?' };
                    error::try_push(out, b)?;
                }
                Ok(())
            }
            Self::Iso8859_1 => {
                error::try_reserve_vec(out, text.len())?;
                for ch in text.chars() {
                    let u = ch as u32;
                    let b = if u <= 255 { u as u8 } else { b'?' };
                    error::try_push(out, b)?;
                }
                Ok(())
            }
            Self::Cp1252 => {
                error::try_reserve_vec(out, text.len())?;
                for ch in text.chars() {
                    error::try_push(out, Cp1252Encoding::encode_char(ch).unwrap_or(b'?'))?;
                }
                Ok(())
            }
            Self::Iso8859_13 => {
                error::try_reserve_vec(out, text.len())?;
                for ch in text.chars() {
                    error::try_push(out, Iso8859_13Encoding::encode_char(ch).unwrap_or(b'?'))?;
                }
                Ok(())
            }
            Self::Ebcdic => {
                error::try_reserve_vec(out, text.len())?;
                for ch in text.chars() {
                    error::try_push(out, EbcdicEncoding::encode_char(ch).unwrap_or(0x6F))?;
                }
                Ok(())
            }
            Self::Utf16Be | Self::Utf16Le => {
                let is_be = matches!(self, Self::Utf16Be);
                for u in text.encode_utf16() {
                    let bytes = if is_be {
                        u.to_be_bytes()
                    } else {
                        u.to_le_bytes()
                    };
                    error::try_extend_from_slice(out, &bytes)?;
                }
                Ok(())
            }
            Self::Ucs2Be | Self::Ucs2Le => {
                let is_be = matches!(self, Self::Ucs2Be);
                for ch in text.chars() {
                    let unit = u16::try_from(ch as u32).unwrap_or(0xFFFD);
                    let bytes = if is_be {
                        unit.to_be_bytes()
                    } else {
                        unit.to_le_bytes()
                    };
                    error::try_extend_from_slice(out, &bytes)?;
                }
                Ok(())
            }
            Self::Utf32Be | Self::Utf32Le => {
                let is_be = matches!(self, Self::Utf32Be);
                for ch in text.chars() {
                    let u = ch as u32;
                    let bytes = if is_be {
                        u.to_be_bytes()
                    } else {
                        u.to_le_bytes()
                    };
                    error::try_extend_from_slice(out, &bytes)?;
                }
                Ok(())
            }
            _ => {
                let replacement = Encoding::sub_byte_replacement_code(&self);
                error::try_reserve_vec(out, text.len())?;
                for ch in text.chars() {
                    let code = Encoding::strict_sub_byte_code(&self, ch).unwrap_or(replacement);
                    error::try_push(out, code as u8)?;
                }
                Ok(())
            }
        }
    }

    /// Decodes raw bytes into a Unicode `String` according to this encoding.
    ///
    /// Convenience inherent method forwarding to `<Self as Encoding>::decode_text_bytes`.
    ///
    /// # Arguments
    /// * `bytes` - Raw encoded bytes in wire order.
    ///
    /// # Returns
    /// Decoded UTF-8 `String`.
    ///
    /// # Errors
    /// Returns `EncodingError` if strict decoding or heap reservation fails.
    #[inline]
    pub fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        Encoding::decode_text_bytes(self, bytes)
    }

    /// Encodes a Unicode text string into raw bytes according to this encoding.
    ///
    /// Convenience inherent method forwarding to `<Self as Encoding>::encode_text_string`.
    ///
    /// # Arguments
    /// * `s` - UTF-8 source string slice.
    ///
    /// # Returns
    /// Newly allocated `Vec<u8>` containing the encoded representation.
    /// Fallible variant of [`Self::encode_text_string`] propagating OOM errors (`SF-10`).
    #[inline]
    pub fn try_encode_text_string(&self, s: &str) -> EncodingResult<Vec<u8>> {
        Encoding::try_encode_text_string(self, s)
    }

    /// Infallible convenience wrapper over [`Self::try_encode_text_string`].
    #[inline]
    #[must_use]
    pub fn encode_text_string(&self, s: &str) -> Vec<u8> {
        Encoding::encode_text_string(self, s)
    }
}

impl Encoding for EncodingKind {
    /// Returns the canonical IANA or `X-DFDL-*` name for this encoding variant.
    ///
    /// # Returns
    /// Static string slice produced by `EncodingKind::as_str`.
    #[inline]
    fn name(&self) -> &str {
        self.as_str()
    }

    /// Decodes a byte slice into a Unicode `String` by dispatching to the concrete codec.
    ///
    /// Note that bit-order-qualified variants (`*Msbf`, `*Lsbf`) delegate to the same
    /// code-unit decoder because `bytes` here represents already-extracted code units;
    /// bit-stream extraction order is handled by the caller using `required_bit_order()`.
    ///
    /// # Arguments
    /// * `bytes` - Raw wire bytes (or unpacked sub-byte code bytes) to decode.
    ///
    /// # Returns
    /// Decoded UTF-8 `String` (applying replacement characters when permitted by the codec).
    ///
    /// # Errors
    /// Returns `EncodingError` if strict decoding or heap allocation fails.
    #[inline]
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        match self {
            // Standard byte-oriented and fixed-unit Unicode codecs.
            Self::Utf8 => Utf8Encoding.decode_text_bytes(bytes),
            Self::Utf16Be => Utf16Encoding::BE.decode_text_bytes(bytes),
            Self::Utf16Le => Utf16Encoding::LE.decode_text_bytes(bytes),
            Self::Ucs2Be => Ucs2Encoding::BE.decode_text_bytes(bytes),
            Self::Ucs2Le => Ucs2Encoding::LE.decode_text_bytes(bytes),
            Self::Utf32Be => Utf32Encoding::BE.decode_text_bytes(bytes),
            Self::Utf32Le => Utf32Encoding::LE.decode_text_bytes(bytes),
            Self::Ascii => AsciiEncoding.decode_text_bytes(bytes),
            Self::Iso8859_1 => Iso8859_1Encoding.decode_text_bytes(bytes),
            Self::Cp1252 => Cp1252Encoding.decode_text_bytes(bytes),
            Self::Iso8859_13 => Iso8859_13Encoding.decode_text_bytes(bytes),
            Self::Ebcdic => EbcdicEncoding.decode_text_bytes(bytes),
            // Sub-byte and packed codecs (unpacked code bytes in `bytes`).
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => {
                SubByteEncoding::BITS.decode_text_bytes(bytes)
            }
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => {
                SubByteEncoding::BASE4.decode_text_bytes(bytes)
            }
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => {
                SubByteEncoding::OCTAL.decode_text_bytes(bytes)
            }
            Self::Hex | Self::HexMsbf | Self::HexLsbf => {
                SubByteEncoding::HEX.decode_text_bytes(bytes)
            }
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => {
                SubByteEncoding::PACKED_5BIT.decode_text_bytes(bytes)
            }
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => {
                SubByteEncoding::PACKED_6BIT.decode_text_bytes(bytes)
            }
            Self::Icao => SubByteEncoding::ICAO.decode_text_bytes(bytes),
            Self::Packed7Bit => SubByteEncoding::PACKED_7BIT.decode_text_bytes(bytes),
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => {
                SubByteEncoding::PACKED_8BIT.decode_text_bytes(bytes)
            }
            Self::Packed8BitReverse => {
                SubByteEncoding::PACKED_8BIT_REVERSE.decode_text_bytes(bytes)
            }
            // Parameterized aviation/tactical DFI codecs constructed with variant fields.
            Self::DfiAlpha { bit_width, table } => SubByteEncoding {
                variant: SubByteVariant::DfiAlpha {
                    bit_width: *bit_width,
                    table: *table,
                },
            }
            .decode_text_bytes(bytes),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi264Dui001 {
                    bit_width: *bit_width,
                },
            }
            .decode_text_bytes(bytes),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi1661Dui001 {
                    bit_width: *bit_width,
                },
            }
            .decode_text_bytes(bytes),
        }
    }

    /// Decodes raw bytes into a Unicode `String` along with 0-based character start offsets.
    ///
    /// The returned `Vec<usize>` has length `decoded.chars().count() + 1`, ending with the
    /// total consumed byte count (`bytes.len()`) so delimiter scanners can slice `bytes`
    /// back at arbitrary character boundaries.
    ///
    /// # Arguments
    /// * `bytes` - Raw wire bytes in the encoding's native byte order.
    ///
    /// # Returns
    /// Tuple `(decoded_string, byte_offsets)` mapping each character index to its start byte.
    #[inline]
    fn try_decode_text_bytes_with_offsets(
        &self,
        bytes: &[u8],
    ) -> EncodingResult<(String, Vec<usize>)> {
        match self {
            Self::Utf8 => Utf8Encoding.try_decode_text_bytes_with_offsets(bytes),
            Self::Utf16Be => Utf16Encoding::BE.try_decode_text_bytes_with_offsets(bytes),
            Self::Utf16Le => Utf16Encoding::LE.try_decode_text_bytes_with_offsets(bytes),
            Self::Ucs2Be => Ucs2Encoding::BE.try_decode_text_bytes_with_offsets(bytes),
            Self::Ucs2Le => Ucs2Encoding::LE.try_decode_text_bytes_with_offsets(bytes),
            Self::Utf32Be => Utf32Encoding::BE.try_decode_text_bytes_with_offsets(bytes),
            Self::Utf32Le => Utf32Encoding::LE.try_decode_text_bytes_with_offsets(bytes),
            Self::Ascii => AsciiEncoding.try_decode_text_bytes_with_offsets(bytes),
            Self::Iso8859_1 => Iso8859_1Encoding.try_decode_text_bytes_with_offsets(bytes),
            Self::Cp1252 => Cp1252Encoding.try_decode_text_bytes_with_offsets(bytes),
            Self::Iso8859_13 => Iso8859_13Encoding.try_decode_text_bytes_with_offsets(bytes),
            Self::Ebcdic => EbcdicEncoding.try_decode_text_bytes_with_offsets(bytes),
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => {
                SubByteEncoding::BITS.try_decode_text_bytes_with_offsets(bytes)
            }
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => {
                SubByteEncoding::BASE4.try_decode_text_bytes_with_offsets(bytes)
            }
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => {
                SubByteEncoding::OCTAL.try_decode_text_bytes_with_offsets(bytes)
            }
            Self::Hex | Self::HexMsbf | Self::HexLsbf => {
                SubByteEncoding::HEX.try_decode_text_bytes_with_offsets(bytes)
            }
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => {
                SubByteEncoding::PACKED_5BIT.try_decode_text_bytes_with_offsets(bytes)
            }
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => {
                SubByteEncoding::PACKED_6BIT.try_decode_text_bytes_with_offsets(bytes)
            }
            Self::Icao => SubByteEncoding::ICAO.try_decode_text_bytes_with_offsets(bytes),
            Self::Packed7Bit => {
                SubByteEncoding::PACKED_7BIT.try_decode_text_bytes_with_offsets(bytes)
            }
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => {
                SubByteEncoding::PACKED_8BIT.try_decode_text_bytes_with_offsets(bytes)
            }
            Self::Packed8BitReverse => {
                SubByteEncoding::PACKED_8BIT_REVERSE.try_decode_text_bytes_with_offsets(bytes)
            }
            Self::DfiAlpha { bit_width, table } => SubByteEncoding {
                variant: SubByteVariant::DfiAlpha {
                    bit_width: *bit_width,
                    table: *table,
                },
            }
            .try_decode_text_bytes_with_offsets(bytes),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi264Dui001 {
                    bit_width: *bit_width,
                },
            }
            .try_decode_text_bytes_with_offsets(bytes),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi1661Dui001 {
                    bit_width: *bit_width,
                },
            }
            .try_decode_text_bytes_with_offsets(bytes),
        }
    }

    #[inline]
    fn try_encode_text_string(&self, text: &str) -> EncodingResult<Vec<u8>> {
        match self {
            Self::Utf8 => Utf8Encoding.try_encode_text_string(text),
            Self::Utf16Be => Utf16Encoding::BE.try_encode_text_string(text),
            Self::Utf16Le => Utf16Encoding::LE.try_encode_text_string(text),
            Self::Ucs2Be => Ucs2Encoding::BE.try_encode_text_string(text),
            Self::Ucs2Le => Ucs2Encoding::LE.try_encode_text_string(text),
            Self::Utf32Be => Utf32Encoding::BE.try_encode_text_string(text),
            Self::Utf32Le => Utf32Encoding::LE.try_encode_text_string(text),
            Self::Ascii => AsciiEncoding.try_encode_text_string(text),
            Self::Iso8859_1 => Iso8859_1Encoding.try_encode_text_string(text),
            Self::Iso8859_13 => Iso8859_13Encoding.try_encode_text_string(text),
            Self::Cp1252 => Cp1252Encoding.try_encode_text_string(text),
            Self::Ebcdic => EbcdicEncoding.try_encode_text_string(text),
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => {
                SubByteEncoding::BITS.try_encode_text_string(text)
            }
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => {
                SubByteEncoding::BASE4.try_encode_text_string(text)
            }
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => {
                SubByteEncoding::OCTAL.try_encode_text_string(text)
            }
            Self::Hex | Self::HexMsbf | Self::HexLsbf => {
                SubByteEncoding::HEX.try_encode_text_string(text)
            }
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => {
                SubByteEncoding::PACKED_5BIT.try_encode_text_string(text)
            }
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => {
                SubByteEncoding::PACKED_6BIT.try_encode_text_string(text)
            }
            Self::Icao => SubByteEncoding::ICAO.try_encode_text_string(text),
            Self::Packed7Bit => SubByteEncoding::PACKED_7BIT.try_encode_text_string(text),
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => {
                SubByteEncoding::PACKED_8BIT.try_encode_text_string(text)
            }
            Self::Packed8BitReverse => {
                SubByteEncoding::PACKED_8BIT_REVERSE.try_encode_text_string(text)
            }
            Self::DfiAlpha { bit_width, table } => SubByteEncoding {
                variant: SubByteVariant::DfiAlpha {
                    bit_width: *bit_width,
                    table: *table,
                },
            }
            .try_encode_text_string(text),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi264Dui001 {
                    bit_width: *bit_width,
                },
            }
            .try_encode_text_string(text),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi1661Dui001 {
                    bit_width: *bit_width,
                },
            }
            .try_encode_text_string(text),
        }
    }

    /// Finds the first character in `text` that cannot be represented in this encoding.
    ///
    /// Used by the unparser to enforce `dfdl:encodingErrorPolicy="error"` before writing
    /// encoded bytes or packing sub-byte code units.
    ///
    /// # Arguments
    /// * `text` - UTF-8 source string slice to validate.
    ///
    /// # Returns
    /// `Some(ch)` for the first unmappable scalar value, or `None` if every character fits.
    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        match self {
            // Standard byte-aligned and multi-byte Unicode codecs.
            Self::Utf8 => Utf8Encoding.find_unmappable_char(text),
            Self::Utf16Be => Utf16Encoding::BE.find_unmappable_char(text),
            Self::Utf16Le => Utf16Encoding::LE.find_unmappable_char(text),
            Self::Ucs2Be => Ucs2Encoding::BE.find_unmappable_char(text),
            Self::Ucs2Le => Ucs2Encoding::LE.find_unmappable_char(text),
            Self::Utf32Be => Utf32Encoding::BE.find_unmappable_char(text),
            Self::Utf32Le => Utf32Encoding::LE.find_unmappable_char(text),
            Self::Ascii => AsciiEncoding.find_unmappable_char(text),
            Self::Iso8859_1 => Iso8859_1Encoding.find_unmappable_char(text),
            Self::Iso8859_13 => Iso8859_13Encoding.find_unmappable_char(text),
            Self::Cp1252 => Cp1252Encoding.find_unmappable_char(text),
            Self::Ebcdic => EbcdicEncoding.find_unmappable_char(text),
            // Sub-byte and packed codecs check each character against their restricted repertoire.
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => {
                SubByteEncoding::BITS.find_unmappable_char(text)
            }
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => {
                SubByteEncoding::BASE4.find_unmappable_char(text)
            }
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => {
                SubByteEncoding::OCTAL.find_unmappable_char(text)
            }
            Self::Hex | Self::HexMsbf | Self::HexLsbf => {
                SubByteEncoding::HEX.find_unmappable_char(text)
            }
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => {
                SubByteEncoding::PACKED_5BIT.find_unmappable_char(text)
            }
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => {
                SubByteEncoding::PACKED_6BIT.find_unmappable_char(text)
            }
            Self::Icao => SubByteEncoding::ICAO.find_unmappable_char(text),
            Self::Packed7Bit => SubByteEncoding::PACKED_7BIT.find_unmappable_char(text),
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => {
                SubByteEncoding::PACKED_8BIT.find_unmappable_char(text)
            }
            Self::Packed8BitReverse => {
                SubByteEncoding::PACKED_8BIT_REVERSE.find_unmappable_char(text)
            }
            // Parameterized aviation/tactical DFI codecs.
            Self::DfiAlpha { bit_width, table } => SubByteEncoding {
                variant: SubByteVariant::DfiAlpha {
                    bit_width: *bit_width,
                    table: *table,
                },
            }
            .find_unmappable_char(text),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi264Dui001 {
                    bit_width: *bit_width,
                },
            }
            .find_unmappable_char(text),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi1661Dui001 {
                    bit_width: *bit_width,
                },
            }
            .find_unmappable_char(text),
        }
    }

    /// Detects malformed byte sequences, unpaired surrogates, or unmapped codepoints in `bytes`.
    ///
    /// Bijective 8-bit encodings (`Iso8859_1`, `Iso8859_13`, `Ebcdic`, `Packed8Bit*`,
    /// `Packed8BitReverse`) return `false` because every octet `0..=255` is defined.
    /// Variable-width/restricted codecs and unpacked sub-byte variants check validity
    /// against their exact repertoire (for UTF-16 `utf16Width="fixed"`, use
    /// [`EncodingKind::has_malformed_input_with_utf16_width`]).
    ///
    /// # Arguments
    /// * `bytes` - Raw encoded bytes in wire order.
    ///
    /// # Returns
    /// `true` if `bytes` contains any encoding violation under `dfdl:encodingErrorPolicy="error"`.
    #[inline]
    fn has_malformed_input(&self, bytes: &[u8]) -> bool {
        match self {
            // UTF-8 rejects invalid sequences/overlongs/surrogates; ASCII rejects high-bit bytes.
            Self::Utf8 => Utf8Encoding.has_malformed_input(bytes),
            Self::Ascii => bytes.iter().any(|&b| b >= 0x80),
            // CP1252 rejects the 5 undefined slots (`0x81`, `0x8D`, `0x8F`, `0x90`, `0x9D`).
            Self::Cp1252 => Cp1252Encoding::has_malformed_bytes(bytes),
            // Multi-byte UTF checks trailing incomplete units, unpaired surrogates, and out-of-range scalars.
            Self::Utf16Be => utf16::utf16_has_malformed(bytes, true),
            Self::Utf16Le => utf16::utf16_has_malformed(bytes, false),
            Self::Ucs2Be => utf16::ucs2_has_malformed(bytes, true),
            Self::Ucs2Le => utf16::ucs2_has_malformed(bytes, false),
            Self::Utf32Be => utf32::utf32_has_malformed(bytes, true),
            Self::Utf32Le => utf32::utf32_has_malformed(bytes, false),
            // Bijective single-byte encodings accept every octet.
            Self::Iso8859_1 | Self::Iso8859_13 | Self::Ebcdic => false,
            // Sub-byte encodings validate each unpacked code word against `decode_sub_byte_char_strict`.
            _ => bytes
                .iter()
                .any(|&b| self.decode_sub_byte_char_strict(u64::from(b)).is_none()),
        }
    }

    /// Delegates to inherent `EncodingKind::char_bits`.
    ///
    /// # Returns
    /// `Some(bits)` for sub-byte/packed encodings (`1..=8`), or `None` for standard encodings.
    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Self::char_bits(self)
    }

    /// Delegates to inherent `EncodingKind::unit_bits`.
    ///
    /// # Returns
    /// Code-unit size in bits (`1`, `8`, `16`, or `32`).
    #[inline]
    fn unit_bits(&self) -> usize {
        Self::unit_bits(self)
    }

    /// Delegates to inherent `EncodingKind::mandatory_alignment_bits`.
    ///
    /// # Returns
    /// Mandatory text alignment in bits (`1` for sub-byte/packed, `8` otherwise).
    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        Self::mandatory_alignment_bits(self)
    }

    /// Delegates to inherent `EncodingKind::is_variable_width`.
    ///
    /// # Returns
    /// `true` solely for `EncodingKind::Utf8`.
    #[inline]
    fn is_variable_width(&self) -> bool {
        Self::is_variable_width(self)
    }

    /// Strictly decodes a single bit-extracted `u64` code word into a `char`.
    ///
    /// Returns `None` when `code` falls outside the valid repertoire or bit range of the
    /// sub-byte encoding (used when `dfdl:encodingErrorPolicy="error"`).
    ///
    /// # Arguments
    /// * `code` - Right-aligned integer code unit extracted from the bitstream.
    ///
    /// # Returns
    /// `Some(ch)` if `code` is valid in the encoding, or `None` if unmapped.
    #[inline]
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        match self {
            // Standard sub-byte radix and packed variants.
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => {
                SubByteEncoding::BITS.decode_sub_byte_char_strict(code)
            }
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => {
                SubByteEncoding::BASE4.decode_sub_byte_char_strict(code)
            }
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => {
                SubByteEncoding::OCTAL.decode_sub_byte_char_strict(code)
            }
            Self::Hex | Self::HexMsbf | Self::HexLsbf => {
                SubByteEncoding::HEX.decode_sub_byte_char_strict(code)
            }
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => {
                SubByteEncoding::PACKED_5BIT.decode_sub_byte_char_strict(code)
            }
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => {
                SubByteEncoding::PACKED_6BIT.decode_sub_byte_char_strict(code)
            }
            Self::Icao => SubByteEncoding::ICAO.decode_sub_byte_char_strict(code),
            Self::Packed7Bit => SubByteEncoding::PACKED_7BIT.decode_sub_byte_char_strict(code),
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => {
                SubByteEncoding::PACKED_8BIT.decode_sub_byte_char_strict(code)
            }
            Self::Packed8BitReverse => {
                SubByteEncoding::PACKED_8BIT_REVERSE.decode_sub_byte_char_strict(code)
            }
            // Parameterized aviation/tactical DFI codecs.
            Self::DfiAlpha { bit_width, table } => SubByteEncoding {
                variant: SubByteVariant::DfiAlpha {
                    bit_width: *bit_width,
                    table: *table,
                },
            }
            .decode_sub_byte_char_strict(code),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi264Dui001 {
                    bit_width: *bit_width,
                },
            }
            .decode_sub_byte_char_strict(code),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi1661Dui001 {
                    bit_width: *bit_width,
                },
            }
            .decode_sub_byte_char_strict(code),
            // Non-sub-byte fallback strictly rejects invalid scalar code points and values > u32::MAX.
            _ => u32::try_from(code).ok().and_then(core::char::from_u32),
        }
    }

    /// Lossily decodes a single bit-extracted `u64` code word into a `char`.
    ///
    /// Out-of-range or unmapped code words are masked or substituted according to each
    /// sub-byte codec's replacement rule rather than failing.
    ///
    /// # Arguments
    /// * `code` - Right-aligned integer code unit extracted from the bitstream.
    ///
    /// # Returns
    /// Decoded `char` (or replacement character for invalid non-sub-byte values).
    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        match self {
            // Standard sub-byte radix and packed variants.
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => {
                SubByteEncoding::BITS.decode_sub_byte_char(code)
            }
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => {
                SubByteEncoding::BASE4.decode_sub_byte_char(code)
            }
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => {
                SubByteEncoding::OCTAL.decode_sub_byte_char(code)
            }
            Self::Hex | Self::HexMsbf | Self::HexLsbf => {
                SubByteEncoding::HEX.decode_sub_byte_char(code)
            }
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => {
                SubByteEncoding::PACKED_5BIT.decode_sub_byte_char(code)
            }
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => {
                SubByteEncoding::PACKED_6BIT.decode_sub_byte_char(code)
            }
            Self::Icao => SubByteEncoding::ICAO.decode_sub_byte_char(code),
            Self::Packed7Bit => SubByteEncoding::PACKED_7BIT.decode_sub_byte_char(code),
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => {
                SubByteEncoding::PACKED_8BIT.decode_sub_byte_char(code)
            }
            Self::Packed8BitReverse => {
                SubByteEncoding::PACKED_8BIT_REVERSE.decode_sub_byte_char(code)
            }
            // Parameterized aviation/tactical DFI codecs.
            Self::DfiAlpha { bit_width, table } => SubByteEncoding {
                variant: SubByteVariant::DfiAlpha {
                    bit_width: *bit_width,
                    table: *table,
                },
            }
            .decode_sub_byte_char(code),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi264Dui001 {
                    bit_width: *bit_width,
                },
            }
            .decode_sub_byte_char(code),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi1661Dui001 {
                    bit_width: *bit_width,
                },
            }
            .decode_sub_byte_char(code),
            // Non-sub-byte fallback interprets values as Unicode scalars without 32-bit truncation.
            _ => u32::try_from(code)
                .ok()
                .and_then(core::char::from_u32)
                .unwrap_or('\u{FFFD}'),
        }
    }

    /// Strictly maps a Unicode `char` to its integer code unit for sub-byte encodings.
    ///
    /// Returns `None` if `ch` is outside the encoding's repertoire or if `self` is a
    /// byte-aligned encoding (`char_bits().is_none()`).
    ///
    /// # Arguments
    /// * `ch` - Unicode scalar value to encode.
    ///
    /// # Returns
    /// `Some(code)` fitting within `char_bits()` bits, or `None` if unmappable.
    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        match self {
            // Standard sub-byte radix and packed variants.
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => {
                SubByteEncoding::BITS.strict_sub_byte_code(ch)
            }
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => {
                SubByteEncoding::BASE4.strict_sub_byte_code(ch)
            }
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => {
                SubByteEncoding::OCTAL.strict_sub_byte_code(ch)
            }
            Self::Hex | Self::HexMsbf | Self::HexLsbf => {
                SubByteEncoding::HEX.strict_sub_byte_code(ch)
            }
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => {
                SubByteEncoding::PACKED_5BIT.strict_sub_byte_code(ch)
            }
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => {
                SubByteEncoding::PACKED_6BIT.strict_sub_byte_code(ch)
            }
            Self::Icao => SubByteEncoding::ICAO.strict_sub_byte_code(ch),
            Self::Packed7Bit => SubByteEncoding::PACKED_7BIT.strict_sub_byte_code(ch),
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => {
                SubByteEncoding::PACKED_8BIT.strict_sub_byte_code(ch)
            }
            Self::Packed8BitReverse => {
                SubByteEncoding::PACKED_8BIT_REVERSE.strict_sub_byte_code(ch)
            }
            // Parameterized aviation/tactical DFI codecs.
            Self::DfiAlpha { bit_width, table } => SubByteEncoding {
                variant: SubByteVariant::DfiAlpha {
                    bit_width: *bit_width,
                    table: *table,
                },
            }
            .strict_sub_byte_code(ch),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi264Dui001 {
                    bit_width: *bit_width,
                },
            }
            .strict_sub_byte_code(ch),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi1661Dui001 {
                    bit_width: *bit_width,
                },
            }
            .strict_sub_byte_code(ch),
            // Byte-aligned encodings yield `None` because `char_bits()` is `None`.
            _ => self.char_bits().map(|_| ch as u64),
        }
    }

    /// Returns the fallback code word emitted for unmappable characters under
    /// `dfdl:encodingErrorPolicy="replace"`.
    ///
    /// # Returns
    /// - `29` for 5-bit packed (`PACKED_5BIT_CHARS[29]`).
    /// - `32` (`' '` in ICAO 6-bit) for `Icao`.
    /// - `0x1F` (`'_'` in 6-bit ASCII) for `Packed6Bit*`.
    /// - `0x3F` (`'?'` in 7-bit ASCII) for `Packed7Bit`.
    /// - `0` for radix encodings (`Bits`, `Base4`, `Octal`, `Hex`) and other variants.
    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        match self {
            // Packed 5-bit maps index 29 as its designated replacement character.
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => 29,
            // ICAO Annex 10 6-bit falls back to code 32 (space).
            Self::Icao => 32,
            // 6-bit US-ASCII substitutes `0x1F` ('_', Daffodil TDML parity) and 7-bit substitutes `0x3F` ('?').
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => 0x1F,
            Self::Packed7Bit => 0x3F,
            // 8-bit packed matches `Iso8859_1Encoding` (`'?'`); reverse stores `255 - b'?' = 0xC0`.
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => 0x3F,
            Self::Packed8BitReverse => 0xC0,
            // Radix (`Bits`, `Base4`, `Octal`, `Hex`) and DFI encodings use `0`.
            _ => 0,
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod aud05_utf16_tests {
    use super::*;

    /// Verifies `encode_into_with_utf16_width` encodes BMP and non-BMP (surrogate pair) scalars
    /// in both UTF-16BE and UTF-16LE for `Variable` and `Fixed` width modes (`AUD-05`).
    #[test]
    fn test_aud05_encode_into_with_utf16_width_bmp_and_surrogate() {
        // BMP `'A'` + U+1F600 (UTF-16 surrogate pair D83D DE00).
        let input = "A\u{1F600}";

        let mut be_var = Vec::new();
        EncodingKind::Utf16Be
            .encode_into_with_utf16_width(input, &mut be_var, true)
            .expect("utf16be var");
        assert_eq!(be_var, &[0x00, 0x41, 0xD8, 0x3D, 0xDE, 0x00]);

        let mut le_var = Vec::new();
        EncodingKind::Utf16Le
            .encode_into_with_utf16_width(input, &mut le_var, true)
            .expect("utf16le var");
        assert_eq!(le_var, &[0x41, 0x00, 0x3D, 0xD8, 0x00, 0xDE]);

        // Under `Fixed` width mode, valid non-BMP scalars emit their surrogate pair and
        // PUA-encoded lone surrogates (U+E800..=U+EFFF) map back to raw 0xD800..=0xDFFF units.
        let mut be_fix = Vec::new();
        EncodingKind::Utf16Be
            .encode_into_with_utf16_width("A\u{1F600}\u{E800}", &mut be_fix, false)
            .expect("utf16be fixed");
        assert_eq!(be_fix, &[0x00, 0x41, 0xD8, 0x3D, 0xDE, 0x00, 0xD8, 0x00]);

        let mut le_fix = Vec::new();
        EncodingKind::Utf16Le
            .encode_into_with_utf16_width("A\u{1F600}\u{E800}", &mut le_fix, false)
            .expect("utf16le fixed");
        assert_eq!(le_fix, &[0x41, 0x00, 0x3D, 0xD8, 0x00, 0xDE, 0x00, 0xD8]);
    }
}
