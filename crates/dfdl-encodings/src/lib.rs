//! DFDL Character Encoding Engine (`#![no_std]` + `alloc`).
//!
//! Conforms to DFDL 1.0 Specification §11 (`dfdl:encoding`) and Appendix D sub-byte/DFI codecs.
//!
//! # Architecture Role
//! Provides a standalone, zero-dependency, `Copy` `EncodingKind` enum and static-dispatch
//! `Encoding` trait shared across `dfdl-core`, `dfdl-schema`, `dfdl-layers`, and test harnesses.
//! Exposes three complementary interfaces:
//! - `EncodingKind`: a `Copy` discriminant enum resolved from DFDL schema encoding names.
//! - `Encoding`: a static-dispatch trait implemented both by concrete codec types (for example,
//!   `Utf8Encoding`, `Utf16Encoding`, `SubByteEncoding`) and by `EncodingKind` itself.
//! - Free-function wrappers (`decode_text_bytes`, `encode_text_string`, `find_unmappable_char`,
//!   and sub-byte helpers) accepting `impl Borrow<EncodingKind>` for ergonomic call sites.
//!
//! # Key Invariants
//! - `EncodingKind` is `Copy` (`#![no_std]` + `alloc`) and strictly enumerates only
//!   supported encodings; unknown encoding names fail explicitly with
//!   `EncodingError::UnknownEncoding` at name resolution time instead of falling back
//!   to UTF-8 or Latin-1.
//! - Per GFD-R-P.240 §11 (pp. 79–80), `dfdl:byteOrder` never establishes the byte order of
//!   text/strings; unsignaled fixed-unit Unicode names (`UTF-16`, `UTF16`, `UCS-2`,
//!   `UTF-32`, `UTF32`, `UCS-4`) always resolve to big-endian.
//! - Bit-order-qualified encodings (`*Msbf`, `*Lsbf`, `Icao`,
//!   `Packed8BitReverse`) report an inherent `EncodingKind::required_bit_order` that takes
//!   precedence over schema `dfdl:bitOrder` (callers must enforce byte-boundary transitions
//!   when bit order changes per GFD-R-P.240 §11 p. 80).
//! - Sub-byte and packed encodings operate on 1-bit stream stepping units and 1-bit
//!   mandatory text alignment (`unit_bits() == 1`, `mandatory_alignment_bits() == 1`),
//!   while `char_width_bits()` returns the GFD-R-P.240 §33.4/§33.5 character code-unit width.
//!   Standard byte encodings use 8-bit mandatory alignment and UTF-16/UTF-32/UCS-2 use
//!   16/32-bit code units with 8-bit mandatory text alignment.
//! - All `#![forbid(unsafe_code)]` guarantees hold crate-wide, and `encode_into`
//!   writes directly into the destination buffer via fallible `error::try_*` helpers.
//!
//! # Normative References (GFD-R-P.240)
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) — Default Property Values
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) — Common Content and Framing Properties
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) — Unicode Byte Order Mark (BOM)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Character Encoding and Decoding Errors
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — Byte Order and Bit Order
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) — `dfdl:bitOrder` Example
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Aligned Data & Mandatory Text Alignment
//! - [DFDL 1.0 §33 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252) — DFDL Standard Encodings

// Enable `no_std` for embedded/Wasm targets while retaining `std` during tests or `std` feature builds.
#![cfg_attr(not(any(feature = "std", test)), no_std)]
// Crate-wide safety guarantee: no unsafe blocks or FFI calls anywhere in encoding codecs.
#![forbid(unsafe_code)]

// Pull in heap-allocated `String` and `Vec` from `alloc` for `#![no_std]` compatibility.
extern crate alloc;

/// 7-bit US-ASCII character encoding codec.
///
/// Validates `0x00..=0x7F` code points and treats bytes `>= 0x80` as malformed under strict
/// error policy or `'?'` / `'\u{FFFD}'` under replacement policy.
pub mod ascii;
/// EBCDIC (IBM037 / CP037) single-byte character encoding codec.
///
/// Implements bidirectional 256-entry lookup tables mapping IBM037 bytes to Unicode scalars
/// for mainframe and legacy financial binary formats.
pub mod ebcdic;
/// Typed encoding errors and OOM-safe collection helpers.
///
/// Exposes `EncodingError`, `EncodingResult`, and fallible slice-append helpers used across
/// `#![no_std]` + `alloc` codecs to avoid panicking on allocation failure.
pub mod error;
/// ISO-8859-1 (Latin-1) and Windows-1252 (`Cp1252`) single-byte codecs.
///
/// Separates strict Latin-1 (`0x00..=0xFF` -> `U+0000..=U+00FF`) from Windows-1252, which
/// maps `0x80..=0x9F` printable glyphs while flagging the 5 undefined slots as malformed.
pub mod iso8859_1;
/// ISO-8859-13 (Latin-7 / Baltic Rim) single-byte character encoding codec.
///
/// Provides full 256-entry bidirectional translation between Latin-7 wire bytes and Unicode.
pub mod iso8859_13;
/// Byte-order and bit-order descriptors for encoding resolution.
///
/// Defines `EncodingByteOrder` and `EncodingBitOrder` used to resolve unsignaled UTF/UCS
/// encodings and report inherent bit-order overrides per DFDL 1.0 §11.1 / §11.3.
pub mod order;
/// Sub-byte, packed-bit, and aviation/tactical DFI character encodings.
///
/// Houses 1-bit through 8-bit packed codecs (`Bits`, `Base4`, `Octal`, `Hex`, `Packed5Bit`,
/// `Packed6Bit`, `Icao`, `Packed7Bit`, `Packed8Bit`, `Packed8BitReverse`) and DFI tables.
pub mod sub_byte;
/// Core `Encoding` trait defining DFDL character decoding, encoding, and alignment.
///
/// Establishes the static-dispatch interface implemented by all concrete codecs and `EncodingKind`.
pub mod traits;
/// UTF-16 (Big-Endian and Little-Endian) 16-bit code-unit codec.
///
/// Handles 2-byte BMP units, 4-byte surrogate pairs, and strict unpaired-surrogate detection.
pub mod utf16;
/// UTF-32 (Big-Endian and Little-Endian) 32-bit code-unit codec.
///
/// Handles fixed 4-byte Unicode scalar decoding/encoding and out-of-range codepoint checks.
pub mod utf32;
/// UTF-8 variable-width character encoding codec and lossy offset decoder.
///
/// Provides strict/lossy UTF-8 decoding, character-to-byte offset indexing, and malformation checks.
pub mod utf8;

// Re-export concrete codec structs, order enums, error types, and core trait at crate root.
pub use ascii::AsciiEncoding;
pub use ebcdic::EbcdicEncoding;
pub use error::{EncodingError, EncodingResult};
pub use iso8859_1::{Cp1252Encoding, Iso8859_1Encoding};
pub use iso8859_13::Iso8859_13Encoding;
pub use order::{EncodingBitOrder, EncodingByteOrder};
pub use sub_byte::{
    Base4Encoding, BitsEncoding, Dfi1661Dui001Encoding, Dfi264Dui001Encoding, DfiAlphaEncoding,
    DfiTable, HexEncoding, IcaoEncoding, OctalEncoding, Packed5BitEncoding, Packed6BitEncoding,
    Packed7BitEncoding, Packed8BitEncoding, Packed8BitReverseEncoding, SubByteEncoding,
    SubByteVariant, PACKED_5BIT_CHARS,
};
pub use traits::Encoding;
pub use utf16::{
    decode_utf16_code_units, decode_utf16_code_units_strict, decode_utf16_with_offsets_and_width,
    decode_utf16_with_width, encode_utf16_code_units, encode_utf16_with_width,
    lone_surrogate_to_pua, pua_to_lone_surrogate, utf16_has_malformed_with_width, Ucs2Encoding,
    Utf16Encoding, LONE_SURROGATE_PUA_OFFSET,
};
pub use utf32::Utf32Encoding;
pub use utf8::{
    utf8_is_continuation, utf8_is_valid_continuation, utf8_lossy_with_offsets, utf8_sequence_len,
    Utf8Encoding,
};

/// Static singleton for UTF-8 (`UTF-8`) encoding.
///
/// Variable-width (`1..=4` bytes per Unicode scalar) with 8-bit code units and 8-bit
/// mandatory text alignment. Serves as `&dyn Encoding` without heap allocation.
pub static UTF_8: Utf8Encoding = Utf8Encoding;
/// Static singleton for 7-bit US-ASCII (`US-ASCII`) encoding.
///
/// Single-byte encoding covering `0x00..=0x7F` with 8-bit code units and 8-bit
/// mandatory text alignment. Bytes `>= 0x80` are malformed under strict mode.
pub static ASCII: AsciiEncoding = AsciiEncoding;
/// Static singleton for ISO-8859-1 (`ISO-8859-1`) encoding.
///
/// Bijective single-byte Latin-1 encoding mapping `0x00..=0xFF` directly to
/// Unicode code points `U+0000..=U+00FF`.
pub static ISO_8859_1: Iso8859_1Encoding = Iso8859_1Encoding;
/// Static singleton for ISO-8859-13 (`ISO-8859-13`) encoding.
///
/// Single-byte Latin-7 / Baltic Rim encoding with 8-bit code units and 8-bit
/// mandatory text alignment.
pub static ISO_8859_13: Iso8859_13Encoding = Iso8859_13Encoding;
/// Static singleton for IBM037 EBCDIC (`IBM037`) encoding.
///
/// Single-byte IBM codepage 037 mapping US/Canada/Netherlands EBCDIC byte values
/// to Unicode scalar values with 8-bit mandatory text alignment.
pub static EBCDIC: EbcdicEncoding = EbcdicEncoding;
/// Static singleton for UTF-16 Big-Endian (`UTF-16BE`) encoding.
///
/// Fixed 16-bit code-unit encoding in network (big-endian) byte order with 8-bit
/// mandatory text alignment per DFDL 1.0 §12.1.2.
pub static UTF_16_BE: Utf16Encoding = Utf16Encoding::BE;
/// Static singleton for UTF-16 Little-Endian (`UTF-16LE`) encoding.
///
/// Fixed 16-bit code-unit encoding in little-endian byte order with 8-bit
/// mandatory text alignment per DFDL 1.0 §12.1.2.
pub static UTF_16_LE: Utf16Encoding = Utf16Encoding::LE;
/// Static singleton for UTF-32 Big-Endian (`UTF-32BE`) encoding.
///
/// Fixed 32-bit code-unit encoding in big-endian byte order with 8-bit mandatory
/// text alignment per DFDL 1.0 §12.1.2.
pub static UTF_32_BE: Utf32Encoding = Utf32Encoding::BE;
/// Static singleton for UTF-32 Little-Endian (`UTF-32LE`) encoding.
///
/// Fixed 32-bit code-unit encoding in little-endian byte order with 8-bit mandatory
/// text alignment per DFDL 1.0 §12.1.2.
pub static UTF_32_LE: Utf32Encoding = Utf32Encoding::LE;

mod dispatch;
mod encoding_impl;
mod kind;
mod single_byte;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;

pub use dispatch::*;
pub use kind::EncodingKind;
