//! Free-function encoding dispatch wrappers accepting `impl Borrow<EncodingKind>`.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use core::borrow::Borrow;

use crate::error::EncodingResult;
use crate::kind::EncodingKind;
use crate::order::EncodingBitOrder;
use crate::traits::Encoding;

/// Decodes raw bytes into a Unicode `String` according to a typed `EncodingKind`.
///
/// Free-function wrapper accepting either an owned `EncodingKind` or `&EncodingKind`
/// via `Borrow<EncodingKind>`. Equivalent to calling `encoding.borrow().decode_text_bytes(bytes)`.
///
/// # Arguments
/// * `bytes` - Raw wire bytes in the encoding's native byte order.
/// * `encoding` - Target `EncodingKind` descriptor.
///
/// # Returns
/// Decoded UTF-8 `String` using the codec's native decoding rules.
///
/// # Errors
/// Returns `EncodingError` if strict decoding fails or heap allocation fails.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
#[inline]
pub fn decode_text_bytes(
    bytes: &[u8],
    encoding: impl Borrow<EncodingKind>,
) -> EncodingResult<String> {
    encoding.borrow().decode_text_bytes(bytes)
}

/// Strictly decodes raw bytes into a Unicode `String` under `dfdl:encodingErrorPolicy="error"`.
#[inline]
pub fn decode_text_bytes_strict(
    bytes: &[u8],
    encoding: impl Borrow<EncodingKind>,
) -> EncodingResult<String> {
    encoding.borrow().decode_text_bytes_strict(bytes)
}

/// Strictly decodes raw bytes into a Unicode `String`, respecting `dfdl:utf16Width`.
///
/// Under `is_utf16_variable_width == false` (`dfdl:utf16Width="fixed"`), unpaired surrogates do not
/// trigger `MalformedInput` per GFD-R-P.240 §11.2; use [`decode_utf16_code_units_strict`](crate::decode_utf16_code_units_strict)
/// when lossless 16-bit code-unit preservation is required.
#[inline]
pub fn decode_text_bytes_strict_with_utf16_width(
    bytes: &[u8],
    encoding: impl Borrow<EncodingKind>,
    is_utf16_variable_width: bool,
) -> EncodingResult<String> {
    encoding
        .borrow()
        .decode_text_bytes_strict_with_utf16_width(bytes, is_utf16_variable_width)
}

/// Decodes raw bytes into a `String`, preserving lone UTF-16 surrogates via PUA (`U+E800..=U+EFFF`)
/// when `is_utf16_variable_width == false` (`dfdl:utf16Width="fixed"`) (`AUD-F10`).
#[inline]
pub fn decode_text_bytes_with_utf16_width(
    bytes: &[u8],
    encoding: impl Borrow<EncodingKind>,
    is_utf16_variable_width: bool,
) -> EncodingResult<String> {
    encoding
        .borrow()
        .decode_text_bytes_with_utf16_width(bytes, is_utf16_variable_width)
}

/// Decodes raw bytes with per-character byte offsets, preserving lone UTF-16 surrogates
/// via PUA when `is_utf16_variable_width == false` (`AUD-F10`).
/// Fallible variant of [`decode_text_bytes_with_offsets_and_utf16_width`] (`SF-10`).
#[inline]
pub fn try_decode_text_bytes_with_offsets_and_utf16_width(
    bytes: &[u8],
    encoding: impl Borrow<EncodingKind>,
    is_utf16_variable_width: bool,
) -> EncodingResult<(String, Vec<usize>)> {
    encoding
        .borrow()
        .try_decode_text_bytes_with_offsets_and_utf16_width(bytes, is_utf16_variable_width)
}

/// Infallible convenience wrapper over [`try_decode_text_bytes_with_offsets_and_utf16_width`].
#[must_use]
#[inline]
pub fn decode_text_bytes_with_offsets_and_utf16_width(
    bytes: &[u8],
    encoding: impl Borrow<EncodingKind>,
    is_utf16_variable_width: bool,
) -> (String, Vec<usize>) {
    encoding
        .borrow()
        .decode_text_bytes_with_offsets_and_utf16_width(bytes, is_utf16_variable_width)
}

/// Fallible variant of [`encode_text_string_with_utf16_width`] (`SF-10`).
#[inline]
pub fn try_encode_text_string_with_utf16_width(
    text: &str,
    encoding: impl Borrow<EncodingKind>,
    is_utf16_variable_width: bool,
) -> EncodingResult<Vec<u8>> {
    encoding
        .borrow()
        .try_encode_text_string_with_utf16_width(text, is_utf16_variable_width)
}

/// Encodes a Unicode string into raw bytes, restoring PUA-encoded lone UTF-16 surrogates
/// (`U+E800..=U+EFFF` -> `0xD800..=0xDFFF`) when `is_utf16_variable_width == false` (`AUD-F10`).
#[must_use]
#[inline]
pub fn encode_text_string_with_utf16_width(
    text: &str,
    encoding: impl Borrow<EncodingKind>,
    is_utf16_variable_width: bool,
) -> Vec<u8> {
    encoding
        .borrow()
        .encode_text_string_with_utf16_width(text, is_utf16_variable_width)
}

/// Fallible variant of [`encode_text_string`] propagating OOM errors (`SF-10`).
#[inline]
pub fn try_encode_text_string(
    text: &str,
    encoding: impl Borrow<EncodingKind>,
) -> EncodingResult<Vec<u8>> {
    encoding.borrow().try_encode_text_string(text)
}

/// Encodes a Unicode string into raw bytes according to a typed `EncodingKind`.
///
/// Unmappable characters are replaced using the target encoding's fallback byte or code;
/// call `find_unmappable_char` beforehand when `dfdl:encodingErrorPolicy="error"`.
/// For sub-byte encodings, emits one unpacked code byte per input character.
///
/// # Arguments
/// * `text` - UTF-8 source string slice.
/// * `encoding` - Target `EncodingKind` descriptor.
///
/// # Returns
/// Newly allocated `Vec<u8>` containing the encoded byte representation.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
#[inline]
#[must_use]
pub fn encode_text_string(text: &str, encoding: impl Borrow<EncodingKind>) -> Vec<u8> {
    encoding.borrow().encode_text_string(text)
}

/// Returns the first character of `text` that `encoding` cannot represent, if any.
///
/// Used by unparsers to enforce `dfdl:encodingErrorPolicy="error"` per DFDL 1.0 §11.2
/// before emitting wire bytes or bit-packed code words.
///
/// # Arguments
/// * `text` - UTF-8 source string slice to validate.
/// * `encoding` - Target `EncodingKind` descriptor.
///
/// # Returns
/// `Some(ch)` for the first unmappable scalar value, or `None` if all characters fit.
///
/// # Normative References
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
#[must_use]
#[inline]
pub fn find_unmappable_char(text: &str, encoding: impl Borrow<EncodingKind>) -> Option<char> {
    Encoding::find_unmappable_char(encoding.borrow(), text)
}

/// Decodes raw bytes into a Unicode `String` while tracking 0-based source byte offsets.
///
/// The returned `offsets` vector stores the 0-based starting byte index in `bytes` for
/// each decoded character, plus a trailing sentinel equal to `bytes.len()`. Callers use
/// this mapping to convert character positions back into byte boundaries during delimiter
/// scanning (`dfdl:initiator`, `dfdl:terminator`, `dfdl:separator`).
///
/// # Arguments
/// * `bytes` - Raw wire bytes to decode.
/// * `encoding` - Source `EncodingKind` descriptor.
///
/// # Returns
/// Tuple `(decoded_text, byte_offsets)` for delimiter scanning and length calculations.
///
/// # Normative References
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
///
/// Fallible variant of [`decode_text_bytes_with_offsets`] propagating OOM errors (`SF-10`).
#[inline]
pub fn try_decode_text_bytes_with_offsets(
    bytes: &[u8],
    encoding: impl Borrow<EncodingKind>,
) -> EncodingResult<(String, Vec<usize>)> {
    Encoding::try_decode_text_bytes_with_offsets(encoding.borrow(), bytes)
}

/// Infallible convenience wrapper over [`try_decode_text_bytes_with_offsets`].
#[must_use]
#[inline]
pub fn decode_text_bytes_with_offsets(
    bytes: &[u8],
    encoding: impl Borrow<EncodingKind>,
) -> (String, Vec<usize>) {
    Encoding::decode_text_bytes_with_offsets(encoding.borrow(), bytes)
}

/// Returns `true` when `bytes` contains malformed sequences for `encoding`.
///
/// Checks UTF-8 validity, ASCII 7-bit bounds, CP1252 undefined slots, and UTF-16/UTF-32
/// surrogate or truncation errors. Bijective single-byte encodings return `false`.
///
/// # Arguments
/// * `bytes` - Raw wire bytes to inspect.
/// * `encoding` - Source `EncodingKind` descriptor.
///
/// # Returns
/// `true` if any malformed input sequence is detected; `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
#[must_use]
#[inline]
pub fn has_malformed_input(bytes: &[u8], encoding: impl Borrow<EncodingKind>) -> bool {
    Encoding::has_malformed_input(encoding.borrow(), bytes)
}

/// Checks malformed byte sequences respecting `dfdl:utf16Width` per GFD-R-P.240 §11.2.
#[must_use]
#[inline]
pub fn has_malformed_input_with_utf16_width(
    bytes: &[u8],
    encoding: impl Borrow<EncodingKind>,
    is_utf16_variable_width: bool,
) -> bool {
    encoding
        .borrow()
        .has_malformed_input_with_utf16_width(bytes, is_utf16_variable_width)
}

/// Returns the number of bits per character code unit if `encoding` uses sub-byte/packed widths.
///
/// Distinguishes bit-packed encodings (`1..=8` bits per character on 1-bit alignment) from
/// byte-aligned encodings (`None`).
///
/// # Arguments
/// * `encoding` - Target `EncodingKind` descriptor.
///
/// # Returns
/// `Some(bits)` in `1..=8` for sub-byte/packed encodings, or `None` for standard byte/UTF encodings.
///
/// # Normative References
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
#[must_use]
#[inline]
pub fn encoding_char_bits(encoding: impl Borrow<EncodingKind>) -> Option<usize> {
    encoding.borrow().char_bits()
}

/// Returns the encoding code-unit width in bits (`1`, `8`, `16`, or `32`).
///
/// Determines the minimum stepping granularity in bits for character-length and byte-swap
/// calculations across byte, UTF-16, UTF-32, and sub-byte encodings.
///
/// # Arguments
/// * `encoding` - Target `EncodingKind` descriptor.
///
/// # Returns
/// Bit width of one code unit (`1` for bit-packed, `8` for byte, `16` for UTF-16, `32` for UTF-32).
///
/// # Normative References
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
#[must_use]
#[inline]
pub fn encoding_unit_bits(encoding: impl Borrow<EncodingKind>) -> usize {
    encoding.borrow().unit_bits()
}

/// Returns the character bit width for an encoding (`char_bits()` for sub-byte/packed,
/// otherwise `unit_bits()`), for `dfdl:lengthUnits="characters"` arithmetic.
///
/// Ensures `Packed5Bit` yields `5` (not `unit_bits() == 1`) while `Utf16Be` yields `16`.
///
/// # Arguments
/// * `encoding` - Target `EncodingKind` descriptor.
///
/// # Returns
/// Fixed character width in bits (`1..=8`, `16`, or `32`).
///
/// # Normative References
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
#[must_use]
#[inline]
pub fn encoding_char_width_bits(encoding: impl Borrow<EncodingKind>) -> usize {
    encoding.borrow().char_width_bits()
}

/// Returns the Mandatory Text Alignment (MTA) in bits for a given character set encoding.
///
/// Used by alignment pre-checks before parsing or unparsing text elements and initiators.
///
/// # Arguments
/// * `encoding` - Target `EncodingKind` descriptor.
///
/// # Returns
/// `1` for bit-packed/sub-byte encodings, or `8` for all byte-oriented encodings.
///
/// # Normative References
/// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
/// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147)
#[must_use]
#[inline]
pub fn encoding_mandatory_alignment_bits(encoding: impl Borrow<EncodingKind>) -> usize {
    encoding.borrow().mandatory_alignment_bits()
}

/// Returns the inherent `EncodingBitOrder` required by `encoding`, if any.
///
/// Bit-order-qualified encodings override `dfdl:bitOrder` from the schema context per
/// DFDL 1.0 §11.3 and §11.4.
///
/// # Arguments
/// * `encoding` - Target `EncodingKind` descriptor.
///
/// # Returns
/// `Some(bit_order)` when the encoding fixes bit order (`*Msbf`, `*Lsbf`, `Icao`,
/// `Packed8BitReverse`), or `None` when schema `dfdl:bitOrder` applies.
///
/// # Normative References
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
#[must_use]
#[inline]
pub fn encoding_required_bit_order(
    encoding: impl Borrow<EncodingKind>,
) -> Option<EncodingBitOrder> {
    encoding.borrow().required_bit_order()
}

/// Lossily decodes an integer code point into a `char` for sub-byte encodings.
///
/// Intended for `dfdl:encodingErrorPolicy="replace"` or masked radix decoding where
/// every extracted `N`-bit code word produces a character without failing.
///
/// # Arguments
/// * `code` - Right-aligned integer code word extracted from the bitstream.
/// * `encoding` - Sub-byte `EncodingKind` descriptor.
///
/// # Returns
/// Decoded Unicode `char` (with codec-defined masking or replacement on invalid codes).
///
/// # Normative References
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
#[must_use]
#[inline]
pub fn decode_sub_byte_char(code: u64, encoding: impl Borrow<EncodingKind>) -> char {
    Encoding::decode_sub_byte_char(encoding.borrow(), code)
}

/// Strictly decodes an integer code point for sub-byte encodings (`None` if unmapped).
///
/// Intended for `dfdl:encodingErrorPolicy="error"` so parsers can raise a processing error
/// when an extracted code word falls outside the encoding's defined table.
///
/// # Arguments
/// * `code` - Right-aligned integer code word extracted from the bitstream.
/// * `encoding` - Sub-byte `EncodingKind` descriptor.
///
/// # Returns
/// `Some(ch)` if `code` is defined in `encoding`, or `None` if unmapped/out-of-range.
///
/// # Normative References
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
#[must_use]
#[inline]
pub fn decode_sub_byte_char_strict(code: u64, encoding: impl Borrow<EncodingKind>) -> Option<char> {
    Encoding::decode_sub_byte_char_strict(encoding.borrow(), code)
}

/// Strictly maps a character to its integer code in a sub-byte encoding (`None` if unmappable).
///
/// Intended for `dfdl:encodingErrorPolicy="error"` during unparsing to reject characters
/// outside the target sub-byte repertoire prior to bitstream packing.
///
/// # Arguments
/// * `ch` - Unicode scalar value to encode.
/// * `encoding` - Sub-byte `EncodingKind` descriptor.
///
/// # Returns
/// `Some(code)` fitting in `char_bits()` bits, or `None` if `ch` is not representable.
///
/// # Normative References
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
#[must_use]
#[inline]
pub fn strict_sub_byte_code(ch: char, encoding: impl Borrow<EncodingKind>) -> Option<u64> {
    Encoding::strict_sub_byte_code(encoding.borrow(), ch)
}

/// Returns the replacement code used in place of an unmappable character
/// under `dfdl:encodingErrorPolicy="replace"`.
///
/// Matches each sub-byte encoding's canonical substitute code word (such as `'?'` in 7-bit
/// ASCII or `'_'` in 6-bit packed ASCII).
///
/// # Arguments
/// * `encoding` - Sub-byte `EncodingKind` descriptor.
///
/// # Returns
/// Integer code word emitted on replacement (`29`, `32`, `0x1F`, `0x3F`, or `0`).
///
/// # Normative References
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
#[must_use]
#[inline]
pub fn sub_byte_replacement_code(encoding: impl Borrow<EncodingKind>) -> u64 {
    Encoding::sub_byte_replacement_code(encoding.borrow())
}

/// Encodes a character into its `(code, bit_width)` pair for sub-byte encodings.
///
/// Falls back to `sub_byte_replacement_code` when `ch` is unmappable under `"replace"` policy.
/// Returns `None` when invoked on a byte-aligned encoding (`char_bits().is_none()`).
///
/// # Arguments
/// * `ch` - Unicode scalar value to encode.
/// * `encoding` - Sub-byte `EncodingKind` descriptor.
///
/// # Returns
/// `Some((code, char_bits))` for sub-byte/packed encodings, or `None` for byte-aligned encodings.
///
/// # Normative References
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
#[must_use]
#[inline]
pub fn encode_sub_byte_char(ch: char, encoding: impl Borrow<EncodingKind>) -> Option<(u64, usize)> {
    Encoding::encode_sub_byte_char(encoding.borrow(), ch)
}

/// Returns `true` if `encoding` is a variable-width character encoding (such as UTF-8).
///
/// Fixed-width byte, UTF-16/UTF-32 (code-unit), and sub-byte encodings return `false`,
/// enabling O(1) bit-length arithmetic from character counts.
///
/// # Arguments
/// * `encoding` - Target `EncodingKind` descriptor.
///
/// # Returns
/// `true` solely for `EncodingKind::Utf8`; `false` for all fixed-unit encodings.
///
/// # Normative References
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
#[must_use]
#[inline]
pub fn is_variable_width_encoding(encoding: impl Borrow<EncodingKind>) -> bool {
    encoding.borrow().is_variable_width()
}
