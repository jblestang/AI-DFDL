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
//! # Normative References
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:encoding`)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:encodingErrorPolicy`)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder`)

extern crate alloc;
use alloc::string::String;
use core::borrow::Borrow;

// Re-export standalone encoding modules, codecs, sub-byte packed formats, and error/result
// types so downstream `dfdl-core` consumers use a single unified encoding facade.
pub use dfdl_encodings::{
    ascii, ebcdic, iso8859_1, iso8859_13, sub_byte, traits, utf16, utf32, utf8,
    decode_sub_byte_char, decode_sub_byte_char_strict, decode_text_bytes_with_offsets,
    encode_sub_byte_char, encode_text_string, encoding_char_bits,
    encoding_char_width_bits, encoding_mandatory_alignment_bits, encoding_unit_bits,
    find_unmappable_char, has_malformed_input, is_variable_width_encoding,
    strict_sub_byte_code, sub_byte_replacement_code, utf8_lossy_with_offsets, AsciiEncoding,
    Base4Encoding, BitsEncoding, Cp1252Encoding, Dfi1661Dui001Encoding, Dfi264Dui001Encoding,
    DfiAlphaEncoding, DfiTable, EbcdicEncoding, Encoding, EncodingBitOrder, EncodingByteOrder,
    EncodingError, EncodingKind, EncodingResult, HexEncoding, IcaoEncoding, Iso8859_13Encoding,
    Iso8859_1Encoding, OctalEncoding, Packed5BitEncoding, Packed6BitEncoding,
    Packed7BitEncoding, Packed8BitEncoding, Packed8BitReverseEncoding, SubByteEncoding,
    SubByteVariant, Utf16Encoding, Utf32Encoding, Utf8Encoding, ASCII, EBCDIC, ISO_8859_1,
    ISO_8859_13, PACKED_5BIT_CHARS, UTF_16_BE, UTF_16_LE, UTF_32_BE, UTF_32_LE, UTF_8,
};

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::io::traits::{BitOrder, ByteOrder};

impl From<ByteOrder> for EncodingByteOrder {
    /// Converts `dfdl-core`'s `ByteOrder` into `dfdl_encodings`'s `EncodingByteOrder`.
    ///
    /// Used when resolving endianness-neutral Unicode encoding names (`UTF-16`, `UCS-2`,
    /// `UTF-32`, `UCS-4`) against the active `dfdl:byteOrder` schema property.
    ///
    /// # Arguments
    /// - `bo`: Active `dfdl:byteOrder` setting (`BigEndian` or `LittleEndian`).
    ///
    /// # Returns
    /// The corresponding `EncodingByteOrder` variant for `dfdl_encodings`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
    #[inline]
    fn from(bo: ByteOrder) -> Self {
        // Direct 1-to-1 mapping between core I/O byte order and codec byte order.
        match bo {
            ByteOrder::BigEndian => Self::BigEndian,
            ByteOrder::LittleEndian => Self::LittleEndian,
        }
    }
}

impl From<EncodingBitOrder> for BitOrder {
    /// Converts an encoding's inherent `EncodingBitOrder` into `dfdl-core`'s `BitOrder`.
    ///
    /// Sub-byte and bit-qualified encodings (such as `X-DFDL-BITS-MSBF` or
    /// `X-DFDL-5-BIT-PACKED-LSBF`) prescribe an intrinsic bit order that overrides or
    /// constrains the enclosing `dfdl:bitOrder` property.
    ///
    /// # Arguments
    /// - `bit_order`: Inherent bit-significance order required by the encoding.
    ///
    /// # Returns
    /// The equivalent `BitOrder` (`MostSignificantBitFirst` or `LeastSignificantBitFirst`)
    /// for configuring `BitReader` and `BitWriter`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder`)
    #[inline]
    fn from(bit_order: EncodingBitOrder) -> Self {
        // Map codec-level bit significance directly to the stream I/O bit order.
        match bit_order {
            EncodingBitOrder::MostSignificantBitFirst => Self::MostSignificantBitFirst,
            EncodingBitOrder::LeastSignificantBitFirst => Self::LeastSignificantBitFirst,
        }
    }
}

impl From<EncodingError> for DFDLError {
    /// Translates a codec `EncodingError` into a typed `DFDLError` preserving DFDL
    /// backtracking vs. fatal error semantics.
    ///
    /// # Arguments
    /// - `err`: Error returned by encoding name resolution, strict text decoding/encoding,
    ///   or fallible allocation in `dfdl_encodings`.
    ///
    /// # Returns
    /// - `DFDLErrorKind::SchemaDefinition` for unrecognized/empty encoding names (fatal).
    /// - `DFDLErrorKind::Parse` for malformed byte sequences or unmappable characters
    ///   (backtrackable at Points of Uncertainty).
    /// - `DFDLErrorKind::ImplementationLimit` for heap allocation failures (fatal, static
    ///   message requiring no secondary allocation).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048) (Schema Definition vs. Processing Errors)
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:encoding`)
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:encodingErrorPolicy`)
    fn from(err: EncodingError) -> Self {
        match err {
            // Unrecognized encoding identifiers indicate an invalid schema property -> fatal SDE.
            EncodingError::UnknownEncoding(name) => DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!("Schema Definition Error: Unsupported encoding: {}", name),
            ),
            // Malformed input or unmappable scalars under strict policy are speculative parse failures.
            EncodingError::MalformedInput { .. } | EncodingError::UnmappableChar { .. } => {
                DFDLError::new(DFDLErrorKind::Parse, &alloc::format!("Parse Error: {}", err))
            }
            // Use a static diagnostic on OOM so error construction cannot itself fail to allocate.
            EncodingError::AllocationFailed => DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Implementation Limit Exceeded: Allocation failure in character encoding codec",
            ),
        }
    }
}

/// Decodes raw bytes into a Unicode `String` under `encoding`, converting `EncodingError`
/// into `DFDLError`.
///
/// Enforces strict decoding semantics (`dfdl:encodingErrorPolicy="error"`) via
/// `dfdl_encodings::decode_text_bytes` and promotes codec failures into `DFDLError`
/// so callers in the parser runtime can participate in Point-of-Uncertainty backtracking.
///
/// # Arguments
/// - `bytes`: Raw physical byte slice to decode (0-based byte indexing).
/// - `encoding`: Resolved typed `EncodingKind` (or reference/borrow thereof) specifying
///   the character set, code-unit width, and byte order.
///
/// # Returns
/// Decoded UTF-8 `String` representing the logical Infoset text on success.
///
/// # Errors
/// Returns `DFDLError` (`DFDLErrorKind::Parse`) if `bytes` contains invalid/truncated
/// code units, or `DFDLErrorKind::ImplementationLimit` if heap reservation fails.
///
/// # Normative References
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:encoding`)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:encodingErrorPolicy`)
#[inline]
pub fn decode_text_bytes(bytes: &[u8], encoding: impl Borrow<EncodingKind>) -> DFDLResult<String> {
    // Delegate strict decoding to `dfdl_encodings` and convert `EncodingError` into `DFDLError`.
    dfdl_encodings::decode_text_bytes(bytes, encoding).map_err(Into::into)
}

/// Returns the inherent `BitOrder` required by `encoding`, if any.
///
/// Bit-qualified and packed sub-byte encodings (for example `X-DFDL-BITS-MSBF`,
/// `X-DFDL-5-BIT-PACKED-LSBF`, `X-DFDL-US-ASCII-6-BIT-PACKED-MSB-FIRST`, or ICAO)
/// mandate a fixed physical bit order within bytes. Byte-oriented and generic sub-byte
/// encodings defer to the enclosing `dfdl:bitOrder` property and return `None`.
///
/// # Arguments
/// - `encoding`: Resolved `EncodingKind` (or borrow thereof) to query.
///
/// # Returns
/// `Some(BitOrder)` when the encoding prescribes an inherent bit order, or `None` when
/// bit ordering is governed by `dfdl:bitOrder`.
///
/// # Normative References
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder`)
#[must_use]
#[inline]
pub fn encoding_required_bit_order(encoding: impl Borrow<EncodingKind>) -> Option<BitOrder> {
    // Query the codec's inherent bit-order constraint and adapt it to `dfdl-core`'s `BitOrder`.
    encoding.borrow().required_bit_order().map(BitOrder::from)
}

/// Parses a DFDL encoding name and disambiguates unsignaled UTF-16/UTF-32/UCS-2/UCS-4
/// using the active `dfdl:byteOrder`.
///
/// Leading and trailing whitespace on `name` is trimmed and matching is ASCII
/// case-insensitive. Endianness-explicit names (such as `UTF-16BE` or `UTF-32LE`)
/// preserve their declared byte order regardless of `byte_order`, whereas unsignaled
/// `UTF-16`/`UTF16`/`UCS-2` and `UTF-32`/`UTF32`/`UCS-4` select BE or LE from `byte_order`.
///
/// # Arguments
/// - `name`: Raw DFDL encoding identifier string from schema or runtime expression.
/// - `byte_order`: Active `dfdl:byteOrder` used to disambiguate unsignaled multi-byte encodings.
///
/// # Returns
/// A typed, `Copy` `EncodingKind` variant on success.
///
/// # Errors
/// Returns `EncodingError::UnknownEncoding` when `name` is empty or unrecognized.
///
/// # Normative References
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:encoding` byte-order resolution)
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
#[inline]
pub fn parse_name_with_byte_order(
    name: &str,
    byte_order: ByteOrder,
) -> EncodingResult<EncodingKind> {
    // Convert `dfdl-core` `ByteOrder` and resolve the trimmed encoding name in `dfdl_encodings`.
    EncodingKind::parse_name_with_byte_order(name, EncodingByteOrder::from(byte_order))
}

