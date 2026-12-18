//! DFDL Character Encoding Engine (`#![no_std]` + `alloc`).
//!
//! Conforms to DFDL 1.0 Specification §11 (`dfdl:encoding`) and Appendix D sub-byte/DFI codecs.
//!
//! # Architecture Role
//! Provides a standalone, zero-dependency, `Copy` [`EncodingKind`] enum and static-dispatch
//! [`Encoding`] trait shared across `dfdl-core`, `dfdl-schema`, `dfdl-layers`, and test harnesses.
//!
//! # Key Invariants
//! - [`EncodingKind`] is `Copy` (`#![no_std]` + `alloc`) and strictly enumerates only
//!   supported encodings; unknown encoding names fail explicitly with
//!   [`EncodingError::UnknownEncoding`] at name resolution time instead of falling back
//!   to UTF-8 or Latin-1.
//! - Unsignaled fixed-unit Unicode names (`UTF-16`, `UTF16`, `UCS-2`,
//!   `UTF-32`, `UTF32`, `UCS-4`) default to big-endian in [`EncodingKind::parse_name`] per
//!   DFDL 1.0 §11.1, while [`EncodingKind::parse_name_with_byte_order`] applies the active
//!   `dfdl:byteOrder`.
//! - Bit-order-qualified encodings (`*Msbf`, `*Lsbf`, `Icao`,
//!   `Packed8BitReverse`) report an inherent [`EncodingKind::required_bit_order`] that takes
//!   precedence over schema `dfdl:bitOrder` per DFDL 1.0 §11.3 / §11.4.
//! - Sub-byte and packed encodings operate on 1-bit code units and 1-bit
//!   mandatory text alignment (`unit_bits() == 1`, `mandatory_alignment_bits() == 1`),
//!   whereas standard byte encodings use 8-bit mandatory alignment and UTF-16/UTF-32 use
//!   16/32-bit code units.
//!
//! # Normative References
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
//! - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
//! - [DFDL 1.0 §11.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570138)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
//! - [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252)

#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use core::borrow::Borrow;
use core::str::FromStr;

/// 7-bit US-ASCII character encoding codec.
pub mod ascii;
/// EBCDIC (IBM037 / CP037) single-byte character encoding codec.
pub mod ebcdic;
/// Typed encoding errors and OOM-safe collection helpers.
pub mod error;
/// ISO-8859-1 (Latin-1) and Windows-1252 (`Cp1252`) single-byte codecs.
pub mod iso8859_1;
/// ISO-8859-13 (Latin-7 / Baltic Rim) single-byte character encoding codec.
pub mod iso8859_13;
/// Byte-order and bit-order descriptors for encoding resolution.
pub mod order;
/// Sub-byte, packed-bit, and aviation/tactical DFI character encodings.
pub mod sub_byte;
/// Core `Encoding` trait defining DFDL character decoding, encoding, and alignment.
pub mod traits;
/// UTF-16 (Big-Endian and Little-Endian) 16-bit code-unit codec.
pub mod utf16;
/// UTF-32 (Big-Endian and Little-Endian) 32-bit code-unit codec.
pub mod utf32;
/// UTF-8 variable-width character encoding codec and lossy offset decoder.
pub mod utf8;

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
pub static UTF_8: Utf8Encoding = Utf8Encoding;
/// Static singleton for 7-bit US-ASCII (`US-ASCII`) encoding.
pub static ASCII: AsciiEncoding = AsciiEncoding;
/// Static singleton for ISO-8859-1 (`ISO-8859-1`) encoding.
pub static ISO_8859_1: Iso8859_1Encoding = Iso8859_1Encoding;
/// Static singleton for ISO-8859-13 (`ISO-8859-13`) encoding.
pub static ISO_8859_13: Iso8859_13Encoding = Iso8859_13Encoding;
/// Static singleton for IBM037 EBCDIC (`IBM037`) encoding.
pub static EBCDIC: EbcdicEncoding = EbcdicEncoding;
/// Static singleton for UTF-16 Big-Endian (`UTF-16BE`) encoding.
pub static UTF_16_BE: Utf16Encoding = Utf16Encoding::BE;
/// Static singleton for UTF-16 Little-Endian (`UTF-16LE`) encoding.
pub static UTF_16_LE: Utf16Encoding = Utf16Encoding::LE;
/// Static singleton for UTF-32 Big-Endian (`UTF-32BE`) encoding.
pub static UTF_32_BE: Utf32Encoding = Utf32Encoding::BE;
/// Static singleton for UTF-32 Little-Endian (`UTF-32LE`) encoding.
pub static UTF_32_LE: Utf32Encoding = Utf32Encoding::LE;

/// Typed `Copy` representation of a DFDL character encoding (`dfdl:encoding`).
///
/// Enumerates all standard Unicode, single-byte, EBCDIC, sub-byte/packed, and
/// aviation/tactical DFI encodings supported by the engine without heap allocation.
/// Unrecognized encoding names are rejected at parse time via [`EncodingError::UnknownEncoding`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EncodingKind {
    /// UTF-8 variable-width encoding (`1..=4` bytes per character, 8-bit units and alignment).
    Utf8,
    /// UTF-16 Big-Endian encoding (16-bit code units, 8-bit mandatory alignment).
    Utf16Be,
    /// UTF-16 Little-Endian encoding (16-bit code units, 8-bit mandatory alignment).
    Utf16Le,
    /// UTF-32 Big-Endian encoding (32-bit code units, 8-bit mandatory alignment).
    Utf32Be,
    /// UTF-32 Little-Endian encoding (32-bit code units, 8-bit mandatory alignment).
    Utf32Le,
    /// US-ASCII 7-bit character encoding stored in 8-bit units (`0x00..=0x7F` valid).
    Ascii,
    /// ISO-8859-1 (Latin-1) 8-bit character encoding mapping `0x00..=0xFF` to `U+0000..=U+00FF`.
    Iso8859_1,
    /// Windows-1252 (`0x80..=0x9F` printable codepage over Latin-1, with 5 undefined holes).
    Cp1252,
    /// ISO-8859-13 (Latin-7 / Baltic Rim) 8-bit character encoding.
    Iso8859_13,
    /// EBCDIC (IBM037 / CP037) 8-bit character encoding.
    Ebcdic,
    /// 1-bit binary character encoding (`'0'` or `'1'`), inheriting schema `dfdl:bitOrder`.
    Bits,
    /// 1-bit binary character encoding (`'0'` or `'1'`), inherently MSB-first.
    BitsMsbf,
    /// 1-bit binary character encoding (`'0'` or `'1'`), inherently LSB-first.
    BitsLsbf,
    /// 2-bit base-4 character encoding (`'0'..'3'`), inheriting schema `dfdl:bitOrder`.
    Base4,
    /// 2-bit base-4 character encoding (`'0'..'3'`), inherently MSB-first.
    Base4Msbf,
    /// 2-bit base-4 character encoding (`'0'..'3'`), inherently LSB-first.
    Base4Lsbf,
    /// 3-bit octal character encoding (`'0'..'7'`), inheriting schema `dfdl:bitOrder`.
    Octal,
    /// 3-bit octal character encoding (`'0'..'7'`), inherently MSB-first.
    OctalMsbf,
    /// 3-bit octal character encoding (`'0'..'7'`), inherently LSB-first.
    OctalLsbf,
    /// 4-bit hexadecimal character encoding (`'0'..'9'`, `'A'..'F'`), inheriting `dfdl:bitOrder`.
    Hex,
    /// 4-bit hexadecimal character encoding (`'0'..'9'`, `'A'..'F'`), inherently MSB-first.
    HexMsbf,
    /// 4-bit hexadecimal character encoding (`'0'..'9'`, `'A'..'F'`), inherently LSB-first.
    HexLsbf,
    /// 5-bit packed character encoding (`'0'..'7'`, `'A'..'Z'` excluding `'I'`/`'O'`), inheriting `dfdl:bitOrder`.
    Packed5Bit,
    /// 5-bit packed character encoding, inherently MSB-first.
    Packed5BitMsbf,
    /// 5-bit packed character encoding, inherently LSB-first.
    Packed5BitLsbf,
    /// 6-bit packed US-ASCII character encoding (`0x20..=0x5F` mapped to `0..64`), inheriting `dfdl:bitOrder`.
    Packed6Bit,
    /// 6-bit packed US-ASCII character encoding, inherently MSB-first.
    Packed6BitMsbf,
    /// 6-bit packed US-ASCII character encoding, inherently LSB-first.
    Packed6BitLsbf,
    /// 6-bit ICAO Annex 10 aircraft ID encoding, inherently MSB-first.
    Icao,
    /// 7-bit packed US-ASCII character encoding (`0..=127`), inheriting `dfdl:bitOrder`.
    Packed7Bit,
    /// 8-bit packed character encoding (1-bit alignment), inheriting `dfdl:bitOrder`.
    Packed8Bit,
    /// 8-bit packed ISO-8859-1 character encoding, inherently MSB-first (1-bit alignment).
    Packed8BitMsbf,
    /// 8-bit packed ISO-8859-1 character encoding, inherently LSB-first (1-bit alignment).
    Packed8BitLsbf,
    /// 8-bit packed reverse (bitwise inverted, `255 - code`) character encoding, inherently LSB-first.
    Packed8BitReverse,
    /// DFI 746/747/336 aviation field character encoding parameterized by bit width and table.
    DfiAlpha {
        /// Number of bits per character code unit (`3`, `4`, or `6`).
        bit_width: usize,
        /// Lookup table variant selecting the DFI character mapping.
        table: DfiTable,
    },
    /// DFI-264-DUI-001 tactical/aviation field character encoding.
    Dfi264Dui001 {
        /// Number of bits per character code unit (`6`).
        bit_width: usize,
    },
    /// DFI-1661-DUI-001 tactical/aviation field character encoding.
    Dfi1661Dui001 {
        /// Number of bits per character code unit (`5`).
        bit_width: usize,
    },
}

impl Default for EncodingKind {
    /// Returns `EncodingKind::Utf8`, the DFDL §7.4 default character encoding.
    #[inline]
    fn default() -> Self {
        Self::Utf8
    }
}

impl EncodingKind {
    /// Parses a DFDL encoding name string strictly into a built-in [`EncodingKind`].
    ///
    /// Trims surrounding whitespace and matches IANA charset names, common aliases,
    /// and `X-DFDL-*` sub-byte/DFI identifiers case-insensitively.
    ///
    /// Unsignaled fixed-unit Unicode names (`UTF-16`, `UTF16`, `UCS-2`,
    /// `UTF-32`, `UTF32`, `UCS-4`) default to big-endian per DFDL 1.0 §11.1; use
    /// [`Self::parse_name_with_byte_order`] when `dfdl:byteOrder` may select little-endian.
    ///
    /// # Errors
    /// Returns [`EncodingError::UnknownEncoding`] when `encoding` is empty or unrecognized.
    pub fn parse_name(encoding: &str) -> EncodingResult<Self> {
        let enc = encoding.trim();
        if enc.eq_ignore_ascii_case("UTF-8") || enc.eq_ignore_ascii_case("UTF8") {
            return Ok(Self::Utf8);
        }
        if enc.eq_ignore_ascii_case("ASCII")
            || enc.eq_ignore_ascii_case("US-ASCII")
            || enc.eq_ignore_ascii_case("ASCII-7")
            || enc.eq_ignore_ascii_case("ASCII7")
        {
            return Ok(Self::Ascii);
        }
        if enc.eq_ignore_ascii_case("ISO-8859-1")
            || enc.eq_ignore_ascii_case("ISO8859-1")
            || enc.eq_ignore_ascii_case("ISO-8859_1")
            || enc.eq_ignore_ascii_case("LATIN1")
            || enc.eq_ignore_ascii_case("LATIN-1")
        {
            return Ok(Self::Iso8859_1);
        }
        if enc.eq_ignore_ascii_case("CP1252") || enc.eq_ignore_ascii_case("WINDOWS-1252") {
            return Ok(Self::Cp1252);
        }
        if enc.eq_ignore_ascii_case("ISO-8859-13")
            || enc.eq_ignore_ascii_case("LATIN7")
            || enc.eq_ignore_ascii_case("LATIN-7")
        {
            return Ok(Self::Iso8859_13);
        }
        if enc.eq_ignore_ascii_case("UTF-16")
            || enc.eq_ignore_ascii_case("UTF16")
            || enc.eq_ignore_ascii_case("UTF-16BE")
            || enc.eq_ignore_ascii_case("UTF16BE")
            || enc.eq_ignore_ascii_case("UCS-2")
            || enc.eq_ignore_ascii_case("UCS-2BE")
        {
            return Ok(Self::Utf16Be);
        }
        if enc.eq_ignore_ascii_case("UTF-16LE")
            || enc.eq_ignore_ascii_case("UTF16LE")
            || enc.eq_ignore_ascii_case("UCS-2LE")
        {
            return Ok(Self::Utf16Le);
        }
        if enc.eq_ignore_ascii_case("UTF-32")
            || enc.eq_ignore_ascii_case("UTF32")
            || enc.eq_ignore_ascii_case("UTF-32BE")
            || enc.eq_ignore_ascii_case("UTF32BE")
            || enc.eq_ignore_ascii_case("UCS-4")
            || enc.eq_ignore_ascii_case("UCS-4BE")
        {
            return Ok(Self::Utf32Be);
        }
        if enc.eq_ignore_ascii_case("UTF-32LE")
            || enc.eq_ignore_ascii_case("UTF32LE")
            || enc.eq_ignore_ascii_case("UCS-4LE")
        {
            return Ok(Self::Utf32Le);
        }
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
        if enc.eq_ignore_ascii_case("X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE")
            || enc.eq_ignore_ascii_case("X-DFDL-ISO-88591-8-BIT-PACKED-LSB-FIRST-REVERSE")
        {
            return Ok(Self::Packed8BitReverse);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-ISO-88591-8-BIT-PACKED-MSB-FIRST")
            || enc.eq_ignore_ascii_case("X-DFDL-ISO-8859-1-8-BIT-PACKED-MSB-FIRST")
        {
            return Ok(Self::Packed8BitMsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-ISO-88591-8-BIT-PACKED-LSB-FIRST")
            || enc.eq_ignore_ascii_case("X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST")
        {
            return Ok(Self::Packed8BitLsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-8-BIT-PACKED") {
            return Ok(Self::Packed8Bit);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-US-ASCII-7-BIT-PACKED")
            || enc.eq_ignore_ascii_case("X-DFDL-US-ASCII-7-BIT-PACKED.")
        {
            return Ok(Self::Packed7Bit);
        }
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
        if enc.eq_ignore_ascii_case("X-DFDL-ICAO-6-BIT")
            || enc.eq_ignore_ascii_case("X-DFDL-ICAO-6BIT")
            || enc.eq_ignore_ascii_case("X-DFDL-6-BIT-ICAO-AIRCRAFT-ID")
        {
            return Ok(Self::Icao);
        }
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
        if enc.eq_ignore_ascii_case("X-DFDL-HEX-MSBF") {
            return Ok(Self::HexMsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-HEX-LSBF") {
            return Ok(Self::HexLsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-HEX") {
            return Ok(Self::Hex);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-OCTAL-MSBF") {
            return Ok(Self::OctalMsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-OCTAL-LSBF") {
            return Ok(Self::OctalLsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-OCTAL") {
            return Ok(Self::Octal);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BASE4-MSBF") {
            return Ok(Self::Base4Msbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BASE4-LSBF") {
            return Ok(Self::Base4Lsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BASE4") {
            return Ok(Self::Base4);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BITS-MSBF") {
            return Ok(Self::BitsMsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BITS-LSBF") {
            return Ok(Self::BitsLsbf);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BITS") {
            return Ok(Self::Bits);
        }
        if enc.eq_ignore_ascii_case("X-DFDL-3-BIT-DFI-336-DUI-001") {
            return Ok(Self::DfiAlpha {
                bit_width: 3,
                table: DfiTable::Dfi336Dui001,
            });
        }
        if enc.eq_ignore_ascii_case("X-DFDL-3-BIT-DFI-746-DUI-002") {
            return Ok(Self::DfiAlpha {
                bit_width: 3,
                table: DfiTable::Alpha,
            });
        }
        if enc.eq_ignore_ascii_case("X-DFDL-4-BIT-DFI-746-DUI-002") {
            return Ok(Self::DfiAlpha {
                bit_width: 4,
                table: DfiTable::Dfi746Bit4,
            });
        }
        if enc.eq_ignore_ascii_case("X-DFDL-6-BIT-DFI-746") {
            return Ok(Self::DfiAlpha {
                bit_width: 6,
                table: DfiTable::Alpha,
            });
        }
        if enc.eq_ignore_ascii_case("X-DFDL-3-BIT-DFI-747-DUI-001") {
            return Ok(Self::DfiAlpha {
                bit_width: 3,
                table: DfiTable::Dfi747Dui001,
            });
        }
        if enc.eq_ignore_ascii_case("X-DFDL-6-BIT-DFI-264-DUI-001")
            || enc.eq_ignore_ascii_case("X-DFDL-6-BIT-DFI-264.2")
        {
            return Ok(Self::Dfi264Dui001 { bit_width: 6 });
        }
        if enc.eq_ignore_ascii_case("X-DFDL-5-BIT-DFI-1661-DUI-001") {
            return Ok(Self::Dfi1661Dui001 { bit_width: 5 });
        }
        Err(EncodingError::UnknownEncoding(String::from(enc)))
    }

    /// Returns `16` or `32` if `name` is an unsignaled fixed-unit UTF/UCS encoding whose
    /// endianness depends on `dfdl:byteOrder`, or `0` otherwise.
    #[must_use]
    pub fn unsignaled_utf_bits(name: &str) -> u8 {
        let enc = name.trim();
        if enc.eq_ignore_ascii_case("UTF-16")
            || enc.eq_ignore_ascii_case("UTF16")
            || enc.eq_ignore_ascii_case("UCS-2")
        {
            16
        } else if enc.eq_ignore_ascii_case("UTF-32")
            || enc.eq_ignore_ascii_case("UTF32")
            || enc.eq_ignore_ascii_case("UCS-4")
        {
            32
        } else {
            0
        }
    }

    /// Attempts to parse an encoding name into a known [`EncodingKind`], returning
    /// `None` if the name is empty or unrecognized.
    #[inline]
    #[must_use]
    pub fn try_parse_name(encoding: &str) -> Option<Self> {
        Self::parse_name(encoding).ok()
    }

    /// Parses a DFDL encoding name and applies `byte_order` when endianness is unspecified
    /// (`UTF-16`, `UCS-2`, `UTF-32`, `UCS-4`) per DFDL §11.1.
    ///
    /// # Errors
    /// Returns [`EncodingError::UnknownEncoding`] when `name` is empty or unrecognized.
    pub fn parse_name_with_byte_order(
        name: &str,
        byte_order: EncodingByteOrder,
    ) -> EncodingResult<Self> {
        let enc = name.trim();
        let is_le = byte_order == EncodingByteOrder::LittleEndian;
        match Self::unsignaled_utf_bits(enc) {
            16 => return Ok(if is_le { Self::Utf16Le } else { Self::Utf16Be }),
            32 => return Ok(if is_le { Self::Utf32Le } else { Self::Utf32Be }),
            _ => {}
        }
        Self::parse_name(enc)
    }

    /// Returns the primary canonical IANA or `X-DFDL-*` identifier string.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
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
    #[inline]
    #[must_use]
    pub const fn is_utf8(self) -> bool {
        matches!(self, Self::Utf8)
    }

    /// Returns `true` when 7-bit ASCII characters (`0x00..=0x7F`) encode identically as single
    /// 8-bit octets matching Rust UTF-8 string bytes.
    #[inline]
    #[must_use]
    pub const fn is_ascii_superset(self) -> bool {
        matches!(
            self,
            Self::Utf8 | Self::Ascii | Self::Iso8859_1 | Self::Cp1252 | Self::Iso8859_13
        )
    }

    /// Returns `true` when this encoding is EBCDIC (`IBM037`).
    #[inline]
    #[must_use]
    pub const fn is_ebcdic(self) -> bool {
        matches!(self, Self::Ebcdic)
    }

    /// Returns the fixed byte width per character code unit (`1`, `2`, or `4`) for byte-oriented
    /// encodings, or `None` for bit-packed/sub-byte encodings (`unit_bits() == 1`).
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
    /// Preserves strict distinction between `Iso8859_1` and `Cp1252` (which differ in `0x80..=0x9F`).
    #[inline]
    #[must_use]
    pub const fn is_compatible_with(self, other: Self) -> bool {
        match (self, other) {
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
            (
                Self::Dfi264Dui001 { bit_width: bw1 },
                Self::Dfi264Dui001 { bit_width: bw2 },
            )
            | (
                Self::Dfi1661Dui001 { bit_width: bw1 },
                Self::Dfi1661Dui001 { bit_width: bw2 },
            ) => bw1 == bw2,
            _ => false,
        }
    }

    /// Returns the inherent bit order required by this encoding, if any (`DFDL §11.3` / `§11.4`).
    #[inline]
    #[must_use]
    pub const fn required_bit_order(&self) -> Option<EncodingBitOrder> {
        match self {
            Self::Icao
            | Self::Packed6BitMsbf
            | Self::BitsMsbf
            | Self::Base4Msbf
            | Self::OctalMsbf
            | Self::HexMsbf
            | Self::Packed5BitMsbf
            | Self::Packed8BitMsbf => Some(EncodingBitOrder::MostSignificantBitFirst),
            Self::BitsLsbf
            | Self::Base4Lsbf
            | Self::OctalLsbf
            | Self::HexLsbf
            | Self::Packed5BitLsbf
            | Self::Packed6BitLsbf
            | Self::Packed8BitLsbf
            | Self::Packed8BitReverse => Some(EncodingBitOrder::LeastSignificantBitFirst),
            _ => None,
        }
    }

    /// Returns `true` if this encoding is inherently MSB-first regardless of `dfdl:bitOrder`.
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
    #[inline]
    #[must_use]
    pub const fn char_bits(&self) -> Option<usize> {
        match self {
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => Some(1),
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => Some(2),
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => Some(3),
            Self::Hex | Self::HexMsbf | Self::HexLsbf => Some(4),
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => Some(5),
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf | Self::Icao => Some(6),
            Self::DfiAlpha { bit_width, .. }
            | Self::Dfi264Dui001 { bit_width }
            | Self::Dfi1661Dui001 { bit_width } => Some(*bit_width),
            Self::Packed7Bit => Some(7),
            Self::Packed8Bit
            | Self::Packed8BitMsbf
            | Self::Packed8BitLsbf
            | Self::Packed8BitReverse => Some(8),
            _ => None,
        }
    }

    /// Returns the encoding code-unit size in bits (`1`, `8`, `16`, or `32`).
    #[inline]
    #[must_use]
    pub const fn unit_bits(&self) -> usize {
        match self {
            Self::Utf16Be | Self::Utf16Le => 16,
            Self::Utf32Be | Self::Utf32Le => 32,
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
            Self::Utf8 | Self::Ascii | Self::Iso8859_1 | Self::Cp1252 | Self::Iso8859_13 | Self::Ebcdic => 8,
        }
    }

    /// Character width in bits for fixed-unit and sub-byte character calculations.
    #[inline]
    #[must_use]
    pub const fn char_width_bits(&self) -> usize {
        match self.char_bits() {
            Some(cb) => cb,
            None => self.unit_bits(),
        }
    }

    /// Returns the Mandatory Text Alignment (MTA) in bits for this encoding.
    #[inline]
    #[must_use]
    pub const fn mandatory_alignment_bits(&self) -> usize {
        match self {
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
    #[inline]
    #[must_use]
    pub const fn is_variable_width(&self) -> bool {
        matches!(self, Self::Utf8)
    }

    /// Returns whether each character occupies strictly fewer than 8 bits (`char_bits() < 8`).
    #[inline]
    #[must_use]
    pub const fn is_sub_byte(&self) -> bool {
        matches!(self.char_bits(), Some(cb) if cb < 8)
    }

    /// Peeks the first Unicode `char` from a byte-aligned `slice` with zero heap allocation.
    ///
    /// Returns `Ok(None)` when `slice` is empty. When `error_policy_error` is `true`,
    /// malformed leading code units return [`EncodingError::MalformedInput`]; otherwise
    /// replacement mode substitutes `'\u{FFFD}'`.
    ///
    /// # Errors
    /// Returns [`EncodingError::MalformedInput`] under strict `error_policy_error` if the
    /// leading code-unit sequence is invalid or truncated.
    pub fn peek_one_char(self, slice: &[u8], error_policy_error: bool) -> EncodingResult<Option<char>> {
        let Some(&b0) = slice.first() else {
            return Ok(None);
        };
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
                if b0 <= 0x7F {
                    Ok(Some(char::from(b0)))
                } else {
                    replace_or_err()
                }
            }
            Self::Iso8859_1 => Ok(Some(char::from(b0))),
            Self::Cp1252 => {
                let ch = Cp1252Encoding::decode_byte(b0);
                if error_policy_error && Cp1252Encoding::has_malformed_bytes(&[b0]) {
                    malformed()
                } else {
                    Ok(Some(ch))
                }
            }
            Self::Iso8859_13 => Ok(Some(Iso8859_13Encoding::decode_byte(b0))),
            Self::Ebcdic => Ok(Some(EbcdicEncoding::decode_byte(b0))),
            Self::Utf8 => {
                if b0 < 0x80 {
                    return Ok(Some(char::from(b0)));
                }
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
                let Some(&b1) = slice.get(1) else {
                    return replace_or_err();
                };
                let u0 = if is_be {
                    u16::from_be_bytes([b0, b1])
                } else {
                    u16::from_le_bytes([b0, b1])
                };
                if !(0xD800..=0xDFFF).contains(&u0) {
                    return Ok(char::from_u32(u32::from(u0)));
                }
                if (0xDC00..=0xDFFF).contains(&u0) {
                    return replace_or_err();
                }
                let (Some(&b2), Some(&b3)) = (slice.get(2), slice.get(3)) else {
                    return replace_or_err();
                };
                let u1 = if is_be {
                    u16::from_be_bytes([b2, b3])
                } else {
                    u16::from_le_bytes([b2, b3])
                };
                if let Some(Ok(ch)) = char::decode_utf16([u0, u1]).next() {
                    Ok(Some(ch))
                } else {
                    replace_or_err()
                }
            }
            Self::Utf32Be | Self::Utf32Le => {
                let (Some(&b1), Some(&b2), Some(&b3)) = (slice.get(1), slice.get(2), slice.get(3)) else {
                    return replace_or_err();
                };
                let is_be = matches!(self, Self::Utf32Be);
                let cp = if is_be {
                    u32::from_be_bytes([b0, b1, b2, b3])
                } else {
                    u32::from_le_bytes([b0, b1, b2, b3])
                };
                if let Some(ch) = char::from_u32(cp) {
                    Ok(Some(ch))
                } else {
                    replace_or_err()
                }
            }
            _ => {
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
    /// # Errors
    /// Returns [`EncodingError::AllocationFailed`] if `out` cannot reserve the required bytes.
    pub fn encode_into(self, text: &str, out: &mut Vec<u8>) -> EncodingResult<()> {
        if self.is_utf8() || (text.is_ascii() && self.is_ascii_superset()) {
            return error::try_extend_from_slice(out, text.as_bytes());
        }
        let encoded = self.encode_text_string(text);
        error::try_extend_from_slice(out, &encoded)
    }

    /// Decodes raw bytes into a Unicode `String` according to this encoding.
    ///
    /// # Errors
    /// Returns [`EncodingError`] if strict decoding or heap reservation fails.
    #[inline]
    pub fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        Encoding::decode_text_bytes(self, bytes)
    }

    /// Encodes a Unicode text string into raw bytes according to this encoding.
    #[inline]
    #[must_use]
    pub fn encode_text_string(&self, s: &str) -> Vec<u8> {
        Encoding::encode_text_string(self, s)
    }
}

impl AsRef<str> for EncodingKind {
    /// Borrows the canonical encoding name as `&str`.
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl core::fmt::Display for EncodingKind {
    /// Formats the encoding using its canonical name (`EncodingKind::as_str`).
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EncodingKind {
    type Err = EncodingError;

    /// Parses a string slice strictly into [`EncodingKind`].
    #[inline]
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_name(s)
    }
}

impl TryFrom<&str> for EncodingKind {
    type Error = EncodingError;

    /// Converts a string slice strictly into [`EncodingKind`].
    #[inline]
    fn try_from(s: &str) -> Result<Self, Self::Error> {
        Self::parse_name(s)
    }
}

impl Encoding for EncodingKind {
    #[inline]
    fn name(&self) -> &str {
        self.as_str()
    }

    #[inline]
    fn decode_text_bytes(&self, bytes: &[u8]) -> EncodingResult<String> {
        match self {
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

    #[inline]
    fn decode_text_bytes_with_offsets(&self, bytes: &[u8]) -> (String, Vec<usize>) {
        match self {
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

    #[inline]
    fn encode_text_string(&self, text: &str) -> Vec<u8> {
        match self {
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

    #[inline]
    fn find_unmappable_char(&self, text: &str) -> Option<char> {
        match self {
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

    #[inline]
    fn has_malformed_input(&self, bytes: &[u8]) -> bool {
        match self {
            Self::Utf8 => Utf8Encoding.has_malformed_input(bytes),
            Self::Ascii => bytes.iter().any(|&b| b >= 0x80),
            Self::Cp1252 => Cp1252Encoding::has_malformed_bytes(bytes),
            Self::Utf16Be => utf16::utf16_has_malformed(bytes, true),
            Self::Utf16Le => utf16::utf16_has_malformed(bytes, false),
            Self::Utf32Be => utf32::utf32_has_malformed(bytes, true),
            Self::Utf32Le => utf32::utf32_has_malformed(bytes, false),
            _ => false,
        }
    }

    #[inline]
    fn char_bits(&self) -> Option<usize> {
        Self::char_bits(self)
    }

    #[inline]
    fn unit_bits(&self) -> usize {
        Self::unit_bits(self)
    }

    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
        Self::mandatory_alignment_bits(self)
    }

    #[inline]
    fn is_variable_width(&self) -> bool {
        Self::is_variable_width(self)
    }

    #[inline]
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        match self {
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
            _ => Some(self.decode_sub_byte_char(code)),
        }
    }

    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        match self {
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
            _ => core::char::from_u32(code as u32).unwrap_or('?'),
        }
    }

    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        match self {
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
            _ => self.char_bits().map(|_| ch as u64),
        }
    }

    #[inline]
    fn sub_byte_replacement_code(&self) -> u64 {
        match self {
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => 29,
            Self::Icao => 32,
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => 0x1F,
            Self::Packed7Bit => 0x3F,
            _ => 0,
        }
    }
}

/// Decodes raw bytes into a Unicode `String` according to a typed [`EncodingKind`].
///
/// # Errors
/// Returns [`EncodingError`] if strict decoding or heap allocation fails.
#[inline]
pub fn decode_text_bytes(bytes: &[u8], encoding: impl Borrow<EncodingKind>) -> EncodingResult<String> {
    encoding.borrow().decode_text_bytes(bytes)
}

/// Encodes a Unicode string into raw bytes according to a typed [`EncodingKind`].
#[inline]
#[must_use]
pub fn encode_text_string(text: &str, encoding: impl Borrow<EncodingKind>) -> Vec<u8> {
    encoding.borrow().encode_text_string(text)
}

/// Returns the first character of `text` that `encoding` cannot represent, if any.
#[must_use]
#[inline]
pub fn find_unmappable_char(text: &str, encoding: impl Borrow<EncodingKind>) -> Option<char> {
    Encoding::find_unmappable_char(encoding.borrow(), text)
}

/// Decodes raw bytes into a Unicode `String` while tracking 0-based source byte offsets.
#[must_use]
#[inline]
pub fn decode_text_bytes_with_offsets(
    bytes: &[u8],
    encoding: impl Borrow<EncodingKind>,
) -> (String, Vec<usize>) {
    Encoding::decode_text_bytes_with_offsets(encoding.borrow(), bytes)
}

/// Returns `true` when `bytes` contains malformed sequences for `encoding`.
#[must_use]
#[inline]
pub fn has_malformed_input(bytes: &[u8], encoding: impl Borrow<EncodingKind>) -> bool {
    Encoding::has_malformed_input(encoding.borrow(), bytes)
}

/// Returns the number of bits per character code unit if `encoding` uses sub-byte/packed widths.
#[must_use]
#[inline]
pub fn encoding_char_bits(encoding: impl Borrow<EncodingKind>) -> Option<usize> {
    encoding.borrow().char_bits()
}

/// Returns the encoding code-unit width in bits (`1`, `8`, `16`, or `32`).
#[must_use]
#[inline]
pub fn encoding_unit_bits(encoding: impl Borrow<EncodingKind>) -> usize {
    encoding.borrow().unit_bits()
}

/// Returns the character bit width for an encoding (`char_bits()` for sub-byte/packed,
/// otherwise `unit_bits()`), for `dfdl:lengthUnits="characters"` arithmetic.
#[must_use]
#[inline]
pub fn encoding_char_width_bits(encoding: impl Borrow<EncodingKind>) -> usize {
    encoding.borrow().char_width_bits()
}

/// Returns the Mandatory Text Alignment (MTA) in bits for a given character set encoding.
#[must_use]
#[inline]
pub fn encoding_mandatory_alignment_bits(encoding: impl Borrow<EncodingKind>) -> usize {
    encoding.borrow().mandatory_alignment_bits()
}

/// Returns the inherent [`EncodingBitOrder`] required by `encoding`, if any.
#[must_use]
#[inline]
pub fn encoding_required_bit_order(
    encoding: impl Borrow<EncodingKind>,
) -> Option<EncodingBitOrder> {
    encoding.borrow().required_bit_order()
}

/// Lossily decodes an integer code point into a `char` for sub-byte encodings.
#[must_use]
#[inline]
pub fn decode_sub_byte_char(code: u64, encoding: impl Borrow<EncodingKind>) -> char {
    Encoding::decode_sub_byte_char(encoding.borrow(), code)
}

/// Strictly decodes an integer code point for sub-byte encodings (`None` if unmapped).
#[must_use]
#[inline]
pub fn decode_sub_byte_char_strict(code: u64, encoding: impl Borrow<EncodingKind>) -> Option<char> {
    Encoding::decode_sub_byte_char_strict(encoding.borrow(), code)
}

/// Strictly maps a character to its integer code in a sub-byte encoding (`None` if unmappable).
#[must_use]
#[inline]
pub fn strict_sub_byte_code(ch: char, encoding: impl Borrow<EncodingKind>) -> Option<u64> {
    Encoding::strict_sub_byte_code(encoding.borrow(), ch)
}

/// Returns the replacement code used in place of an unmappable character
/// under `dfdl:encodingErrorPolicy="replace"`.
#[must_use]
#[inline]
pub fn sub_byte_replacement_code(encoding: impl Borrow<EncodingKind>) -> u64 {
    Encoding::sub_byte_replacement_code(encoding.borrow())
}

/// Encodes a character into its `(code, bit_width)` pair for sub-byte encodings.
#[must_use]
#[inline]
pub fn encode_sub_byte_char(
    ch: char,
    encoding: impl Borrow<EncodingKind>,
) -> Option<(u64, usize)> {
    Encoding::encode_sub_byte_char(encoding.borrow(), ch)
}

/// Returns `true` if `encoding` is a variable-width character encoding (such as UTF-8).
#[must_use]
#[inline]
pub fn is_variable_width_encoding(encoding: impl Borrow<EncodingKind>) -> bool {
    encoding.borrow().is_variable_width()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn test_encoding_kind_is_copy_and_parses_strictly() {
        let utf8 = EncodingKind::parse_name("UTF-8").unwrap();
        let copy_utf8: EncodingKind = utf8;
        assert_eq!(utf8, copy_utf8);
        assert!(core::mem::size_of::<EncodingKind>() <= 24);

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
        assert!(matches!(
            EncodingKind::parse_name("CUSTOM_ENC"),
            Err(EncodingError::UnknownEncoding(ref s)) if s == "CUSTOM_ENC"
        ));
        assert_eq!(EncodingKind::try_parse_name("CUSTOM_ENC"), None);
        assert_eq!(EncodingKind::try_parse_name("   "), None);

        assert_eq!(utf8.unit_bits(), 8);
        assert_eq!(utf8.mandatory_alignment_bits(), 8);
        assert!(utf8.is_variable_width());
        assert_eq!(utf8.char_bits(), None);

        let sub = EncodingKind::Bits;
        assert_eq!(sub.unit_bits(), 1);
        assert_eq!(sub.mandatory_alignment_bits(), 1);
        assert_eq!(sub.char_bits(), Some(1));
    }

    #[test]
    fn test_capabilities_compatibility_peek_and_encode_into() {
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

        assert_eq!(EncodingKind::Utf8.code_unit_bytes(), Some(1));
        assert_eq!(EncodingKind::Utf16Le.code_unit_bytes(), Some(2));
        assert_eq!(EncodingKind::Utf32Be.code_unit_bytes(), Some(4));
        assert_eq!(EncodingKind::Packed7Bit.code_unit_bytes(), None);

        assert!(EncodingKind::Iso8859_1.is_compatible_with(EncodingKind::Iso8859_1));
        assert!(!EncodingKind::Iso8859_1.is_compatible_with(EncodingKind::Cp1252));
        assert!(
            EncodingKind::parse_name("IBM037")
                .unwrap()
                .is_compatible_with(EncodingKind::parse_name("CP037").unwrap())
        );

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

        let mut buf = Vec::new();
        EncodingKind::Iso8859_1.encode_into("abc", &mut buf).unwrap();
        EncodingKind::Iso8859_13.encode_into("Ą", &mut buf).unwrap();
        assert_eq!(buf, vec![b'a', b'b', b'c', 0xC0]);
    }

    #[test]
    fn test_packed_5bit_mapping() {
        let enc = EncodingKind::Packed5Bit;
        assert_eq!(decode_sub_byte_char(0, enc), '0');
        assert_eq!(decode_sub_byte_char(8, enc), 'A');
        assert_eq!(decode_sub_byte_char(16, enc), 'J');
        assert_eq!(decode_sub_byte_char(31, enc), 'Z');
        assert_eq!(encode_sub_byte_char('K', enc), Some((17, 5)));
        assert_eq!(encode_sub_byte_char('O', enc), Some((0, 5)));
        assert_eq!(encode_sub_byte_char('i', enc), Some((1, 5)));
        assert_eq!(encode_sub_byte_char('!', enc), Some((29, 5)));
        for code in 0..32u64 {
            let ch = decode_sub_byte_char(code, enc);
            assert_eq!(encode_sub_byte_char(ch, enc), Some((code, 5)));
        }
    }

    #[test]
    fn test_sub_byte_strict_and_replacement() {
        assert_eq!(strict_sub_byte_code('\u{A3}', EncodingKind::Packed7Bit), None);
        assert_eq!(strict_sub_byte_code('B', EncodingKind::Packed7Bit), Some(0x42));
        assert_eq!(strict_sub_byte_code('9', EncodingKind::OctalLsbf), None);
        assert_eq!(strict_sub_byte_code('7', EncodingKind::OctalLsbf), Some(7));
        assert_eq!(strict_sub_byte_code('g', EncodingKind::HexLsbf), None);
        assert_eq!(strict_sub_byte_code('a', EncodingKind::Packed6Bit), None);
        assert_eq!(strict_sub_byte_code('!', EncodingKind::Packed5BitLsbf), None);
        assert_eq!(sub_byte_replacement_code(EncodingKind::Packed7Bit), 0x3F);
        assert_eq!(sub_byte_replacement_code(EncodingKind::Packed6Bit), 0x1F);
        assert_eq!(sub_byte_replacement_code(EncodingKind::OctalLsbf), 0);
        assert_eq!(
            encode_sub_byte_char('\u{A3}', EncodingKind::Packed7Bit),
            Some((0x3F, 7))
        );
    }

    #[test]
    fn test_packed_6bit_table_round_trip() {
        let enc = EncodingKind::Packed6Bit;
        assert_eq!(decode_sub_byte_char(1, enc), 'A');
        assert_eq!(decode_sub_byte_char(0x1F, enc), '_');
        assert_eq!(decode_sub_byte_char(0x20, enc), ' ');
        for code in 0..64u64 {
            let ch = decode_sub_byte_char(code, enc);
            assert_eq!(strict_sub_byte_code(ch, enc), Some(code));
        }
    }

    #[test]
    fn test_find_unmappable_char_byte_encodings() {
        assert_eq!(find_unmappable_char("a\u{A3}", EncodingKind::Ascii), Some('\u{A3}'));
        assert_eq!(find_unmappable_char("a\u{A3}", EncodingKind::Iso8859_1), None);
        assert_eq!(find_unmappable_char("a\u{20AC}", EncodingKind::Iso8859_1), Some('\u{20AC}'));
        assert_eq!(find_unmappable_char("a\u{20AC}", EncodingKind::Utf8), None);
        assert_eq!(find_unmappable_char("a", EncodingKind::Ebcdic), None);
        assert_eq!(find_unmappable_char("\u{20AC}", EncodingKind::Ebcdic), Some('\u{20AC}'));
        assert_eq!(encode_text_string("\u{20AC}", EncodingKind::Iso8859_1), [b'?']);
        assert_eq!(encode_text_string("\u{A3}", EncodingKind::Ascii), [b'?']);
    }

    #[test]
    fn test_iso_8859_13_roundtrip() {
        let text = "Ą1234567";
        let encoded = encode_text_string(text, EncodingKind::Iso8859_13);
        assert_eq!(encoded, [0xC0, b'1', b'2', b'3', b'4', b'5', b'6', b'7']);
        let decoded = decode_text_bytes(&encoded, EncodingKind::Iso8859_13).unwrap();
        assert_eq!(decoded, text);
        assert_eq!(find_unmappable_char(text, EncodingKind::Iso8859_13), None);
        assert_eq!(find_unmappable_char("€", EncodingKind::Iso8859_13), Some('€'));
    }

    #[test]
    fn test_utf8_lossy_with_offsets() {
        let valid = b"hello";
        let (s, off) = decode_text_bytes_with_offsets(valid, EncodingKind::Utf8);
        assert_eq!(s, "hello");
        assert_eq!(off, vec![0, 1, 2, 3, 4, 5]);

        let invalid = b"hello\xFFworld";
        assert!(has_malformed_input(invalid, EncodingKind::Utf8));
        let (s2, off2) = decode_text_bytes_with_offsets(invalid, EncodingKind::Utf8);
        assert_eq!(s2, "hello\u{FFFD}world");
        assert_eq!(off2, vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    }

    #[test]
    fn test_wave_pu6_encoding_name_strict_and_unsignaled() {
        assert_eq!(EncodingKind::unsignaled_utf_bits("UCS-2"), 16);
        assert_eq!(EncodingKind::unsignaled_utf_bits("UTF16"), 16);
        assert_eq!(EncodingKind::unsignaled_utf_bits("UCS-4"), 32);
        assert_eq!(EncodingKind::unsignaled_utf_bits("UTF32"), 32);
        assert_eq!(
            EncodingKind::parse_name_with_byte_order("UCS-2", EncodingByteOrder::LittleEndian),
            Ok(EncodingKind::Utf16Le)
        );
        assert_eq!(
            EncodingKind::parse_name_with_byte_order("UCS-4", EncodingByteOrder::LittleEndian),
            Ok(EncodingKind::Utf32Le)
        );
        assert!(EncodingKind::parse_name("X-BOGUS-HEX").is_err());
        assert!(EncodingKind::parse_name("FOO-BITS").is_err());
        assert!(EncodingKind::parse_name("X-DFDL-UNKNOWN").is_err());
        assert_eq!(EncodingKind::try_parse_name("X-DFDL-UNKNOWN"), None);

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
        assert_eq!(EncodingKind::Hex.required_bit_order(), None);
    }
}
