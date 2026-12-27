//! DFDL character encoding bridge over `dfdl_encodings`.
//!
//! # Architecture Role
//! Re-exports the standalone `dfdl_encodings` codecs, traits, constants, and typed
//! `Copy` `EncodingKind` enumeration through `dfdl-core`, while adapting
//! `EncodingError`, `EncodingByteOrder`, and `EncodingBitOrder` onto `dfdl-core`'s
//! `DFDLError`, `ByteOrder`, and `BitOrder` domain types.
//!
//! # Key Invariants
//! - `EncodingKind` is `Copy` and restricted to built-in supported encodings.
//! - Free helpers accept `impl Borrow<EncodingKind>` instead of raw `&str`, preventing
//!   silent runtime fallbacks to UTF-8 or Latin-1 on misspelled encoding identifiers.
//! - Codec error translation preserves DFDL failure semantics: unknown encoding names
//!   map to fatal `DFDLErrorKind::SchemaDefinition`, malformed byte sequences or
//!   unmappable characters map to backtrackable `DFDLErrorKind::Parse`, and OOM
//!   conditions map to fatal `DFDLErrorKind::ImplementationLimit`.
//!
//! # Normative References (GFD-R-P.240)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (`dfdl:encoding`, `dfdl:byteOrder`)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:encodingErrorPolicy`)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:bitOrder`)

extern crate alloc;
use alloc::string::String;
use core::borrow::Borrow;

// Re-export standalone encoding modules, codecs, sub-byte packed formats, and error/result
// types so downstream `dfdl-core` consumers use a single unified encoding facade.
pub use dfdl_encodings::{
    ascii, decode_sub_byte_char, decode_sub_byte_char_strict, decode_text_bytes_with_offsets,
    decode_text_bytes_with_offsets_and_utf16_width, decode_utf16_code_units,
    decode_utf16_code_units_strict, ebcdic, encode_sub_byte_char, encode_text_string,
    encode_text_string_with_utf16_width, encode_utf16_code_units, encoding_char_bits,
    encoding_char_width_bits, encoding_mandatory_alignment_bits, encoding_unit_bits,
    find_unmappable_char, has_malformed_input, has_malformed_input_with_utf16_width,
    is_variable_width_encoding, iso8859_1, iso8859_13, strict_sub_byte_code, sub_byte,
    sub_byte_replacement_code, traits, utf16, utf16_has_malformed_with_width, utf32, utf8,
    utf8_is_continuation, utf8_is_valid_continuation, utf8_lossy_with_offsets, utf8_sequence_len,
    AsciiEncoding, Base4Encoding, BitsEncoding, Cp1252Encoding, Dfi1661Dui001Encoding,
    Dfi264Dui001Encoding, DfiAlphaEncoding, DfiTable, EbcdicEncoding, Encoding, EncodingBitOrder,
    EncodingByteOrder, EncodingError, EncodingKind, EncodingResult, HexEncoding, IcaoEncoding,
    Iso8859_13Encoding, Iso8859_1Encoding, OctalEncoding, Packed5BitEncoding, Packed6BitEncoding,
    Packed7BitEncoding, Packed8BitEncoding, Packed8BitReverseEncoding, SubByteEncoding,
    SubByteVariant, Utf16Encoding, Utf32Encoding, Utf8Encoding, ASCII, EBCDIC, ISO_8859_1,
    ISO_8859_13, PACKED_5BIT_CHARS, UTF_16_BE, UTF_16_LE, UTF_32_BE, UTF_32_LE, UTF_8,
};

use crate::error::{DFDLError, DFDLResult};
use crate::io::traits::{BitOrder, ByteOrder};

/// Converts `dfdl-io`'s `ByteOrder` into `dfdl_encodings`'s `EncodingByteOrder`.
#[inline]
#[must_use]
pub const fn to_encoding_byte_order(bo: ByteOrder) -> EncodingByteOrder {
    match bo {
        ByteOrder::BigEndian => EncodingByteOrder::BigEndian,
        ByteOrder::LittleEndian => EncodingByteOrder::LittleEndian,
    }
}

/// Converts an encoding's inherent `EncodingBitOrder` into `dfdl-io`'s `BitOrder`.
#[inline]
#[must_use]
pub const fn from_encoding_bit_order(bit_order: EncodingBitOrder) -> BitOrder {
    match bit_order {
        EncodingBitOrder::MostSignificantBitFirst => BitOrder::MostSignificantBitFirst,
        EncodingBitOrder::LeastSignificantBitFirst => BitOrder::LeastSignificantBitFirst,
    }
}

/// Translates a codec `EncodingError` into a typed `DFDLError` preserving DFDL
/// backtracking vs. fatal error semantics.
#[must_use]
pub fn encoding_error_to_dfdl(err: EncodingError) -> DFDLError {
    match err {
        EncodingError::UnknownEncoding(name) => DFDLError::sde(
            crate::SdeKind::InvalidPropertyValue,
            &alloc::format!("Schema Definition Error: Unsupported encoding: {}", name),
        ),
        EncodingError::MalformedInput { .. } | EncodingError::UnmappableChar { .. } => {
            DFDLError::parse(
                crate::ParseKind::EncodingError,
                &alloc::format!("Parse Error: {}", err),
            )
        }
        EncodingError::AllocationFailed => DFDLError::limit_static(
            crate::LimitKind::OutOfMemory,
            "Implementation Limit Exceeded: Allocation failure in character encoding codec",
        ),
        _ => DFDLError::parse(
            crate::ParseKind::EncodingError,
            &alloc::format!("Parse Error: {}", err),
        ),
    }
}

/// Decodes raw bytes into a Unicode `String` under `encoding` using replacement semantics
/// (`dfdl:encodingErrorPolicy="replace"`), converting `EncodingError` into `DFDLError`.
///
/// Malformed code units are replaced with `U+FFFD` rather than returning an error.
/// Callers enforcing `dfdl:encodingErrorPolicy="error"` must use [`decode_text_bytes_strict`]
/// or check `has_malformed_input` / `has_malformed_input_with_utf16_width` beforehand.
///
/// # Errors
/// Returns `DFDLErrorKind::ImplementationLimit` if heap reservation fails.
///
/// # Normative References (GFD-R-P.240)
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (`dfdl:encoding`)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:encodingErrorPolicy`)
#[inline]
pub fn decode_text_bytes(bytes: &[u8], encoding: impl Borrow<EncodingKind>) -> DFDLResult<String> {
    dfdl_encodings::decode_text_bytes(bytes, encoding).map_err(encoding_error_to_dfdl)
}

/// Strictly decodes raw bytes into a Unicode `String` under `dfdl:encodingErrorPolicy="error"`.
///
/// # Errors
/// Returns `DFDLErrorKind::Parse` on malformed input, or `DFDLErrorKind::ImplementationLimit` on OOM.
#[inline]
pub fn decode_text_bytes_strict(
    bytes: &[u8],
    encoding: impl Borrow<EncodingKind>,
) -> DFDLResult<String> {
    dfdl_encodings::decode_text_bytes_strict(bytes, encoding).map_err(encoding_error_to_dfdl)
}

/// Strictly decodes raw bytes into a Unicode `String`, respecting `dfdl:utf16Width`.
///
/// Under `is_utf16_variable_width == false` (`dfdl:utf16Width="fixed"`), unpaired UTF-16 surrogates
/// are non-errors per GFD-R-P.240 §11.2; use [`decode_utf16_code_units_strict`] when lossless
/// 16-bit code-unit preservation is required.
///
/// # Errors
/// Returns `DFDLErrorKind::Parse` on malformed input, or `DFDLErrorKind::ImplementationLimit` on OOM.
#[inline]
pub fn decode_text_bytes_strict_with_utf16_width(
    bytes: &[u8],
    encoding: impl Borrow<EncodingKind>,
    is_utf16_variable_width: bool,
) -> DFDLResult<String> {
    dfdl_encodings::decode_text_bytes_strict_with_utf16_width(
        bytes,
        encoding,
        is_utf16_variable_width,
    )
    .map_err(encoding_error_to_dfdl)
}

/// Decodes raw bytes into a Unicode `String`, preserving lone UTF-16 surrogates via PUA
/// (`U+E800..=U+EFFF`) when `is_utf16_variable_width == false` (`dfdl:utf16Width="fixed"`) (`AUD-F10`).
#[inline]
pub fn decode_text_bytes_with_utf16_width(
    bytes: &[u8],
    encoding: impl Borrow<EncodingKind>,
    is_utf16_variable_width: bool,
) -> DFDLResult<String> {
    dfdl_encodings::decode_text_bytes_with_utf16_width(bytes, encoding, is_utf16_variable_width)
        .map_err(encoding_error_to_dfdl)
}

/// Fallible DFDL wrapper over [`dfdl_encodings::try_encode_text_string`] (`SF-10`).
#[inline]
pub fn try_encode_text_string(
    text: &str,
    encoding: impl Borrow<EncodingKind>,
) -> DFDLResult<alloc::vec::Vec<u8>> {
    dfdl_encodings::try_encode_text_string(text, encoding).map_err(encoding_error_to_dfdl)
}

/// Fallible DFDL wrapper over [`dfdl_encodings::try_decode_text_bytes_with_offsets`] (`SF-10`).
#[inline]
pub fn try_decode_text_bytes_with_offsets(
    bytes: &[u8],
    encoding: impl Borrow<EncodingKind>,
) -> DFDLResult<(String, alloc::vec::Vec<usize>)> {
    dfdl_encodings::try_decode_text_bytes_with_offsets(bytes, encoding)
        .map_err(encoding_error_to_dfdl)
}

/// Fallible DFDL wrapper over [`dfdl_encodings::try_decode_text_bytes_with_offsets_and_utf16_width`] (`SF-10`).
#[inline]
pub fn try_decode_text_bytes_with_offsets_and_utf16_width(
    bytes: &[u8],
    encoding: impl Borrow<EncodingKind>,
    is_utf16_variable_width: bool,
) -> DFDLResult<(String, alloc::vec::Vec<usize>)> {
    dfdl_encodings::try_decode_text_bytes_with_offsets_and_utf16_width(
        bytes,
        encoding,
        is_utf16_variable_width,
    )
    .map_err(encoding_error_to_dfdl)
}

/// Returns the inherent `BitOrder` required by `encoding`, if any.
///
/// Bit-qualified and packed sub-byte encodings mandate a fixed physical bit order within bytes.
/// Callers switching bit order MUST enforce byte-boundary alignment per GFD-R-P.240 §11 (p. 80).
///
/// # Normative References (GFD-R-P.240)
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (`dfdl:bitOrder`)
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Byte Order and Bit Order)
#[must_use]
#[inline]
pub fn encoding_required_bit_order(encoding: impl Borrow<EncodingKind>) -> Option<BitOrder> {
    encoding
        .borrow()
        .required_bit_order()
        .map(from_encoding_bit_order)
}

/// Parses a DFDL encoding name, ignoring `byte_order` per GFD-R-P.240 §11 (pp. 79–80).
///
/// Per the DFDL 1.0 specification, `dfdl:byteOrder` is never used to establish the byte
/// order of text/strings: `"UTF-16"` is equivalent to `"UTF-16BE"`, `"UTF-32"` to
/// `"UTF-32BE"`, `"UCS-2"` to `"UCS-2BE"`, and `"UCS-4"` to `"UTF-32BE"`.
///
/// # Errors
/// Returns `EncodingError::UnknownEncoding` when `name` is empty or unrecognized.
#[inline]
pub fn parse_name_with_byte_order(
    name: &str,
    byte_order: ByteOrder,
) -> EncodingResult<EncodingKind> {
    EncodingKind::parse_name_with_byte_order(name, to_encoding_byte_order(byte_order))
}
