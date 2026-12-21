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
//! - Unsignaled fixed-unit Unicode names (`UTF-16`, `UTF16`, `UCS-2`,
//!   `UTF-32`, `UTF32`, `UCS-4`) default to big-endian in `EncodingKind::parse_name` per
//!   DFDL 1.0 §11.1, while `EncodingKind::parse_name_with_byte_order` applies the active
//!   `dfdl:byteOrder`.
//! - Bit-order-qualified encodings (`*Msbf`, `*Lsbf`, `Icao`,
//!   `Packed8BitReverse`) report an inherent `EncodingKind::required_bit_order` that takes
//!   precedence over schema `dfdl:bitOrder` per DFDL 1.0 §11.3 / §11.4.
//! - Sub-byte and packed encodings operate on 1-bit code units and 1-bit
//!   mandatory text alignment (`unit_bits() == 1`, `mandatory_alignment_bits() == 1`),
//!   whereas standard byte encodings use 8-bit mandatory alignment and UTF-16/UTF-32 use
//!   16/32-bit code units with 8-bit mandatory text alignment.
//! - All `#![forbid(unsafe_code)]` guarantees hold crate-wide, and fallible `encode_into`
//!   paths guard against allocation panics via `error::try_extend_from_slice`.
//!
//! # Normative References
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
//! - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
//! - [DFDL 1.0 §11.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570138)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
//! - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147)
//! - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)

// Enable `no_std` for embedded/Wasm targets while retaining `std` during tests or `std` feature builds.
#![cfg_attr(not(any(feature = "std", test)), no_std)]
// Crate-wide safety guarantee: no unsafe blocks or FFI calls anywhere in encoding codecs.
#![forbid(unsafe_code)]

// Pull in heap-allocated `String` and `Vec` from `alloc` for `#![no_std]` compatibility.
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use core::borrow::Borrow;
use core::str::FromStr;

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
pub use utf16::Utf16Encoding;
pub use utf32::Utf32Encoding;
pub use utf8::{utf8_lossy_with_offsets, Utf8Encoding};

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

/// Typed `Copy` representation of a DFDL character encoding (`dfdl:encoding`).
///
/// Enumerates all standard Unicode, single-byte, EBCDIC, sub-byte/packed, and
/// aviation/tactical DFI encodings supported by the engine without heap allocation.
/// Unrecognized encoding names are rejected at parse time via `EncodingError::UnknownEncoding`.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EncodingKind {
    /// UTF-8 variable-width encoding (`1..=4` bytes per character, 8-bit units and alignment).
    ///
    /// Default DFDL character encoding when `dfdl:encoding` defaults to `"UTF-8"`.
    Utf8,
    /// UTF-16 Big-Endian encoding (16-bit code units, 8-bit mandatory alignment).
    ///
    /// Also selected for unsignaled `UTF-16`/`UCS-2` when `dfdl:byteOrder` is `bigEndian`.
    Utf16Be,
    /// UTF-16 Little-Endian encoding (16-bit code units, 8-bit mandatory alignment).
    ///
    /// Also selected for unsignaled `UTF-16`/`UCS-2` when `dfdl:byteOrder` is `littleEndian`.
    Utf16Le,
    /// UTF-32 Big-Endian encoding (32-bit code units, 8-bit mandatory alignment).
    ///
    /// Also selected for unsignaled `UTF-32`/`UCS-4` when `dfdl:byteOrder` is `bigEndian`.
    Utf32Be,
    /// UTF-32 Little-Endian encoding (32-bit code units, 8-bit mandatory alignment).
    ///
    /// Also selected for unsignaled `UTF-32`/`UCS-4` when `dfdl:byteOrder` is `littleEndian`.
    Utf32Le,
    /// US-ASCII 7-bit character encoding stored in 8-bit units (`0x00..=0x7F` valid).
    ///
    /// High-bit bytes (`0x80..=0xFF`) are rejected under strict error policy.
    Ascii,
    /// ISO-8859-1 (Latin-1) 8-bit character encoding mapping `0x00..=0xFF` to `U+0000..=U+00FF`.
    ///
    /// Distinct from `Cp1252` in `0x80..=0x9F` (C1 controls vs printable glyphs).
    Iso8859_1,
    /// Windows-1252 (`0x80..=0x9F` printable codepage over Latin-1, with 5 undefined holes).
    ///
    /// Undefined bytes (`0x81`, `0x8D`, `0x8F`, `0x90`, `0x9D`) fail under strict error policy.
    Cp1252,
    /// ISO-8859-13 (Latin-7 / Baltic Rim) 8-bit character encoding.
    ///
    /// Maps all 256 byte values (`0x00..=0xFF`) with Baltic diacritics in `0xA0..=0xFF`.
    Iso8859_13,
    /// EBCDIC (IBM037 / CP037) 8-bit character encoding.
    ///
    /// Non-ASCII-superset single-byte encoding used in mainframe and financial formats.
    Ebcdic,
    /// 1-bit binary character encoding (`'0'` or `'1'`), inheriting schema `dfdl:bitOrder`.
    ///
    /// Uses 1-bit code units (`char_bits() == Some(1)`) and 1-bit mandatory text alignment.
    Bits,
    /// 1-bit binary character encoding (`'0'` or `'1'`), inherently MSB-first.
    ///
    /// Overrides schema `dfdl:bitOrder` with `MostSignificantBitFirst`.
    BitsMsbf,
    /// 1-bit binary character encoding (`'0'` or `'1'`), inherently LSB-first.
    ///
    /// Overrides schema `dfdl:bitOrder` with `LeastSignificantBitFirst`.
    BitsLsbf,
    /// 2-bit base-4 character encoding (`'0'..'3'`), inheriting schema `dfdl:bitOrder`.
    ///
    /// Uses 2-bit characters packed on 1-bit boundaries (`char_bits() == Some(2)`).
    Base4,
    /// 2-bit base-4 character encoding (`'0'..'3'`), inherently MSB-first.
    ///
    /// Overrides schema `dfdl:bitOrder` with `MostSignificantBitFirst`.
    Base4Msbf,
    /// 2-bit base-4 character encoding (`'0'..'3'`), inherently LSB-first.
    ///
    /// Overrides schema `dfdl:bitOrder` with `LeastSignificantBitFirst`.
    Base4Lsbf,
    /// 3-bit octal character encoding (`'0'..'7'`), inheriting schema `dfdl:bitOrder`.
    ///
    /// Uses 3-bit characters packed on 1-bit boundaries (`char_bits() == Some(3)`).
    Octal,
    /// 3-bit octal character encoding (`'0'..'7'`), inherently MSB-first.
    ///
    /// Overrides schema `dfdl:bitOrder` with `MostSignificantBitFirst`.
    OctalMsbf,
    /// 3-bit octal character encoding (`'0'..'7'`), inherently LSB-first.
    ///
    /// Overrides schema `dfdl:bitOrder` with `LeastSignificantBitFirst`.
    OctalLsbf,
    /// 4-bit hexadecimal character encoding (`'0'..'9'`, `'A'..'F'`), inheriting `dfdl:bitOrder`.
    ///
    /// Uses 4-bit nibbles packed on 1-bit boundaries (`char_bits() == Some(4)`).
    Hex,
    /// 4-bit hexadecimal character encoding (`'0'..'9'`, `'A'..'F'`), inherently MSB-first.
    ///
    /// Overrides schema `dfdl:bitOrder` with `MostSignificantBitFirst`.
    HexMsbf,
    /// 4-bit hexadecimal character encoding (`'0'..'9'`, `'A'..'F'`), inherently LSB-first.
    ///
    /// Overrides schema `dfdl:bitOrder` with `LeastSignificantBitFirst`.
    HexLsbf,
    /// 5-bit packed character encoding (`'0'..'7'`, `'A'..'Z'` excluding `'I'`/`'O'`), inheriting `dfdl:bitOrder`.
    ///
    /// Corresponds to `X-DFDL-5-BIT-PACKED` / `X-DFDL-5-BIT-DFI-769-DUI-002`.
    Packed5Bit,
    /// 5-bit packed character encoding, inherently MSB-first.
    ///
    /// Overrides schema `dfdl:bitOrder` with `MostSignificantBitFirst`.
    Packed5BitMsbf,
    /// 5-bit packed character encoding, inherently LSB-first.
    ///
    /// Overrides schema `dfdl:bitOrder` with `LeastSignificantBitFirst`.
    Packed5BitLsbf,
    /// 6-bit packed US-ASCII character encoding (`0x20..=0x5F` mapped to `0..64`), inheriting `dfdl:bitOrder`.
    ///
    /// Also aliased as `X-DFDL-6-BIT`; uses 1-bit mandatory text alignment.
    Packed6Bit,
    /// 6-bit packed US-ASCII character encoding, inherently MSB-first.
    ///
    /// Overrides schema `dfdl:bitOrder` with `MostSignificantBitFirst`.
    Packed6BitMsbf,
    /// 6-bit packed US-ASCII character encoding, inherently LSB-first.
    ///
    /// Overrides schema `dfdl:bitOrder` with `LeastSignificantBitFirst`.
    Packed6BitLsbf,
    /// 6-bit ICAO Annex 10 aircraft ID encoding, inherently MSB-first.
    ///
    /// Overrides schema `dfdl:bitOrder` with `MostSignificantBitFirst` and uses `32` as replacement code.
    Icao,
    /// 7-bit packed US-ASCII character encoding (`0..=127`), inheriting `dfdl:bitOrder`.
    ///
    /// Packs 7-bit ASCII code units across byte boundaries with 1-bit alignment.
    Packed7Bit,
    /// 8-bit packed character encoding (1-bit alignment), inheriting `dfdl:bitOrder`.
    ///
    /// Differs from `Iso8859_1` by using 1-bit code units and 1-bit mandatory alignment.
    Packed8Bit,
    /// 8-bit packed ISO-8859-1 character encoding, inherently MSB-first (1-bit alignment).
    ///
    /// Overrides schema `dfdl:bitOrder` with `MostSignificantBitFirst`.
    Packed8BitMsbf,
    /// 8-bit packed ISO-8859-1 character encoding, inherently LSB-first (1-bit alignment).
    ///
    /// Overrides schema `dfdl:bitOrder` with `LeastSignificantBitFirst`.
    Packed8BitLsbf,
    /// 8-bit packed reverse (bitwise inverted, `255 - code`) character encoding, inherently LSB-first.
    ///
    /// Corresponds to `X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE` and forces `LeastSignificantBitFirst`.
    Packed8BitReverse,
    /// DFI 746/747/336 aviation field character encoding parameterized by bit width and table.
    ///
    /// Inherits schema `dfdl:bitOrder` and uses 1-bit mandatory text alignment.
    DfiAlpha {
        /// Number of bits per character code unit (`3`, `4`, or `6`).
        bit_width: usize,
        /// Lookup table variant selecting the DFI character mapping.
        table: DfiTable,
    },
    /// DFI-264-DUI-001 tactical/aviation field character encoding.
    ///
    /// Inherits schema `dfdl:bitOrder` with 6-bit characters on 1-bit alignment.
    Dfi264Dui001 {
        /// Number of bits per character code unit (`6`).
        bit_width: usize,
    },
    /// DFI-1661-DUI-001 tactical/aviation field character encoding.
    ///
    /// Inherits schema `dfdl:bitOrder` with 5-bit characters on 1-bit alignment.
    Dfi1661Dui001 {
        /// Number of bits per character code unit (`5`).
        bit_width: usize,
    },
}

impl Default for EncodingKind {
    /// Returns `EncodingKind::Utf8`, the DFDL §7.4 default character encoding.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085)
    #[inline]
    fn default() -> Self {
        Self::Utf8
    }
}

impl EncodingKind {
    /// Parses a DFDL encoding name string strictly into a built-in `EncodingKind`.
    ///
    /// Trims surrounding ASCII/Unicode whitespace and matches IANA charset names,
    /// common aliases, and `X-DFDL-*` sub-byte/DFI identifiers case-insensitively.
    ///
    /// Unsignaled fixed-unit Unicode names (`UTF-16`, `UTF16`, `UCS-2`,
    /// `UTF-32`, `UTF32`, `UCS-4`) default to big-endian per DFDL 1.0 §11.1; use
    /// `Self::parse_name_with_byte_order` when `dfdl:byteOrder` may select little-endian.
    ///
    /// # Arguments
    /// * `encoding` - Raw `dfdl:encoding` string value from a schema or expression.
    ///
    /// # Returns
    /// The canonical `EncodingKind` matching `encoding`.
    ///
    /// # Errors
    /// Returns `EncodingError::UnknownEncoding` when `encoding` is empty or unrecognized.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    /// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
    pub fn parse_name(encoding: &str) -> EncodingResult<Self> {
        // Normalize leading/trailing whitespace before case-insensitive comparison.
        let enc = encoding.trim();
        // UTF-8 standard IANA and compact alias.
        if enc.eq_ignore_ascii_case("UTF-8") || enc.eq_ignore_ascii_case("UTF8") {
            return Ok(Self::Utf8);
        }
        // 7-bit US-ASCII and common schema aliases.
        if enc.eq_ignore_ascii_case("ASCII")
            || enc.eq_ignore_ascii_case("US-ASCII")
            || enc.eq_ignore_ascii_case("ASCII-7")
            || enc.eq_ignore_ascii_case("ASCII7")
        {
            return Ok(Self::Ascii);
        }
        // ISO-8859-1 / Latin-1 aliases (kept distinct from Windows-1252).
        if enc.eq_ignore_ascii_case("ISO-8859-1")
            || enc.eq_ignore_ascii_case("ISO8859-1")
            || enc.eq_ignore_ascii_case("ISO-8859_1")
            || enc.eq_ignore_ascii_case("LATIN1")
            || enc.eq_ignore_ascii_case("LATIN-1")
        {
            return Ok(Self::Iso8859_1);
        }
        // Windows-1252 (CP1252) codepage.
        if enc.eq_ignore_ascii_case("CP1252") || enc.eq_ignore_ascii_case("WINDOWS-1252") {
            return Ok(Self::Cp1252);
        }
        // ISO-8859-13 / Latin-7 (Baltic Rim) aliases.
        if enc.eq_ignore_ascii_case("ISO-8859-13")
            || enc.eq_ignore_ascii_case("LATIN7")
            || enc.eq_ignore_ascii_case("LATIN-7")
        {
            return Ok(Self::Iso8859_13);
        }
        // UTF-16BE and unsignaled UTF-16/UCS-2 (defaulting to BE per DFDL §11.1).
        if enc.eq_ignore_ascii_case("UTF-16")
            || enc.eq_ignore_ascii_case("UTF16")
            || enc.eq_ignore_ascii_case("UTF-16BE")
            || enc.eq_ignore_ascii_case("UTF16BE")
            || enc.eq_ignore_ascii_case("UCS-2")
            || enc.eq_ignore_ascii_case("UCS-2BE")
        {
            return Ok(Self::Utf16Be);
        }
        // Explicitly signaled UTF-16 / UCS-2 little-endian names.
        if enc.eq_ignore_ascii_case("UTF-16LE")
            || enc.eq_ignore_ascii_case("UTF16LE")
            || enc.eq_ignore_ascii_case("UCS-2LE")
        {
            return Ok(Self::Utf16Le);
        }
        // UTF-32BE and unsignaled UTF-32/UCS-4 (defaulting to BE per DFDL §11.1).
        if enc.eq_ignore_ascii_case("UTF-32")
            || enc.eq_ignore_ascii_case("UTF32")
            || enc.eq_ignore_ascii_case("UTF-32BE")
            || enc.eq_ignore_ascii_case("UTF32BE")
            || enc.eq_ignore_ascii_case("UCS-4")
            || enc.eq_ignore_ascii_case("UCS-4BE")
        {
            return Ok(Self::Utf32Be);
        }
        // Explicitly signaled UTF-32 / UCS-4 little-endian names.
        if enc.eq_ignore_ascii_case("UTF-32LE")
            || enc.eq_ignore_ascii_case("UTF32LE")
            || enc.eq_ignore_ascii_case("UCS-4LE")
        {
            return Ok(Self::Utf32Le);
        }
        // IBM037 / CP037 EBCDIC and its regional IANA aliases (US, CA, WT, NL).
        if enc.eq_ignore_ascii_case("IBM037")
            || enc.eq_ignore_ascii_case("IBM-037")
            || enc.eq_ignore_ascii_case("CP037")
            || enc.eq_ignore_ascii_case("EBCDIC")
            || enc.eq_ignore_ascii_case("EBCDIC-CP-US")
            || enc.eq_ignore_ascii_case("EBCDIC-CP-CA")
            || enc.eq_ignore_ascii_case("EBCDIC-CP-WT")
            || enc.eq_ignore_ascii_case("EBCDIC-CP-NL")
        {
            return Ok(Self::Ebcdic);
        }
        // 8-bit packed reverse (bitwise-inverted) LSB-first ISO-8859-1.
        if enc.eq_ignore_ascii_case("X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE")
            || enc.eq_ignore_ascii_case("X-DFDL-ISO-88591-8-BIT-PACKED-LSB-FIRST-REVERSE")
        {
            return Ok(Self::Packed8BitReverse);
        }
        // 8-bit packed ISO-8859-1 with explicit MSB-first bit order.
        if enc.eq_ignore_ascii_case("X-DFDL-ISO-88591-8-BIT-PACKED-MSB-FIRST")
            || enc.eq_ignore_ascii_case("X-DFDL-ISO-8859-1-8-BIT-PACKED-MSB-FIRST")
        {
            return Ok(Self::Packed8BitMsbf);
        }
        // 8-bit packed ISO-8859-1 with explicit LSB-first bit order.
        if enc.eq_ignore_ascii_case("X-DFDL-ISO-88591-8-BIT-PACKED-LSB-FIRST")
            || enc.eq_ignore_ascii_case("X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST")
        {
            return Ok(Self::Packed8BitLsbf);
        }
        // Unqualified 8-bit packed encoding (inherits `dfdl:bitOrder`).
        if enc.eq_ignore_ascii_case("X-DFDL-8-BIT-PACKED") {
            return Ok(Self::Packed8Bit);
        }
        // 7-bit US-ASCII packed encoding (accepts trailing-dot Daffodil schema typo alias).
        if enc.eq_ignore_ascii_case("X-DFDL-US-ASCII-7-BIT-PACKED")
            || enc.eq_ignore_ascii_case("X-DFDL-US-ASCII-7-BIT-PACKED.")
        {
            return Ok(Self::Packed7Bit);
        }
        // 6-bit US-ASCII packed encodings: MSB-first, LSB-first, and unqualified.
        if enc.eq_ignore_ascii_case("X-DFDL-US-ASCII-6-BIT-PACKED-MSB-FIRST") {
            return Ok(Self::Packed6BitMsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-US-ASCII-6-BIT-PACKED-LSB-FIRST") {
            return Ok(Self::Packed6BitLsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-US-ASCII-6-BIT-PACKED")
            || enc.eq_ignore_ascii_case("X-DFDL-6-BIT")
        {
            return Ok(Self::Packed6Bit);
        }
        // 6-bit ICAO Annex 10 aircraft identifier encoding (inherently MSBF).
        if enc.eq_ignore_ascii_case("X-DFDL-ICAO-6-BIT")
            || enc.eq_ignore_ascii_case("X-DFDL-ICAO-6BIT")
            || enc.eq_ignore_ascii_case("X-DFDL-6-BIT-ICAO-AIRCRAFT-ID")
        {
            return Ok(Self::Icao);
        }
        // 5-bit packed encodings: MSB-first, LSB-first, and DFI-769-DUI-002 alias.
        if enc.eq_ignore_ascii_case("X-DFDL-5-BIT-PACKED-MSBF") {
            return Ok(Self::Packed5BitMsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-5-BIT-PACKED-LSBF") {
            return Ok(Self::Packed5BitLsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-5-BIT-PACKED")
            || enc.eq_ignore_ascii_case("X-DFDL-5-BIT-DFI-769-DUI-002")
        {
            return Ok(Self::Packed5Bit);
        }
        // 4-bit hexadecimal sub-byte encodings: MSBF, LSBF, and unqualified.
        if enc.eq_ignore_ascii_case("X-DFDL-HEX-MSBF") {
            return Ok(Self::HexMsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-HEX-LSBF") {
            return Ok(Self::HexLsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-HEX") {
            return Ok(Self::Hex);
        }
        // 3-bit octal sub-byte encodings: MSBF, LSBF, and unqualified.
        if enc.eq_ignore_ascii_case("X-DFDL-OCTAL-MSBF") {
            return Ok(Self::OctalMsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-OCTAL-LSBF") {
            return Ok(Self::OctalLsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-OCTAL") {
            return Ok(Self::Octal);
        }
        // 2-bit base-4 sub-byte encodings: MSBF, LSBF, and unqualified.
        if enc.eq_ignore_ascii_case("X-DFDL-BASE4-MSBF") {
            return Ok(Self::Base4Msbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BASE4-LSBF") {
            return Ok(Self::Base4Lsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BASE4") {
            return Ok(Self::Base4);
        }
        // 1-bit binary sub-byte encodings: MSBF, LSBF, and unqualified.
        if enc.eq_ignore_ascii_case("X-DFDL-BITS-MSBF") {
            return Ok(Self::BitsMsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BITS-LSBF") {
            return Ok(Self::BitsLsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BITS") {
            return Ok(Self::Bits);
        }
        // Aviation/tactical DFI table-driven encodings (DFI 336, 746, 747).
        if enc.eq_ignore_ascii_case("X-DFDL-3-BIT-DFI-336-DUI-001") {
            // 3-bit DFI-336-DUI-001 uses its dedicated 8-entry lookup table.
            return Ok(Self::DfiAlpha {
                bit_width: 3,
                table: DfiTable::Dfi336Dui001,
            });
        }
        if enc.eq_ignore_ascii_case("X-DFDL-3-BIT-DFI-746-DUI-002") {
            // 3-bit DFI-746-DUI-002 indexes the low 8 entries of `DfiTable::Alpha`.
            return Ok(Self::DfiAlpha {
                bit_width: 3,
                table: DfiTable::Alpha,
            });
        }
        if enc.eq_ignore_ascii_case("X-DFDL-4-BIT-DFI-746-DUI-002") {
            // 4-bit DFI-746-DUI-002 uses the specialized 16-entry nibble table.
            return Ok(Self::DfiAlpha {
                bit_width: 4,
                table: DfiTable::Dfi746Bit4,
            });
        }
        if enc.eq_ignore_ascii_case("X-DFDL-6-BIT-DFI-746") {
            // 6-bit DFI-746 spans the full 64-entry `DfiTable::Alpha` repertoire.
            return Ok(Self::DfiAlpha {
                bit_width: 6,
                table: DfiTable::Alpha,
            });
        }
        if enc.eq_ignore_ascii_case("X-DFDL-3-BIT-DFI-747-DUI-001") {
            // 3-bit DFI-747-DUI-001 maps aviation status/category codes.
            return Ok(Self::DfiAlpha {
                bit_width: 3,
                table: DfiTable::Dfi747Dui001,
            });
        }
        // Tactical 6-bit DFI-264-DUI-001 (including `.2` alias) and 5-bit DFI-1661-DUI-001.
        if enc.eq_ignore_ascii_case("X-DFDL-6-BIT-DFI-264-DUI-001")
            || enc.eq_ignore_ascii_case("X-DFDL-6-BIT-DFI-264.2")
        {
            // 6-bit tactical DFI-264 character set.
            return Ok(Self::Dfi264Dui001 { bit_width: 6 });
        }
        if enc.eq_ignore_ascii_case("X-DFDL-5-BIT-DFI-1661-DUI-001") {
            // 5-bit tactical DFI-1661 character set.
            return Ok(Self::Dfi1661Dui001 { bit_width: 5 });
        }
        // Reject unrecognized or empty names rather than silently defaulting.
        Err(EncodingError::UnknownEncoding(String::from(enc)))
    }

    /// Returns `16` or `32` if `name` is an unsignaled fixed-unit UTF/UCS encoding whose
    /// endianness depends on `dfdl:byteOrder`, or `0` otherwise.
    ///
    /// # Arguments
    /// * `name` - Encoding name string (leading/trailing whitespace is trimmed).
    ///
    /// # Returns
    /// - `16` for `UTF-16`, `UTF16`, and `UCS-2` (case-insensitive).
    /// - `32` for `UTF-32`, `UTF32`, and `UCS-4` (case-insensitive).
    /// - `0` for endian-signaled encodings (`UTF-16BE`, `UTF-16LE`, etc.) and all other names.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    #[must_use]
    pub fn unsignaled_utf_bits(name: &str) -> u8 {
        // Trim surrounding whitespace to match `parse_name` normalization.
        let enc = name.trim();
        if enc.eq_ignore_ascii_case("UTF-16")
            || enc.eq_ignore_ascii_case("UTF16")
            || enc.eq_ignore_ascii_case("UCS-2")
        {
            // 16-bit code units without explicit BE/LE suffix.
            16
        } else if enc.eq_ignore_ascii_case("UTF-32")
            || enc.eq_ignore_ascii_case("UTF32")
            || enc.eq_ignore_ascii_case("UCS-4")
        {
            // 32-bit code units without explicit BE/LE suffix.
            32
        } else {
            // Explicitly signaled or non-UTF/UCS encoding name.
            0
        }
    }

    /// Attempts to parse an encoding name into a known `EncodingKind`, returning
    /// `None` if the name is empty or unrecognized.
    ///
    /// # Arguments
    /// * `encoding` - Raw `dfdl:encoding` string value.
    ///
    /// # Returns
    /// `Some(kind)` on a recognized encoding name, or `None` otherwise.
    #[inline]
    #[must_use]
    pub fn try_parse_name(encoding: &str) -> Option<Self> {
        Self::parse_name(encoding).ok()
    }

    /// Parses a DFDL encoding name and applies `byte_order` when endianness is unspecified
    /// (`UTF-16`, `UCS-2`, `UTF-32`, `UCS-4`) per DFDL §11.1.
    ///
    /// Explicitly endian-qualified names (`UTF-16BE`, `UTF-16LE`, `UTF-32BE`, `UTF-32LE`,
    /// `UCS-2BE`, `UCS-2LE`, `UCS-4BE`, `UCS-4LE`) ignore `byte_order` and honor their suffix.
    ///
    /// # Arguments
    /// * `name` - Raw `dfdl:encoding` string value.
    /// * `byte_order` - Active `dfdl:byteOrder` in scope at the schema component.
    ///
    /// # Returns
    /// The resolved `EncodingKind` incorporating `byte_order` for unsignaled UTF/UCS names.
    ///
    /// # Errors
    /// Returns `EncodingError::UnknownEncoding` when `name` is empty or unrecognized.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    pub fn parse_name_with_byte_order(
        name: &str,
        byte_order: EncodingByteOrder,
    ) -> EncodingResult<Self> {
        // Trim whitespace once and check whether `dfdl:byteOrder` selects little-endian.
        let enc = name.trim();
        let is_le = byte_order == EncodingByteOrder::LittleEndian;
        // Resolve unsignaled UTF-16/UCS-2 or UTF-32/UCS-4 before falling back to `parse_name`.
        match Self::unsignaled_utf_bits(enc) {
            16 => return Ok(if is_le { Self::Utf16Le } else { Self::Utf16Be }),
            32 => return Ok(if is_le { Self::Utf32Le } else { Self::Utf32Be }),
            _ => {}
        }
        // All other names either carry an explicit endianness or are endian-independent.
        Self::parse_name(enc)
    }

    /// Returns the primary canonical IANA or `X-DFDL-*` identifier string.
    ///
    /// # Returns
    /// A static string slice identifying the encoding variant (for example, `"UTF-8"`,
    /// `"windows-1252"`, `"IBM037"`, or `"X-DFDL-BITS"`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    /// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            // Standard IANA byte-aligned and multi-byte encodings.
            Self::Utf8 => "UTF-8",
            Self::Utf16Be => "UTF-16BE",
            Self::Utf16Le => "UTF-16LE",
            Self::Utf32Be => "UTF-32BE",
            Self::Utf32Le => "UTF-32LE",
            Self::Ascii => "US-ASCII",
            Self::Iso8859_1 => "ISO-8859-1",
            Self::Cp1252 => "windows-1252",
            Self::Iso8859_13 => "ISO-8859-13",
            Self::Ebcdic => "IBM037",
            // Sub-byte radix encodings (`X-DFDL-BITS`, `BASE4`, `OCTAL`, `HEX`).
            Self::Bits => "X-DFDL-BITS",
            Self::BitsMsbf => "X-DFDL-BITS-MSBF",
            Self::BitsLsbf => "X-DFDL-BITS-LSBF",
            Self::Base4 => "X-DFDL-BASE4",
            Self::Base4Msbf => "X-DFDL-BASE4-MSBF",
            Self::Base4Lsbf => "X-DFDL-BASE4-LSBF",
            Self::Octal => "X-DFDL-OCTAL",
            Self::OctalMsbf => "X-DFDL-OCTAL-MSBF",
            Self::OctalLsbf => "X-DFDL-OCTAL-LSBF",
            Self::Hex => "X-DFDL-HEX",
            Self::HexMsbf => "X-DFDL-HEX-MSBF",
            Self::HexLsbf => "X-DFDL-HEX-LSBF",
            // Packed 5/6/7/8-bit and ICAO encodings.
            Self::Packed5Bit => "X-DFDL-5-BIT-PACKED",
            Self::Packed5BitMsbf => "X-DFDL-5-BIT-PACKED-MSBF",
            Self::Packed5BitLsbf => "X-DFDL-5-BIT-PACKED-LSBF",
            Self::Packed6Bit => "X-DFDL-US-ASCII-6-BIT-PACKED",
            Self::Packed6BitMsbf => "X-DFDL-US-ASCII-6-BIT-PACKED-MSB-FIRST",
            Self::Packed6BitLsbf => "X-DFDL-US-ASCII-6-BIT-PACKED-LSB-FIRST",
            Self::Icao => "X-DFDL-ICAO-6-BIT",
            Self::Packed7Bit => "X-DFDL-US-ASCII-7-BIT-PACKED",
            Self::Packed8Bit => "X-DFDL-8-BIT-PACKED",
            Self::Packed8BitMsbf => "X-DFDL-ISO-8859-1-8-BIT-PACKED-MSB-FIRST",
            Self::Packed8BitLsbf => "X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST",
            Self::Packed8BitReverse => "X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE",
            // Parameterized aviation/tactical DFI table identifiers.
            Self::DfiAlpha { table, .. } => match table {
                DfiTable::Alpha => "X-DFDL-6-BIT-DFI-746",
                DfiTable::Dfi746Bit4 => "X-DFDL-4-BIT-DFI-746-DUI-002",
                DfiTable::Dfi747Dui001 => "X-DFDL-3-BIT-DFI-747-DUI-001",
                DfiTable::Dfi336Dui001 => "X-DFDL-3-BIT-DFI-336-DUI-001",
            },
            Self::Dfi264Dui001 { .. } => "X-DFDL-6-BIT-DFI-264-DUI-001",
            Self::Dfi1661Dui001 { .. } => "X-DFDL-5-BIT-DFI-1661-DUI-001",
        }
    }

    /// Returns `true` if this encoding is UTF-8.
    ///
    /// Used by fast-path scanners and writers that operate directly on validated UTF-8 slices.
    ///
    /// # Returns
    /// `true` solely for `EncodingKind::Utf8`, and `false` for all other variants.
    #[inline]
    #[must_use]
    pub const fn is_utf8(self) -> bool {
        matches!(self, Self::Utf8)
    }

    /// Returns `true` when 7-bit ASCII characters (`0x00..=0x7F`) encode identically as single
    /// 8-bit octets matching Rust UTF-8 string bytes.
    ///
    /// Allows `encode_into` and delimiter matchers to take a zero-conversion fast path for
    /// purely ASCII payloads without scanning or transcoding.
    ///
    /// # Returns
    /// `true` for `Utf8`, `Ascii`, `Iso8859_1`, `Cp1252`, and `Iso8859_13`; `false` for
    /// EBCDIC, UTF-16, UTF-32, and sub-byte/packed encodings.
    #[inline]
    #[must_use]
    pub const fn is_ascii_superset(self) -> bool {
        matches!(
            self,
            Self::Utf8 | Self::Ascii | Self::Iso8859_1 | Self::Cp1252 | Self::Iso8859_13
        )
    }

    /// Returns `true` when this encoding is EBCDIC (`IBM037`).
    ///
    /// # Returns
    /// `true` solely for `EncodingKind::Ebcdic`.
    #[inline]
    #[must_use]
    pub const fn is_ebcdic(self) -> bool {
        matches!(self, Self::Ebcdic)
    }

    /// Returns the fixed byte width per character code unit (`1`, `2`, or `4`) for byte-oriented
    /// encodings, or `None` for bit-packed/sub-byte encodings (`unit_bits() == 1`).
    ///
    /// Used when slicing fixed-unit buffers or computing byte-aligned code-unit strides.
    ///
    /// # Returns
    /// `Some(1)` for 8-bit encodings, `Some(2)` for UTF-16, `Some(4)` for UTF-32, or `None`
    /// for 1-bit-unit sub-byte/packed encodings.
    #[inline]
    #[must_use]
    pub const fn code_unit_bytes(self) -> Option<usize> {
        match self.unit_bits() {
            8 => Some(1),
            16 => Some(2),
            32 => Some(4),
            _ => None,
        }
    }

    /// Returns `true` when two canonical encodings belong to the same wire compatibility class.
    ///
    /// Preserves strict distinction between `Iso8859_1` and `Cp1252` (which differ in `0x80..=0x9F`)
    /// as well as between unqualified, MSBF-qualified, and LSBF-qualified sub-byte encodings.
    ///
    /// # Arguments
    /// * `other` - Second encoding kind to compare against `self`.
    ///
    /// # Returns
    /// `true` when both variants share identical wire encoding, bit-order, and code-table rules.
    #[inline]
    #[must_use]
    pub const fn is_compatible_with(self, other: Self) -> bool {
        match (self, other) {
            // Exact identity across standard and sub-byte encoding variants.
            (Self::Utf8, Self::Utf8)
            | (Self::Utf16Be, Self::Utf16Be)
            | (Self::Utf16Le, Self::Utf16Le)
            | (Self::Utf32Be, Self::Utf32Be)
            | (Self::Utf32Le, Self::Utf32Le)
            | (Self::Ascii, Self::Ascii)
            | (Self::Iso8859_1, Self::Iso8859_1)
            | (Self::Cp1252, Self::Cp1252)
            | (Self::Iso8859_13, Self::Iso8859_13)
            | (Self::Ebcdic, Self::Ebcdic)
            | (Self::Bits, Self::Bits)
            | (Self::BitsMsbf, Self::BitsMsbf)
            | (Self::BitsLsbf, Self::BitsLsbf)
            | (Self::Base4, Self::Base4)
            | (Self::Base4Msbf, Self::Base4Msbf)
            | (Self::Base4Lsbf, Self::Base4Lsbf)
            | (Self::Octal, Self::Octal)
            | (Self::OctalMsbf, Self::OctalMsbf)
            | (Self::OctalLsbf, Self::OctalLsbf)
            | (Self::Hex, Self::Hex)
            | (Self::HexMsbf, Self::HexMsbf)
            | (Self::HexLsbf, Self::HexLsbf)
            | (Self::Packed5Bit, Self::Packed5Bit)
            | (Self::Packed5BitMsbf, Self::Packed5BitMsbf)
            | (Self::Packed5BitLsbf, Self::Packed5BitLsbf)
            | (Self::Packed6Bit, Self::Packed6Bit)
            | (Self::Packed6BitMsbf, Self::Packed6BitMsbf)
            | (Self::Packed6BitLsbf, Self::Packed6BitLsbf)
            | (Self::Icao, Self::Icao)
            | (Self::Packed7Bit, Self::Packed7Bit)
            | (Self::Packed8Bit, Self::Packed8Bit)
            | (Self::Packed8BitMsbf, Self::Packed8BitMsbf)
            | (Self::Packed8BitLsbf, Self::Packed8BitLsbf)
            | (Self::Packed8BitReverse, Self::Packed8BitReverse) => true,
            // Parameterized `DfiAlpha` must match both bit width and DFI lookup table.
            (
                Self::DfiAlpha {
                    bit_width: bw1,
                    table: t1,
                },
                Self::DfiAlpha {
                    bit_width: bw2,
                    table: t2,
                },
            ) => bw1 == bw2 && matches!(
                (t1, t2),
                (DfiTable::Alpha, DfiTable::Alpha)
                    | (DfiTable::Dfi746Bit4, DfiTable::Dfi746Bit4)
                    | (DfiTable::Dfi747Dui001, DfiTable::Dfi747Dui001)
                    | (DfiTable::Dfi336Dui001, DfiTable::Dfi336Dui001)
            ),
            // Parameterized `Dfi264Dui001` and `Dfi1661Dui001` must match bit width.
            (
                Self::Dfi264Dui001 { bit_width: bw1 },
                Self::Dfi264Dui001 { bit_width: bw2 },
            )
            | (
                Self::Dfi1661Dui001 { bit_width: bw1 },
                Self::Dfi1661Dui001 { bit_width: bw2 },
            ) => bw1 == bw2,
            // Distinct codepages, byte orders, or bit orders are incompatible.
            _ => false,
        }
    }

    /// Returns the inherent bit order required by this encoding, if any (`DFDL §11.3` / `§11.4`).
    ///
    /// When `Some(order)` is returned, it overrides the schema's `dfdl:bitOrder` property
    /// for bit extraction and packing of characters in this encoding.
    ///
    /// # Returns
    /// `Some(EncodingBitOrder)` for `*Msbf`, `*Lsbf`, `Icao`, and `Packed8BitReverse`;
    /// `None` when the encoding inherits `dfdl:bitOrder` from the surrounding schema scope.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    #[inline]
    #[must_use]
    pub const fn required_bit_order(&self) -> Option<EncodingBitOrder> {
        match self {
            // Encodings mandated to extract/pack MSB-first regardless of `dfdl:bitOrder`.
            Self::Icao
            | Self::Packed6BitMsbf
            | Self::BitsMsbf
            | Self::Base4Msbf
            | Self::OctalMsbf
            | Self::HexMsbf
            | Self::Packed5BitMsbf
            | Self::Packed8BitMsbf => Some(EncodingBitOrder::MostSignificantBitFirst),
            // Encodings mandated to extract/pack LSB-first regardless of `dfdl:bitOrder`.
            Self::BitsLsbf
            | Self::Base4Lsbf
            | Self::OctalLsbf
            | Self::HexLsbf
            | Self::Packed5BitLsbf
            | Self::Packed6BitLsbf
            | Self::Packed8BitLsbf
            | Self::Packed8BitReverse => Some(EncodingBitOrder::LeastSignificantBitFirst),
            // Byte-aligned and unqualified sub-byte encodings inherit `dfdl:bitOrder`.
            _ => None,
        }
    }

    /// Returns `true` if this encoding is inherently MSB-first regardless of `dfdl:bitOrder`.
    ///
    /// # Returns
    /// `true` iff `required_bit_order()` returns `Some(EncodingBitOrder::MostSignificantBitFirst)`.
    #[inline]
    #[must_use]
    pub const fn is_inherently_msbf(&self) -> bool {
        matches!(
            self.required_bit_order(),
            Some(EncodingBitOrder::MostSignificantBitFirst)
        )
    }

    /// Returns the fixed character width in bits for sub-byte/packed encodings,
    /// or `None` for standard byte/multi-byte encodings.
    ///
    /// Note that `Packed8Bit*` variants return `Some(8)` because they use 1-bit mandatory
    /// alignment rather than 8-bit byte alignment.
    ///
    /// # Returns
    /// `Some(width)` in `1..=8` for sub-byte/packed encodings, or `None` for byte-aligned
    /// and multi-byte Unicode encodings.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    /// - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)
    #[inline]
    #[must_use]
    pub const fn char_bits(&self) -> Option<usize> {
        match self {
            // 1-bit through 6-bit radix and packed alphanumeric encodings.
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => Some(1),
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => Some(2),
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => Some(3),
            Self::Hex | Self::HexMsbf | Self::HexLsbf => Some(4),
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => Some(5),
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf | Self::Icao => Some(6),
            // DFI encodings carry their configured bit width in the variant payload.
            Self::DfiAlpha { bit_width, .. }
            | Self::Dfi264Dui001 { bit_width }
            | Self::Dfi1661Dui001 { bit_width } => Some(*bit_width),
            // 7-bit packed ASCII and 8-bit bit-aligned ISO-8859-1 variants.
            Self::Packed7Bit => Some(7),
            Self::Packed8Bit
            | Self::Packed8BitMsbf
            | Self::Packed8BitLsbf
            | Self::Packed8BitReverse => Some(8),
            // Byte-aligned and multi-byte Unicode encodings do not use sub-byte bit packing.
            _ => None,
        }
    }

    /// Returns the encoding code-unit size in bits (`1`, `8`, `16`, or `32`).
    ///
    /// Used for `dfdl:lengthUnits="characters"` arithmetic on fixed-unit encodings and for
    /// determining whether byte-order swapping applies to multi-byte code units.
    ///
    /// # Returns
    /// - `1` for all sub-byte and bit-packed encodings (`char_bits().is_some()`).
    /// - `8` for UTF-8, US-ASCII, ISO-8859-1, CP1252, ISO-8859-13, and EBCDIC.
    /// - `16` for UTF-16BE / UTF-16LE.
    /// - `32` for UTF-32BE / UTF-32LE.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
    #[inline]
    #[must_use]
    pub const fn unit_bits(&self) -> usize {
        match self {
            // Fixed 16-bit and 32-bit Unicode code units.
            Self::Utf16Be | Self::Utf16Le => 16,
            Self::Utf32Be | Self::Utf32Le => 32,
            // Bit-packed encodings advance on 1-bit stream units.
            Self::Bits
            | Self::BitsMsbf
            | Self::BitsLsbf
            | Self::Base4
            | Self::Base4Msbf
            | Self::Base4Lsbf
            | Self::Octal
            | Self::OctalMsbf
            | Self::OctalLsbf
            | Self::Hex
            | Self::HexMsbf
            | Self::HexLsbf
            | Self::Packed5Bit
            | Self::Packed5BitMsbf
            | Self::Packed5BitLsbf
            | Self::Packed6Bit
            | Self::Packed6BitMsbf
            | Self::Packed6BitLsbf
            | Self::Icao
            | Self::Packed7Bit
            | Self::Packed8Bit
            | Self::Packed8BitMsbf
            | Self::Packed8BitLsbf
            | Self::Packed8BitReverse
            | Self::DfiAlpha { .. }
            | Self::Dfi264Dui001 { .. }
            | Self::Dfi1661Dui001 { .. } => 1,
            // Standard byte-oriented encodings operate on 8-bit octets.
            Self::Utf8 | Self::Ascii | Self::Iso8859_1 | Self::Cp1252 | Self::Iso8859_13 | Self::Ebcdic => 8,
        }
    }

    /// Character width in bits for fixed-unit and sub-byte character calculations.
    ///
    /// Returns `char_bits()` when the encoding is sub-byte/packed (`1..=8` bits per char)
    /// and falls back to `unit_bits()` (`8`, `16`, or `32`) for byte/multi-byte encodings.
    ///
    /// # Returns
    /// Bit width of one character/code unit for `dfdl:lengthUnits="characters"` sizing.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
    #[inline]
    #[must_use]
    pub const fn char_width_bits(&self) -> usize {
        match self.char_bits() {
            Some(cb) => cb,
            None => self.unit_bits(),
        }
    }

    /// Returns the Mandatory Text Alignment (MTA) in bits for this encoding.
    ///
    /// Per DFDL 1.0 §12.1.2, byte-oriented and multi-byte encodings (including UTF-16 and
    /// UTF-32) require 8-bit alignment, whereas bit-packed/sub-byte encodings require 1-bit
    /// alignment.
    ///
    /// # Returns
    /// `1` for sub-byte/packed encodings, or `8` for all byte-oriented encodings.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147)
    #[inline]
    #[must_use]
    pub const fn mandatory_alignment_bits(&self) -> usize {
        match self {
            // Sub-byte and packed encodings align to any bit boundary (MTA = 1 bit).
            Self::Bits
            | Self::BitsMsbf
            | Self::BitsLsbf
            | Self::Base4
            | Self::Base4Msbf
            | Self::Base4Lsbf
            | Self::Octal
            | Self::OctalMsbf
            | Self::OctalLsbf
            | Self::Hex
            | Self::HexMsbf
            | Self::HexLsbf
            | Self::Packed5Bit
            | Self::Packed5BitMsbf
            | Self::Packed5BitLsbf
            | Self::Packed6Bit
            | Self::Packed6BitMsbf
            | Self::Packed6BitLsbf
            | Self::Icao
            | Self::Packed7Bit
            | Self::Packed8Bit
            | Self::Packed8BitMsbf
            | Self::Packed8BitLsbf
            | Self::Packed8BitReverse
            | Self::DfiAlpha { .. }
            | Self::Dfi264Dui001 { .. }
            | Self::Dfi1661Dui001 { .. } => 1,
            // Standard byte, UTF-16, and UTF-32 encodings require 8-bit octet alignment.
            Self::Utf8
            | Self::Utf16Be
            | Self::Utf16Le
            | Self::Utf32Be
            | Self::Utf32Le
            | Self::Ascii
            | Self::Iso8859_1
            | Self::Cp1252
            | Self::Iso8859_13
            | Self::Ebcdic => 8,
        }
    }

    /// Returns whether characters in this encoding can occupy varying bit/byte widths.
    ///
    /// Note that UTF-16 surrogate pairs are treated as two 16-bit code units under DFDL
    /// `lengthUnits="characters"` unless surrogate-aware character counting is active, so
    /// only UTF-8 reports `true` here.
    ///
    /// # Returns
    /// `true` solely for `EncodingKind::Utf8`, and `false` for fixed-unit encodings.
    #[inline]
    #[must_use]
    pub const fn is_variable_width(&self) -> bool {
        matches!(self, Self::Utf8)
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

    /// Peeks the first Unicode `char` from a byte-aligned `slice` with zero heap allocation.
    ///
    /// Returns `Ok(None)` when `slice` is empty. When `error_policy_error` is `true`,
    /// malformed leading code units return `EncodingError::MalformedInput`; otherwise
    /// replacement mode substitutes `'\u{FFFD}'`.
    ///
    /// # Arguments
    /// * `slice` - Byte-aligned raw input buffer positioned at the character to inspect.
    /// * `error_policy_error` - `true` for `dfdl:encodingErrorPolicy="error"`, `false` for `"replace"`.
    ///
    /// # Returns
    /// - `Ok(None)` if `slice` is empty.
    /// - `Ok(Some(ch))` for a valid leading character (or `'\u{FFFD}'` in `"replace"` mode).
    ///
    /// # Errors
    /// Returns `EncodingError::MalformedInput` under strict `error_policy_error` if the
    /// leading code-unit sequence is invalid, unmapped (in CP1252 or sub-byte tables),
    /// an unpaired UTF-16 surrogate, or truncated mid-character.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    pub fn peek_one_char(self, slice: &[u8], error_policy_error: bool) -> EncodingResult<Option<char>> {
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
                // ASCII fast path avoids full slice UTF-8 validation.
                if b0 < 0x80 {
                    return Ok(Some(char::from(b0)));
                }
                // Validate only up to the first valid UTF-8 character even if trailing bytes are invalid.
                match core::str::from_utf8(slice) {
                    Ok(s) => Ok(s.chars().next()),
                    Err(e) if e.valid_up_to() > 0 => Ok(slice
                        .get(..e.valid_up_to())
                        .and_then(|v| core::str::from_utf8(v).ok())
                        .and_then(|s| s.chars().next())),
                    Err(_) => replace_or_err(),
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
                // Lone trailing low surrogate (`0xDC00..=0xDFFF`) is always malformed.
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
                let (Some(&b1), Some(&b2), Some(&b3)) = (slice.get(1), slice.get(2), slice.get(3)) else {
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
                // Sub-byte/packed fallback treats `b0` as an already-unpacked code word.
                if let Some(code_ch) = self.decode_sub_byte_char_strict(u64::from(b0)) {
                    Ok(Some(code_ch))
                } else {
                    replace_or_err()
                }
            }
        }
    }

    /// Encodes `text` directly into `out`, using fallible `try_reserve` and zero intermediate allocation
    /// for UTF-8 or ASCII payloads in ASCII-superset encodings.
    ///
    /// # Arguments
    /// * `text` - UTF-8 source string slice to encode.
    /// * `out` - Destination byte buffer appended to in place.
    ///
    /// # Returns
    /// `Ok(())` once all encoded bytes have been appended to `out`.
    ///
    /// # Errors
    /// Returns `EncodingError::AllocationFailed` if `out` cannot reserve the required bytes.
    pub fn encode_into(self, text: &str, out: &mut Vec<u8>) -> EncodingResult<()> {
        // Zero-copy fast path when UTF-8 bytes are already valid in the target encoding.
        if self.is_utf8() || (text.is_ascii() && self.is_ascii_superset()) {
            return error::try_extend_from_slice(out, text.as_bytes());
        }
        // General path transcodes via `Encoding::encode_text_string` and reserves fallibly.
        let encoded = self.encode_text_string(text);
        error::try_extend_from_slice(out, &encoded)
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
    #[inline]
    #[must_use]
    pub fn encode_text_string(&self, s: &str) -> Vec<u8> {
        Encoding::encode_text_string(self, s)
    }
}

impl AsRef<str> for EncodingKind {
    /// Borrows the canonical encoding name as `&str`.
    ///
    /// # Returns
    /// Static string slice identical to `self.as_str()`.
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl core::fmt::Display for EncodingKind {
    /// Formats the encoding using its canonical name (`EncodingKind::as_str`).
    ///
    /// # Arguments
    /// * `f` - Output formatter receiving the canonical encoding name.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EncodingKind {
    /// Error type returned when parsing an unrecognized encoding name string.
    type Err = EncodingError;

    /// Parses a string slice strictly into `EncodingKind`.
    ///
    /// # Arguments
    /// * `s` - Encoding name string to parse via `EncodingKind::parse_name`.
    ///
    /// # Errors
    /// Returns `EncodingError::UnknownEncoding` if `s` is empty or unrecognized.
    #[inline]
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_name(s)
    }
}

impl TryFrom<&str> for EncodingKind {
    /// Error type returned when converting an unrecognized encoding name slice.
    type Error = EncodingError;

    /// Converts a string slice strictly into `EncodingKind`.
    ///
    /// # Arguments
    /// * `s` - Encoding name slice to parse via `EncodingKind::parse_name`.
    ///
    /// # Returns
    /// The resolved `EncodingKind` matching `s`.
    ///
    /// # Errors
    /// Returns `EncodingError::UnknownEncoding` if `s` is empty or unrecognized.
    #[inline]
    fn try_from(s: &str) -> Result<Self, Self::Error> {
        Self::parse_name(s)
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
            Self::Packed8BitReverse => SubByteEncoding::PACKED_8BIT_REVERSE.decode_text_bytes(bytes),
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
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        match self {
            // Standard byte-aligned and multi-byte Unicode codecs.
            Self::Utf8 => Utf8Encoding.decode_text_bytes_with_offsets(bytes),
            Self::Utf16Be => Utf16Encoding::BE.decode_text_bytes_with_offsets(bytes),
            Self::Utf16Le => Utf16Encoding::LE.decode_text_bytes_with_offsets(bytes),
            Self::Utf32Be => Utf32Encoding::BE.decode_text_bytes_with_offsets(bytes),
            Self::Utf32Le => Utf32Encoding::LE.decode_text_bytes_with_offsets(bytes),
            Self::Ascii => AsciiEncoding.decode_text_bytes_with_offsets(bytes),
            Self::Iso8859_1 => Iso8859_1Encoding.decode_text_bytes_with_offsets(bytes),
            Self::Cp1252 => Cp1252Encoding.decode_text_bytes_with_offsets(bytes),
            Self::Iso8859_13 => Iso8859_13Encoding.decode_text_bytes_with_offsets(bytes),
            Self::Ebcdic => EbcdicEncoding.decode_text_bytes_with_offsets(bytes),
            // Sub-byte and packed codecs (1-to-1 per unpacked code byte).
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => {
                SubByteEncoding::BITS.decode_text_bytes_with_offsets(bytes)
            }
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => {
                SubByteEncoding::BASE4.decode_text_bytes_with_offsets(bytes)
            }
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => {
                SubByteEncoding::OCTAL.decode_text_bytes_with_offsets(bytes)
            }
            Self::Hex | Self::HexMsbf | Self::HexLsbf => {
                SubByteEncoding::HEX.decode_text_bytes_with_offsets(bytes)
            }
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => {
                SubByteEncoding::PACKED_5BIT.decode_text_bytes_with_offsets(bytes)
            }
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => {
                SubByteEncoding::PACKED_6BIT.decode_text_bytes_with_offsets(bytes)
            }
            Self::Icao => SubByteEncoding::ICAO.decode_text_bytes_with_offsets(bytes),
            Self::Packed7Bit => SubByteEncoding::PACKED_7BIT.decode_text_bytes_with_offsets(bytes),
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => {
                SubByteEncoding::PACKED_8BIT.decode_text_bytes_with_offsets(bytes)
            }
            Self::Packed8BitReverse => {
                SubByteEncoding::PACKED_8BIT_REVERSE.decode_text_bytes_with_offsets(bytes)
            }
            // Parameterized aviation/tactical DFI codecs.
            Self::DfiAlpha { bit_width, table } => SubByteEncoding {
                variant: SubByteVariant::DfiAlpha {
                    bit_width: *bit_width,
                    table: *table,
                },
            }
            .decode_text_bytes_with_offsets(bytes),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi264Dui001 {
                    bit_width: *bit_width,
                },
            }
            .decode_text_bytes_with_offsets(bytes),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi1661Dui001 {
                    bit_width: *bit_width,
                },
            }
            .decode_text_bytes_with_offsets(bytes),
        }
    }

    /// Encodes a UTF-8 string into raw bytes by dispatching to the concrete codec.
    ///
    /// Unmappable characters are substituted with the codec's replacement byte/code;
    /// callers requiring `dfdl:encodingErrorPolicy="error"` must preflight with
    /// `find_unmappable_char`.
    ///
    /// # Arguments
    /// * `text` - UTF-8 source string slice to encode.
    ///
    /// # Returns
    /// Newly allocated `Vec<u8>` containing the encoded byte stream.
    #[inline]
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        match self {
            // Standard byte-aligned and multi-byte Unicode codecs.
            Self::Utf8 => Utf8Encoding.encode_text_string(text),
            Self::Utf16Be => Utf16Encoding::BE.encode_text_string(text),
            Self::Utf16Le => Utf16Encoding::LE.encode_text_string(text),
            Self::Utf32Be => Utf32Encoding::BE.encode_text_string(text),
            Self::Utf32Le => Utf32Encoding::LE.encode_text_string(text),
            Self::Ascii => AsciiEncoding.encode_text_string(text),
            Self::Iso8859_1 => Iso8859_1Encoding.encode_text_string(text),
            Self::Iso8859_13 => Iso8859_13Encoding.encode_text_string(text),
            Self::Cp1252 => Cp1252Encoding.encode_text_string(text),
            Self::Ebcdic => EbcdicEncoding.encode_text_string(text),
            // Sub-byte and packed codecs (producing one unpacked code byte per character).
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => {
                SubByteEncoding::BITS.encode_text_string(text)
            }
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => {
                SubByteEncoding::BASE4.encode_text_string(text)
            }
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => {
                SubByteEncoding::OCTAL.encode_text_string(text)
            }
            Self::Hex | Self::HexMsbf | Self::HexLsbf => {
                SubByteEncoding::HEX.encode_text_string(text)
            }
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => {
                SubByteEncoding::PACKED_5BIT.encode_text_string(text)
            }
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => {
                SubByteEncoding::PACKED_6BIT.encode_text_string(text)
            }
            Self::Icao => SubByteEncoding::ICAO.encode_text_string(text),
            Self::Packed7Bit => SubByteEncoding::PACKED_7BIT.encode_text_string(text),
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => {
                SubByteEncoding::PACKED_8BIT.encode_text_string(text)
            }
            Self::Packed8BitReverse => SubByteEncoding::PACKED_8BIT_REVERSE.encode_text_string(text),
            // Parameterized aviation/tactical DFI codecs.
            Self::DfiAlpha { bit_width, table } => SubByteEncoding {
                variant: SubByteVariant::DfiAlpha {
                    bit_width: *bit_width,
                    table: *table,
                },
            }
            .encode_text_string(text),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi264Dui001 {
                    bit_width: *bit_width,
                },
            }
            .encode_text_string(text),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding {
                variant: SubByteVariant::Dfi1661Dui001 {
                    bit_width: *bit_width,
                },
            }
            .encode_text_string(text),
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
    /// Bijective 8-bit encodings (`Iso8859_1`, `Iso8859_13`, `Ebcdic`) and sub-byte code-word
    /// variants return `false` here because every octet is defined or validated per bit-extracted
    /// code word via `decode_sub_byte_char_strict`.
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
            Self::Utf32Be => utf32::utf32_has_malformed(bytes, true),
            Self::Utf32Le => utf32::utf32_has_malformed(bytes, false),
            // Total single-byte mappings and sub-byte variants have no byte-level malformation.
            _ => false,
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
            // Non-sub-byte fallback delegates to lossy scalar conversion.
            _ => Some(self.decode_sub_byte_char(code)),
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
            // Non-sub-byte fallback interprets low 32 bits as a Unicode scalar, else `'?'`.
            _ => core::char::from_u32(code as u32).unwrap_or('?'),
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
            // 6-bit US-ASCII substitutes `0x1F` ('_') and 7-bit US-ASCII substitutes `0x3F` ('?').
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => 0x1F,
            Self::Packed7Bit => 0x3F,
            // Radix (`Bits`, `Base4`, `Octal`, `Hex`), DFI, and 8-bit packed encodings use `0`.
            _ => 0,
        }
    }
}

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
pub fn decode_text_bytes(bytes: &[u8], encoding: impl Borrow<EncodingKind>) -> EncodingResult<String> {
    encoding.borrow().decode_text_bytes(bytes)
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
pub fn encode_sub_byte_char(
    ch: char,
    encoding: impl Borrow<EncodingKind>,
) -> Option<(u64, usize)> {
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

/// Unit tests verifying `EncodingKind` parsing, capabilities, sub-byte tables, and codecs.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Verifies that `EncodingKind` is compact and `Copy`, parses canonical and sub-byte
    /// names strictly, rejects unknown names, and reports unit/alignment/width metadata.
    #[test]
    fn test_encoding_kind_is_copy_and_parses_strictly() {
        // Arrange & Act: verify `Copy` semantics and compact enum footprint (`<= 24` bytes).
        let utf8 = EncodingKind::parse_name("UTF-8").unwrap();
        let copy_utf8: EncodingKind = utf8;
        assert_eq!(utf8, copy_utf8);
        assert!(core::mem::size_of::<EncodingKind>() <= 24);

        // Assert: standard IANA, Windows-1252, EBCDIC, and `X-DFDL-*` names resolve strictly.
        assert_eq!(EncodingKind::parse_name("US-ASCII"), Ok(EncodingKind::Ascii));
        assert_eq!(
            EncodingKind::parse_name("ISO-8859-1"),
            Ok(EncodingKind::Iso8859_1)
        );
        assert_eq!(EncodingKind::parse_name("CP1252"), Ok(EncodingKind::Cp1252));
        assert_eq!(
            EncodingKind::parse_name("ISO-8859-13"),
            Ok(EncodingKind::Iso8859_13)
        );
        assert_eq!(
            EncodingKind::parse_name("UTF-16BE"),
            Ok(EncodingKind::Utf16Be)
        );
        assert_eq!(
            EncodingKind::parse_name("UTF-16LE"),
            Ok(EncodingKind::Utf16Le)
        );
        assert_eq!(
            EncodingKind::parse_name("UTF-32BE"),
            Ok(EncodingKind::Utf32Be)
        );
        assert_eq!(
            EncodingKind::parse_name("UTF-32LE"),
            Ok(EncodingKind::Utf32Le)
        );
        assert_eq!(EncodingKind::parse_name("IBM037"), Ok(EncodingKind::Ebcdic));
        assert_eq!(
            EncodingKind::parse_name("X-DFDL-BITS"),
            Ok(EncodingKind::Bits)
        );
        assert_eq!(
            EncodingKind::parse_name("X-DFDL-5-BIT-PACKED"),
            Ok(EncodingKind::Packed5Bit)
        );
        // Assert: unknown or whitespace-only names fail explicitly without fallback.
        assert!(matches!(
            EncodingKind::parse_name("CUSTOM_ENC"),
            Err(EncodingError::UnknownEncoding(ref s)) if s == "CUSTOM_ENC"
        ));
        assert_eq!(EncodingKind::try_parse_name("CUSTOM_ENC"), None);
        assert_eq!(EncodingKind::try_parse_name("   "), None);

        // Assert: UTF-8 reports 8-bit units/MTA and variable-width, with `char_bits == None`.
        assert_eq!(utf8.unit_bits(), 8);
        assert_eq!(utf8.mandatory_alignment_bits(), 8);
        assert!(utf8.is_variable_width());
        assert_eq!(utf8.char_bits(), None);

        // Assert: `X-DFDL-BITS` reports 1-bit code units, 1-bit MTA, and `char_bits == Some(1)`.
        let sub = EncodingKind::Bits;
        assert_eq!(sub.unit_bits(), 1);
        assert_eq!(sub.mandatory_alignment_bits(), 1);
        assert_eq!(sub.char_bits(), Some(1));
    }

    /// Verifies capability predicates, compatibility classes, `peek_one_char` across all
    /// byte/multi-byte codecs under both error policies, and `encode_into` buffer appending.
    #[test]
    fn test_capabilities_compatibility_peek_and_encode_into() {
        // Assert: UTF-8, ASCII-superset, and EBCDIC capability predicates.
        assert!(EncodingKind::Utf8.is_utf8());
        assert!(!EncodingKind::Ascii.is_utf8());
        assert!(EncodingKind::Utf8.is_ascii_superset());
        assert!(EncodingKind::Ascii.is_ascii_superset());
        assert!(EncodingKind::Iso8859_1.is_ascii_superset());
        assert!(EncodingKind::Cp1252.is_ascii_superset());
        assert!(EncodingKind::Iso8859_13.is_ascii_superset());
        assert!(!EncodingKind::Ebcdic.is_ascii_superset());
        assert!(!EncodingKind::Utf16Be.is_ascii_superset());
        assert!(EncodingKind::Ebcdic.is_ebcdic());

        // Assert: fixed code-unit byte widths (`None` for sub-byte/packed encodings).
        assert_eq!(EncodingKind::Utf8.code_unit_bytes(), Some(1));
        assert_eq!(EncodingKind::Utf16Le.code_unit_bytes(), Some(2));
        assert_eq!(EncodingKind::Utf32Be.code_unit_bytes(), Some(4));
        assert_eq!(EncodingKind::Packed7Bit.code_unit_bytes(), None);

        // Assert: ISO-8859-1 vs CP1252 remain distinct while EBCDIC aliases unify.
        assert!(EncodingKind::Iso8859_1.is_compatible_with(EncodingKind::Iso8859_1));
        assert!(!EncodingKind::Iso8859_1.is_compatible_with(EncodingKind::Cp1252));
        assert!(
            EncodingKind::parse_name("IBM037")
                .unwrap()
                .is_compatible_with(EncodingKind::parse_name("CP037").unwrap())
        );

        // Assert: `peek_one_char` handles empty slices, multi-byte UTF-8, replacement, and strict errors.
        assert_eq!(EncodingKind::Utf8.peek_one_char(b"", false), Ok(None));
        assert_eq!(EncodingKind::Utf8.peek_one_char("é!".as_bytes(), true), Ok(Some('é')));
        assert_eq!(
            EncodingKind::Utf8.peek_one_char(&[0xFF], false),
            Ok(Some('\u{FFFD}'))
        );
        assert!(matches!(
            EncodingKind::Utf8.peek_one_char(&[0xFF], true),
            Err(EncodingError::MalformedInput { encoding: EncodingKind::Utf8 })
        ));
        // Assert: ASCII rejects `0x80`, CP1252 maps `0x80` to `'€'` and rejects undefined `0x81`.
        assert_eq!(
            EncodingKind::Ascii.peek_one_char(&[0x80], true),
            Err(EncodingError::MalformedInput {
                encoding: EncodingKind::Ascii
            })
        );
        assert_eq!(
            EncodingKind::Cp1252.peek_one_char(&[0x80], true),
            Ok(Some('€'))
        );
        assert_eq!(
            EncodingKind::Cp1252.peek_one_char(&[0x81], true),
            Err(EncodingError::MalformedInput {
                encoding: EncodingKind::Cp1252
            })
        );
        // Assert: ISO-8859-13, EBCDIC, UTF-16BE, and UTF-32LE decode expected leading characters.
        assert_eq!(
            EncodingKind::Iso8859_13.peek_one_char(&[0xC0], true),
            Ok(Some('Ą'))
        );
        assert_eq!(
            EncodingKind::Ebcdic.peek_one_char(&[0xC1], true),
            Ok(Some('A'))
        );
        assert_eq!(
            EncodingKind::Utf16Be.peek_one_char(&[0x00, 0x41], true),
            Ok(Some('A'))
        );
        assert_eq!(
            EncodingKind::Utf32Le.peek_one_char(&[0x41, 0x00, 0x00, 0x00], true),
            Ok(Some('A'))
        );

        // Act & Assert: `encode_into` appends directly across ASCII-superset fast and general paths.
        let mut buf = Vec::new();
        EncodingKind::Iso8859_1.encode_into("abc", &mut buf).unwrap();
        EncodingKind::Iso8859_13.encode_into("Ą", &mut buf).unwrap();
        assert_eq!(buf, vec![b'a', b'b', b'c', 0xC0]);
    }

    /// Verifies the 5-bit packed character table (`'0'..'7'`, `'A'..'Z'` without `'I'`/`'O'`),
    /// `'O'`/`'i'` normalization, replacement code `29`, and full 32-code round-trip.
    #[test]
    fn test_packed_5bit_mapping() {
        let enc = EncodingKind::Packed5Bit;
        // Assert: spot-check digit, letter boundaries, `'O'->0`, `'i'->1`, and fallback code `29`.
        assert_eq!(decode_sub_byte_char(0, enc), '0');
        assert_eq!(decode_sub_byte_char(8, enc), 'A');
        assert_eq!(decode_sub_byte_char(16, enc), 'J');
        assert_eq!(decode_sub_byte_char(31, enc), 'Z');
        assert_eq!(encode_sub_byte_char('K', enc), Some((17, 5)));
        assert_eq!(encode_sub_byte_char('O', enc), Some((0, 5)));
        assert_eq!(encode_sub_byte_char('i', enc), Some((1, 5)));
        assert_eq!(encode_sub_byte_char('!', enc), Some((29, 5)));
        // Assert: all 32 5-bit code points round-trip bijectively through encode/decode.
        for code in 0..32u64 {
            let ch = decode_sub_byte_char(code, enc);
            assert_eq!(encode_sub_byte_char(ch, enc), Some((code, 5)));
        }
    }

    /// Verifies strict sub-byte repertoire checks (`strict_sub_byte_code`) and replacement
    /// code selection under `dfdl:encodingErrorPolicy="replace"`.
    #[test]
    fn test_sub_byte_strict_and_replacement() {
        // Assert: strict mapping rejects out-of-repertoire characters and accepts valid ones.
        assert_eq!(strict_sub_byte_code('\u{A3}', EncodingKind::Packed7Bit), None);
        assert_eq!(strict_sub_byte_code('B', EncodingKind::Packed7Bit), Some(0x42));
        assert_eq!(strict_sub_byte_code('9', EncodingKind::OctalLsbf), None);
        assert_eq!(strict_sub_byte_code('7', EncodingKind::OctalLsbf), Some(7));
        assert_eq!(strict_sub_byte_code('g', EncodingKind::HexLsbf), None);
        assert_eq!(strict_sub_byte_code('a', EncodingKind::Packed6Bit), None);
        assert_eq!(strict_sub_byte_code('!', EncodingKind::Packed5BitLsbf), None);
        // Assert: replacement codes match DFDL sub-byte specifications (`0x3F`, `0x1F`, `0`).
        assert_eq!(sub_byte_replacement_code(EncodingKind::Packed7Bit), 0x3F);
        assert_eq!(sub_byte_replacement_code(EncodingKind::Packed6Bit), 0x1F);
        assert_eq!(sub_byte_replacement_code(EncodingKind::OctalLsbf), 0);
        // Assert: lossy `encode_sub_byte_char` emits `(0x3F, 7)` for unmappable `£`.
        assert_eq!(
            encode_sub_byte_char('\u{A3}', EncodingKind::Packed7Bit),
            Some((0x3F, 7))
        );
    }

    /// Verifies 6-bit packed US-ASCII decoding and strict 64-entry round-trip mapping.
    #[test]
    fn test_packed_6bit_table_round_trip() {
        let enc = EncodingKind::Packed6Bit;
        // Assert: spot-check `'A'` (`1`), `'_'` (`0x1F`), and `' '` (`0x20`).
        assert_eq!(decode_sub_byte_char(1, enc), 'A');
        assert_eq!(decode_sub_byte_char(0x1F, enc), '_');
        assert_eq!(decode_sub_byte_char(0x20, enc), ' ');
        // Assert: every 6-bit code `0..64` round-trips through `strict_sub_byte_code`.
        for code in 0..64u64 {
            let ch = decode_sub_byte_char(code, enc);
            assert_eq!(strict_sub_byte_code(ch, enc), Some(code));
        }
    }

    /// Verifies `find_unmappable_char` and `'?'` replacement encoding for byte-oriented codecs.
    #[test]
    fn test_find_unmappable_char_byte_encodings() {
        // Assert: unmappable character detection across ASCII, ISO-8859-1, UTF-8, and EBCDIC.
        assert_eq!(find_unmappable_char("a\u{A3}", EncodingKind::Ascii), Some('\u{A3}'));
        assert_eq!(find_unmappable_char("a\u{A3}", EncodingKind::Iso8859_1), None);
        assert_eq!(find_unmappable_char("a\u{20AC}", EncodingKind::Iso8859_1), Some('\u{20AC}'));
        assert_eq!(find_unmappable_char("a\u{20AC}", EncodingKind::Utf8), None);
        assert_eq!(find_unmappable_char("a", EncodingKind::Ebcdic), None);
        assert_eq!(find_unmappable_char("\u{20AC}", EncodingKind::Ebcdic), Some('\u{20AC}'));
        // Assert: lossy `encode_text_string` substitutes `b'?'` for unmappable characters.
        assert_eq!(encode_text_string("\u{20AC}", EncodingKind::Iso8859_1), [b'?']);
        assert_eq!(encode_text_string("\u{A3}", EncodingKind::Ascii), [b'?']);
    }

    /// Verifies ISO-8859-13 (Latin-7) encoding/decoding round-trip and Euro sign rejection.
    #[test]
    fn test_iso_8859_13_roundtrip() {
        // Arrange: Baltic character `'Ą'` (`0xC0` in ISO-8859-13) followed by ASCII digits.
        let text = "Ą1234567";
        // Act: encode to ISO-8859-13 bytes and decode back to UTF-8.
        let encoded = encode_text_string(text, EncodingKind::Iso8859_13);
        assert_eq!(encoded, [0xC0, b'1', b'2', b'3', b'4', b'5', b'6', b'7']);
        let decoded = decode_text_bytes(&encoded, EncodingKind::Iso8859_13).unwrap();
        // Assert: exact round-trip and `'€'` is flagged as unmappable in ISO-8859-13.
        assert_eq!(decoded, text);
        assert_eq!(find_unmappable_char(text, EncodingKind::Iso8859_13), None);
        assert_eq!(find_unmappable_char("€", EncodingKind::Iso8859_13), Some('€'));
    }

    /// Verifies UTF-8 lossy decoding with character-to-byte offset tracking and malformation detection.
    #[test]
    fn test_utf8_lossy_with_offsets() {
        // Arrange & Act: valid ASCII input produces `len + 1` monotonic byte offsets.
        let valid = b"hello";
        let (s, off) = decode_text_bytes_with_offsets(valid, EncodingKind::Utf8);
        assert_eq!(s, "hello");
        assert_eq!(off, vec![0, 1, 2, 3, 4, 5]);

        // Arrange & Act: invalid byte `0xFF` triggers `has_malformed_input` and `'\u{FFFD}'` replacement.
        let invalid = b"hello\xFFworld";
        assert!(has_malformed_input(invalid, EncodingKind::Utf8));
        let (s2, off2) = decode_text_bytes_with_offsets(invalid, EncodingKind::Utf8);
        // Assert: offsets still track exact 1-byte source stride across the replaced `0xFF`.
        assert_eq!(s2, "hello\u{FFFD}world");
        assert_eq!(off2, vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    }

    /// Verifies unsignaled UTF/UCS byte-order resolution, strict unknown-name rejection,
    /// and inherent bit-order precedence (`*Msbf`, `*Lsbf`, `Packed8BitReverse` vs unqualified).
    #[test]
    fn test_wave_pu6_encoding_name_strict_and_unsignaled() {
        // Assert: unsignaled UTF/UCS bit-width classification (`16` vs `32`).
        assert_eq!(EncodingKind::unsignaled_utf_bits("UCS-2"), 16);
        assert_eq!(EncodingKind::unsignaled_utf_bits("UTF16"), 16);
        assert_eq!(EncodingKind::unsignaled_utf_bits("UCS-4"), 32);
        assert_eq!(EncodingKind::unsignaled_utf_bits("UTF32"), 32);
        // Assert: `LittleEndian` byteOrder resolves unsignaled `UCS-2` / `UCS-4` to LE variants.
        assert_eq!(
            EncodingKind::parse_name_with_byte_order("UCS-2", EncodingByteOrder::LittleEndian),
            Ok(EncodingKind::Utf16Le)
        );
        assert_eq!(
            EncodingKind::parse_name_with_byte_order("UCS-4", EncodingByteOrder::LittleEndian),
            Ok(EncodingKind::Utf32Le)
        );
        // Assert: bogus `X-*` or `*-BITS` names are rejected strictly without fallback.
        assert!(EncodingKind::parse_name("X-BOGUS-HEX").is_err());
        assert!(EncodingKind::parse_name("FOO-BITS").is_err());
        assert!(EncodingKind::parse_name("X-DFDL-UNKNOWN").is_err());
        assert_eq!(EncodingKind::try_parse_name("X-DFDL-UNKNOWN"), None);

        // Assert: bit-order-qualified encodings resolve and expose their inherent `required_bit_order`.
        assert_eq!(
            EncodingKind::parse_name("X-DFDL-HEX-MSBF"),
            Ok(EncodingKind::HexMsbf)
        );
        assert_eq!(
            EncodingKind::parse_name("X-DFDL-HEX-LSBF"),
            Ok(EncodingKind::HexLsbf)
        );
        assert_eq!(
            EncodingKind::HexMsbf.required_bit_order(),
            Some(EncodingBitOrder::MostSignificantBitFirst)
        );
        assert_eq!(
            EncodingKind::HexLsbf.required_bit_order(),
            Some(EncodingBitOrder::LeastSignificantBitFirst)
        );
        assert_eq!(
            EncodingKind::Packed8BitReverse.required_bit_order(),
            Some(EncodingBitOrder::LeastSignificantBitFirst)
        );
        // Assert: unqualified `Hex` inherits schema `dfdl:bitOrder` (`None`).
        assert_eq!(EncodingKind::Hex.required_bit_order(), None);
    }
}
