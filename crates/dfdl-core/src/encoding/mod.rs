//! DFDL Character Encoding Engine.
//!
//! Conforms to DFDL 1.0 Specification §11 (`dfdl:encoding`).
//!
//! Provides the [`Encoding`] trait, standard and sub-byte encoding handlers,
//! and the [`EncodingKind`] enum for typed character set representation.
//!
//! Normative reference: [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134), [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135), [DFDL 1.0 Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252).

extern crate alloc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::str::FromStr;

use crate::error::DFDLResult;

pub mod ascii;
pub mod custom;
pub mod ebcdic;
pub mod iso8859_1;
pub mod iso8859_13;
pub mod sub_byte;
pub mod traits;
pub mod utf16;
pub mod utf32;
pub mod utf8;

pub use ascii::AsciiEncoding;
pub use custom::CustomEncoding;
pub use ebcdic::EbcdicEncoding;
pub use iso8859_1::{Cp1252Encoding, Iso8859_1Encoding};
pub use iso8859_13::Iso8859_13Encoding;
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

/// Static singleton for UTF-16 Big-Endian encoding.
pub static UTF_16_BE: Utf16Encoding = Utf16Encoding::BE;
/// Static singleton for UTF-16 Little-Endian encoding.
pub static UTF_16_LE: Utf16Encoding = Utf16Encoding::LE;
/// Static singleton for UTF-32 Big-Endian encoding.
pub static UTF_32_BE: Utf32Encoding = Utf32Encoding::BE;
/// Static singleton for UTF-32 Little-Endian encoding.
pub static UTF_32_LE: Utf32Encoding = Utf32Encoding::LE;

/// DFDL character encoding enumeration.
///
/// Enumerates all standard, packed, sub-byte, and custom DFDL encodings.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EncodingKind {
    /// UTF-8 variable-length encoding.
    Utf8,
    /// UTF-16 Big-Endian encoding.
    Utf16Be,
    /// UTF-16 Little-Endian encoding.
    Utf16Le,
    /// UTF-32 Big-Endian encoding.
    Utf32Be,
    /// UTF-32 Little-Endian encoding.
    Utf32Le,
    /// US-ASCII 7-bit character encoding.
    Ascii,
    /// ISO-8859-1 (Latin-1) 8-bit character encoding.
    Iso8859_1,
    /// Windows-1252 (`0x80..=0x9F` printable codepage over Latin-1).
    Cp1252,
    /// ISO-8859-13 (Latin-7) 8-bit character encoding.
    Iso8859_13,
    /// EBCDIC (IBM037 / CP037) character encoding.
    Ebcdic,
    /// 1-bit binary character encoding ('0' or '1').
    Bits,
    /// 1-bit binary character encoding ('0' or '1'), inherently MSB-first.
    BitsMsbf,
    /// 1-bit binary character encoding ('0' or '1'), inherently LSB-first.
    BitsLsbf,
    /// 2-bit base4 character encoding ('0'..'3').
    Base4,
    /// 2-bit base4 character encoding ('0'..'3'), inherently MSB-first.
    Base4Msbf,
    /// 2-bit base4 character encoding ('0'..'3'), inherently LSB-first.
    Base4Lsbf,
    /// 3-bit octal character encoding ('0'..'7').
    Octal,
    /// 3-bit octal character encoding ('0'..'7'), inherently MSB-first.
    OctalMsbf,
    /// 3-bit octal character encoding ('0'..'7'), inherently LSB-first.
    OctalLsbf,
    /// 4-bit hexadecimal character encoding ('0'..'F').
    Hex,
    /// 4-bit hexadecimal character encoding ('0'..'F'), inherently MSB-first.
    HexMsbf,
    /// 4-bit hexadecimal character encoding ('0'..'F'), inherently LSB-first.
    HexLsbf,
    /// 5-bit packed character encoding.
    Packed5Bit,
    /// 5-bit packed character encoding, inherently MSB-first.
    Packed5BitMsbf,
    /// 5-bit packed character encoding, inherently LSB-first.
    Packed5BitLsbf,
    /// 6-bit packed ASCII character encoding.
    Packed6Bit,
    /// 6-bit packed ASCII character encoding (inherently MSB-first).
    Packed6BitMsbf,
    /// 6-bit packed ASCII character encoding (inherently LSB-first).
    Packed6BitLsbf,
    /// 6-bit ICAO character encoding.
    Icao,
    /// 7-bit packed ASCII character encoding.
    Packed7Bit,
    /// 8-bit packed character encoding.
    Packed8Bit,
    /// 8-bit packed character encoding (inherently MSB-first).
    Packed8BitMsbf,
    /// 8-bit packed character encoding (inherently LSB-first).
    Packed8BitLsbf,
    /// 8-bit packed reverse (bitwise inverted) character encoding.
    Packed8BitReverse,
    /// DFI 746/747/336 aviation field character encoding.
    DfiAlpha {
        /// Number of bits per code unit.
        bit_width: usize,
        /// Lookup table variant.
        table: DfiTable,
    },
    /// DFI-264-DUI-001 aviation field character encoding.
    Dfi264Dui001 {
        /// Number of bits per code unit.
        bit_width: usize,
    },
    /// DFI-1661-DUI-001 aviation field character encoding.
    Dfi1661Dui001 {
        /// Number of bits per code unit.
        bit_width: usize,
    },
    /// Custom or user-defined DFDL encoding.
    Custom(String),
}

impl Default for EncodingKind {
    #[inline]
    fn default() -> Self {
        Self::Utf8
    }
}

impl EncodingKind {
    /// Parses an encoding name string into an [`EncodingKind`].
    #[must_use]
    pub fn parse_name(encoding: &str) -> Self {
        let enc = encoding.trim();
        if enc.eq_ignore_ascii_case("UTF-8") || enc.eq_ignore_ascii_case("UTF8") {
            return Self::Utf8;
        }
        if enc.eq_ignore_ascii_case("ASCII")
            || enc.eq_ignore_ascii_case("US-ASCII")
            || enc.eq_ignore_ascii_case("ASCII-7")
            || enc.eq_ignore_ascii_case("ASCII7")
        {
            return Self::Ascii;
        }
        if enc.eq_ignore_ascii_case("ISO-8859-1")
            || enc.eq_ignore_ascii_case("ISO8859-1")
            || enc.eq_ignore_ascii_case("ISO-8859_1")
            || enc.eq_ignore_ascii_case("LATIN1")
            || enc.eq_ignore_ascii_case("LATIN-1")
        {
            return Self::Iso8859_1;
        }
        if enc.eq_ignore_ascii_case("CP1252") || enc.eq_ignore_ascii_case("WINDOWS-1252") {
            return Self::Cp1252;
        }
        if enc.eq_ignore_ascii_case("ISO-8859-13")
            || enc.eq_ignore_ascii_case("LATIN7")
            || enc.eq_ignore_ascii_case("LATIN-7")
        {
            return Self::Iso8859_13;
        }
        if enc.eq_ignore_ascii_case("UTF-16")
            || enc.eq_ignore_ascii_case("UTF16")
            || enc.eq_ignore_ascii_case("UTF-16BE")
            || enc.eq_ignore_ascii_case("UTF16BE")
            || enc.eq_ignore_ascii_case("UCS-2")
            || enc.eq_ignore_ascii_case("UCS-2BE")
        {
            return Self::Utf16Be;
        }
        if enc.eq_ignore_ascii_case("UTF-16LE")
            || enc.eq_ignore_ascii_case("UTF16LE")
            || enc.eq_ignore_ascii_case("UCS-2LE")
        {
            return Self::Utf16Le;
        }
        if enc.eq_ignore_ascii_case("UTF-32")
            || enc.eq_ignore_ascii_case("UTF32")
            || enc.eq_ignore_ascii_case("UTF-32BE")
            || enc.eq_ignore_ascii_case("UTF32BE")
            || enc.eq_ignore_ascii_case("UCS-4")
            || enc.eq_ignore_ascii_case("UCS-4BE")
        {
            return Self::Utf32Be;
        }
        if enc.eq_ignore_ascii_case("UTF-32LE")
            || enc.eq_ignore_ascii_case("UTF32LE")
            || enc.eq_ignore_ascii_case("UCS-4LE")
        {
            return Self::Utf32Le;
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
            return Self::Ebcdic;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST-REVERSE")
            || enc.eq_ignore_ascii_case("X-DFDL-ISO-88591-8-BIT-PACKED-LSB-FIRST-REVERSE")
        {
            return Self::Packed8BitReverse;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-ISO-88591-8-BIT-PACKED-MSB-FIRST")
            || enc.eq_ignore_ascii_case("X-DFDL-ISO-8859-1-8-BIT-PACKED-MSB-FIRST")
        {
            return Self::Packed8BitMsbf;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-ISO-88591-8-BIT-PACKED-LSB-FIRST")
            || enc.eq_ignore_ascii_case("X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST")
        {
            return Self::Packed8BitLsbf;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-8-BIT-PACKED") {
            return Self::Packed8Bit;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-US-ASCII-7-BIT-PACKED")
            || enc.eq_ignore_ascii_case("X-DFDL-US-ASCII-7-BIT-PACKED.")
        {
            return Self::Packed7Bit;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-US-ASCII-6-BIT-PACKED-MSB-FIRST") {
            return Self::Packed6BitMsbf;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-US-ASCII-6-BIT-PACKED-LSB-FIRST") {
            return Self::Packed6BitLsbf;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-US-ASCII-6-BIT-PACKED")
            || enc.eq_ignore_ascii_case("X-DFDL-6-BIT")
        {
            return Self::Packed6Bit;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-ICAO-6-BIT")
            || enc.eq_ignore_ascii_case("X-DFDL-ICAO-6BIT")
            || enc.eq_ignore_ascii_case("X-DFDL-6-BIT-ICAO-AIRCRAFT-ID")
        {
            return Self::Icao;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-5-BIT-PACKED-MSBF") {
            return Self::Packed5BitMsbf;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-5-BIT-PACKED-LSBF") {
            return Self::Packed5BitLsbf;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-5-BIT-PACKED")
            || enc.eq_ignore_ascii_case("X-DFDL-5-BIT-DFI-769-DUI-002")
        {
            return Self::Packed5Bit;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-HEX-MSBF") {
            return Self::HexMsbf;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-HEX-LSBF") {
            return Self::HexLsbf;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-HEX") {
            return Self::Hex;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-OCTAL-MSBF") {
            return Self::OctalMsbf;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-OCTAL-LSBF") {
            return Self::OctalLsbf;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-OCTAL") {
            return Self::Octal;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BASE4-MSBF") {
            return Self::Base4Msbf;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BASE4-LSBF") {
            return Self::Base4Lsbf;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BASE4") {
            return Self::Base4;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BITS-MSBF") {
            return Self::BitsMsbf;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BITS-LSBF") {
            return Self::BitsLsbf;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-BITS") {
            return Self::Bits;
        }
        if enc.eq_ignore_ascii_case("X-DFDL-3-BIT-DFI-336-DUI-001") {
            return Self::DfiAlpha {
                bit_width: 3,
                table: DfiTable::Dfi336Dui001,
            };
        }
        if enc.eq_ignore_ascii_case("X-DFDL-3-BIT-DFI-746-DUI-002") {
            return Self::DfiAlpha {
                bit_width: 3,
                table: DfiTable::Alpha,
            };
        }
        if enc.eq_ignore_ascii_case("X-DFDL-4-BIT-DFI-746-DUI-002") {
            return Self::DfiAlpha {
                bit_width: 4,
                table: DfiTable::Dfi746Bit4,
            };
        }
        if enc.eq_ignore_ascii_case("X-DFDL-6-BIT-DFI-746") {
            return Self::DfiAlpha {
                bit_width: 6,
                table: DfiTable::Alpha,
            };
        }
        if enc.eq_ignore_ascii_case("X-DFDL-3-BIT-DFI-747-DUI-001") {
            return Self::DfiAlpha {
                bit_width: 3,
                table: DfiTable::Dfi747Dui001,
            };
        }
        if enc.eq_ignore_ascii_case("X-DFDL-6-BIT-DFI-264-DUI-001")
            || enc.eq_ignore_ascii_case("X-DFDL-6-BIT-DFI-264.2")
        {
            return Self::Dfi264Dui001 { bit_width: 6 };
        }
        if enc.eq_ignore_ascii_case("X-DFDL-5-BIT-DFI-1661-DUI-001") {
            return Self::Dfi1661Dui001 { bit_width: 5 };
        }
        Self::Custom(enc.to_string())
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
    /// `None` if the name is empty or unrecognized (`EncodingKind::Custom`).
    #[must_use]
    pub fn try_parse_name(encoding: &str) -> Option<Self> {
        if encoding.trim().is_empty() {
            return None;
        }
        match Self::parse_name(encoding) {
            Self::Custom(_) => None,
            known => Some(known),
        }
    }

    /// Parses a DFDL encoding name and applies `byte_order` when endianness is unspecified
    /// (`UTF-16`, `UCS-2`, `UTF-32`, `UCS-4`) per DFDL §11.1.
    #[must_use]
    pub fn parse_name_with_byte_order(
        name: &str,
        byte_order: crate::io::traits::ByteOrder,
    ) -> Self {
        let enc = name.trim();
        let is_le = byte_order == crate::io::traits::ByteOrder::LittleEndian;
        match Self::unsignaled_utf_bits(enc) {
            16 => return if is_le { Self::Utf16Le } else { Self::Utf16Be },
            32 => return if is_le { Self::Utf32Le } else { Self::Utf32Be },
            _ => {}
        }
        Self::parse_name(enc)
    }

    /// Returns the canonical encoding name as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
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
            Self::Custom(s) => s.as_str(),
        }
    }

    /// Returns the inherent bit order required by this encoding, if any (`DFDL §11.3` / `§11.4`).
    #[inline]
    #[must_use]
    pub const fn required_bit_order(&self) -> Option<crate::io::traits::BitOrder> {
        match self {
            Self::Icao
            | Self::Packed6BitMsbf
            | Self::BitsMsbf
            | Self::Base4Msbf
            | Self::OctalMsbf
            | Self::HexMsbf
            | Self::Packed5BitMsbf
            | Self::Packed8BitMsbf => Some(crate::io::traits::BitOrder::MostSignificantBitFirst),
            Self::BitsLsbf
            | Self::Base4Lsbf
            | Self::OctalLsbf
            | Self::HexLsbf
            | Self::Packed5BitLsbf
            | Self::Packed6BitLsbf
            | Self::Packed8BitLsbf
            | Self::Packed8BitReverse => {
                Some(crate::io::traits::BitOrder::LeastSignificantBitFirst)
            }
            _ => None,
        }
    }

    /// Returns `true` if this encoding is inherently MSB-first regardless of `dfdl:bitOrder`.
    #[inline]
    #[must_use]
    pub const fn is_inherently_msbf(&self) -> bool {
        matches!(
            self.required_bit_order(),
            Some(crate::io::traits::BitOrder::MostSignificantBitFirst)
        )
    }

    /// Returns the fixed character width in bits, or `None` for variable-width encodings.
    #[inline]
    #[must_use]
    pub fn char_bits(&self) -> Option<usize> {
        Encoding::char_bits(self)
    }

    /// Returns the alignment/code unit size in bits.
    #[inline]
    #[must_use]
    pub fn unit_bits(&self) -> usize {
        Encoding::unit_bits(self)
    }

    /// Character width in bits for fixed-unit / sub-byte character calculations
    /// (`char_bits()` when sub-byte, otherwise `unit_bits()`).
    #[inline]
    #[must_use]
    pub fn char_width_bits(&self) -> usize {
        self.char_bits().unwrap_or_else(|| self.unit_bits())
    }

    /// Returns the mandatory alignment in bits (MTA).
    #[inline]
    #[must_use]
    pub fn mandatory_alignment_bits(&self) -> usize {
        Encoding::mandatory_alignment_bits(self)
    }

    /// Returns whether this encoding has variable-width characters.
    #[inline]
    #[must_use]
    pub fn is_variable_width(&self) -> bool {
        Encoding::is_variable_width(self)
    }

    /// Returns whether this is a sub-byte encoding (< 8 bits per character).
    #[inline]
    #[must_use]
    pub fn is_sub_byte(&self) -> bool {
        self.char_bits().is_some_and(|cb| cb < 8)
    }

    /// Decodes raw bytes into a String.
    #[inline]
    pub fn decode_text_bytes(&self, bytes: &[u8]) -> DFDLResult<String> {
        Encoding::decode_text_bytes(self, bytes)
    }

    /// Encodes a text string into bytes according to this encoding.
    #[inline]
    #[must_use]
    pub fn encode_text_string(&self, s: &str) -> Vec<u8> {
        Encoding::encode_text_string(self, s)
    }
}

impl AsRef<str> for EncodingKind {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl core::fmt::Display for EncodingKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl FromStr for EncodingKind {
    type Err = core::convert::Infallible;

    #[inline]
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self::parse_name(s))
    }
}

impl From<&str> for EncodingKind {
    #[inline]
    fn from(s: &str) -> Self {
        Self::parse_name(s)
    }
}

impl From<String> for EncodingKind {
    #[inline]
    fn from(s: String) -> Self {
        Self::parse_name(&s)
    }
}

impl From<&String> for EncodingKind {
    #[inline]
    fn from(s: &String) -> Self {
        Self::parse_name(s.as_str())
    }
}

impl Encoding for EncodingKind {
    #[inline]
    fn name(&self) -> &str {
        self.as_str()
    }

    #[inline]
    fn decode_text_bytes(&self, bytes: &[u8]) -> DFDLResult<String> {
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
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => SubByteEncoding::BITS.decode_text_bytes(bytes),
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => SubByteEncoding::BASE4.decode_text_bytes(bytes),
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => SubByteEncoding::OCTAL.decode_text_bytes(bytes),
            Self::Hex | Self::HexMsbf | Self::HexLsbf => SubByteEncoding::HEX.decode_text_bytes(bytes),
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => SubByteEncoding::PACKED_5BIT.decode_text_bytes(bytes),
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => SubByteEncoding::PACKED_6BIT.decode_text_bytes(bytes),
            Self::Icao => SubByteEncoding::ICAO.decode_text_bytes(bytes),
            Self::Packed7Bit => SubByteEncoding::PACKED_7BIT.decode_text_bytes(bytes),
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => SubByteEncoding::PACKED_8BIT.decode_text_bytes(bytes),
            Self::Packed8BitReverse => SubByteEncoding::PACKED_8BIT_REVERSE.decode_text_bytes(bytes),
            Self::DfiAlpha { bit_width, table } => SubByteEncoding { variant: SubByteVariant::DfiAlpha { bit_width: *bit_width, table: *table } }.decode_text_bytes(bytes),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding { variant: SubByteVariant::Dfi264Dui001 { bit_width: *bit_width } }.decode_text_bytes(bytes),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding { variant: SubByteVariant::Dfi1661Dui001 { bit_width: *bit_width } }.decode_text_bytes(bytes),
            Self::Custom(name) => CustomEncoding::new(name.clone()).decode_text_bytes(bytes),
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
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => SubByteEncoding::BITS.decode_text_bytes_with_offsets(bytes),
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => SubByteEncoding::BASE4.decode_text_bytes_with_offsets(bytes),
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => SubByteEncoding::OCTAL.decode_text_bytes_with_offsets(bytes),
            Self::Hex | Self::HexMsbf | Self::HexLsbf => SubByteEncoding::HEX.decode_text_bytes_with_offsets(bytes),
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => SubByteEncoding::PACKED_5BIT.decode_text_bytes_with_offsets(bytes),
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => SubByteEncoding::PACKED_6BIT.decode_text_bytes_with_offsets(bytes),
            Self::Icao => SubByteEncoding::ICAO.decode_text_bytes_with_offsets(bytes),
            Self::Packed7Bit => SubByteEncoding::PACKED_7BIT.decode_text_bytes_with_offsets(bytes),
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => SubByteEncoding::PACKED_8BIT.decode_text_bytes_with_offsets(bytes),
            Self::Packed8BitReverse => SubByteEncoding::PACKED_8BIT_REVERSE.decode_text_bytes_with_offsets(bytes),
            Self::DfiAlpha { bit_width, table } => SubByteEncoding { variant: SubByteVariant::DfiAlpha { bit_width: *bit_width, table: *table } }.decode_text_bytes_with_offsets(bytes),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding { variant: SubByteVariant::Dfi264Dui001 { bit_width: *bit_width } }.decode_text_bytes_with_offsets(bytes),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding { variant: SubByteVariant::Dfi1661Dui001 { bit_width: *bit_width } }.decode_text_bytes_with_offsets(bytes),
            Self::Custom(name) => CustomEncoding::new(name.clone()).decode_text_bytes_with_offsets(bytes),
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
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => SubByteEncoding::BITS.encode_text_string(text),
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => SubByteEncoding::BASE4.encode_text_string(text),
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => SubByteEncoding::OCTAL.encode_text_string(text),
            Self::Hex | Self::HexMsbf | Self::HexLsbf => SubByteEncoding::HEX.encode_text_string(text),
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => SubByteEncoding::PACKED_5BIT.encode_text_string(text),
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => SubByteEncoding::PACKED_6BIT.encode_text_string(text),
            Self::Icao => SubByteEncoding::ICAO.encode_text_string(text),
            Self::Packed7Bit => SubByteEncoding::PACKED_7BIT.encode_text_string(text),
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => SubByteEncoding::PACKED_8BIT.encode_text_string(text),
            Self::Packed8BitReverse => SubByteEncoding::PACKED_8BIT_REVERSE.encode_text_string(text),
            Self::DfiAlpha { bit_width, table } => SubByteEncoding { variant: SubByteVariant::DfiAlpha { bit_width: *bit_width, table: *table } }.encode_text_string(text),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding { variant: SubByteVariant::Dfi264Dui001 { bit_width: *bit_width } }.encode_text_string(text),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding { variant: SubByteVariant::Dfi1661Dui001 { bit_width: *bit_width } }.encode_text_string(text),
            Self::Custom(name) => CustomEncoding::new(name.clone()).encode_text_string(text),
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
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => SubByteEncoding::BITS.find_unmappable_char(text),
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => SubByteEncoding::BASE4.find_unmappable_char(text),
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => SubByteEncoding::OCTAL.find_unmappable_char(text),
            Self::Hex | Self::HexMsbf | Self::HexLsbf => SubByteEncoding::HEX.find_unmappable_char(text),
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => SubByteEncoding::PACKED_5BIT.find_unmappable_char(text),
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => SubByteEncoding::PACKED_6BIT.find_unmappable_char(text),
            Self::Icao => SubByteEncoding::ICAO.find_unmappable_char(text),
            Self::Packed7Bit => SubByteEncoding::PACKED_7BIT.find_unmappable_char(text),
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => SubByteEncoding::PACKED_8BIT.find_unmappable_char(text),
            Self::Packed8BitReverse => SubByteEncoding::PACKED_8BIT_REVERSE.find_unmappable_char(text),
            Self::DfiAlpha { bit_width, table } => SubByteEncoding { variant: SubByteVariant::DfiAlpha { bit_width: *bit_width, table: *table } }.find_unmappable_char(text),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding { variant: SubByteVariant::Dfi264Dui001 { bit_width: *bit_width } }.find_unmappable_char(text),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding { variant: SubByteVariant::Dfi1661Dui001 { bit_width: *bit_width } }.find_unmappable_char(text),
            Self::Custom(name) => CustomEncoding::new(name.clone()).find_unmappable_char(text),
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
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf | Self::Packed8BitReverse => Some(8),
            _ => None,
        }
    }

    #[inline]
    fn unit_bits(&self) -> usize {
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
            _ => 8,
        }
    }

    #[inline]
    fn mandatory_alignment_bits(&self) -> usize {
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
            _ => 8,
        }
    }

    #[inline]
    fn is_variable_width(&self) -> bool {
        match self {
            Self::Utf8 => true,
            Self::Custom(ref s) => {
                let lower = s.to_ascii_lowercase();
                let norm = lower.replace(['-', '_'], "");
                norm == "utf8"
                    || norm.starts_with("gb18030")
                    || norm.starts_with("shiftjis")
                    || norm.starts_with("euc")
            }
            _ => false,
        }
    }

    #[inline]
    fn decode_sub_byte_char_strict(&self, code: u64) -> Option<char> {
        match self {
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => SubByteEncoding::BITS.decode_sub_byte_char_strict(code),
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => SubByteEncoding::BASE4.decode_sub_byte_char_strict(code),
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => SubByteEncoding::OCTAL.decode_sub_byte_char_strict(code),
            Self::Hex | Self::HexMsbf | Self::HexLsbf => SubByteEncoding::HEX.decode_sub_byte_char_strict(code),
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => SubByteEncoding::PACKED_5BIT.decode_sub_byte_char_strict(code),
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => SubByteEncoding::PACKED_6BIT.decode_sub_byte_char_strict(code),
            Self::Icao => SubByteEncoding::ICAO.decode_sub_byte_char_strict(code),
            Self::Packed7Bit => SubByteEncoding::PACKED_7BIT.decode_sub_byte_char_strict(code),
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => SubByteEncoding::PACKED_8BIT.decode_sub_byte_char_strict(code),
            Self::Packed8BitReverse => SubByteEncoding::PACKED_8BIT_REVERSE.decode_sub_byte_char_strict(code),
            Self::DfiAlpha { bit_width, table } => SubByteEncoding { variant: SubByteVariant::DfiAlpha { bit_width: *bit_width, table: *table } }.decode_sub_byte_char_strict(code),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding { variant: SubByteVariant::Dfi264Dui001 { bit_width: *bit_width } }.decode_sub_byte_char_strict(code),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding { variant: SubByteVariant::Dfi1661Dui001 { bit_width: *bit_width } }.decode_sub_byte_char_strict(code),
            _ => Some(self.decode_sub_byte_char(code)),
        }
    }

    #[inline]
    fn decode_sub_byte_char(&self, code: u64) -> char {
        match self {
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => SubByteEncoding::BITS.decode_sub_byte_char(code),
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => SubByteEncoding::BASE4.decode_sub_byte_char(code),
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => SubByteEncoding::OCTAL.decode_sub_byte_char(code),
            Self::Hex | Self::HexMsbf | Self::HexLsbf => SubByteEncoding::HEX.decode_sub_byte_char(code),
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => SubByteEncoding::PACKED_5BIT.decode_sub_byte_char(code),
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => SubByteEncoding::PACKED_6BIT.decode_sub_byte_char(code),
            Self::Icao => SubByteEncoding::ICAO.decode_sub_byte_char(code),
            Self::Packed7Bit => SubByteEncoding::PACKED_7BIT.decode_sub_byte_char(code),
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => SubByteEncoding::PACKED_8BIT.decode_sub_byte_char(code),
            Self::Packed8BitReverse => SubByteEncoding::PACKED_8BIT_REVERSE.decode_sub_byte_char(code),
            Self::DfiAlpha { bit_width, table } => SubByteEncoding { variant: SubByteVariant::DfiAlpha { bit_width: *bit_width, table: *table } }.decode_sub_byte_char(code),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding { variant: SubByteVariant::Dfi264Dui001 { bit_width: *bit_width } }.decode_sub_byte_char(code),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding { variant: SubByteVariant::Dfi1661Dui001 { bit_width: *bit_width } }.decode_sub_byte_char(code),
            _ => core::char::from_u32(code as u32).unwrap_or('?'),
        }
    }

    #[inline]
    fn strict_sub_byte_code(&self, ch: char) -> Option<u64> {
        match self {
            Self::Bits | Self::BitsMsbf | Self::BitsLsbf => SubByteEncoding::BITS.strict_sub_byte_code(ch),
            Self::Base4 | Self::Base4Msbf | Self::Base4Lsbf => SubByteEncoding::BASE4.strict_sub_byte_code(ch),
            Self::Octal | Self::OctalMsbf | Self::OctalLsbf => SubByteEncoding::OCTAL.strict_sub_byte_code(ch),
            Self::Hex | Self::HexMsbf | Self::HexLsbf => SubByteEncoding::HEX.strict_sub_byte_code(ch),
            Self::Packed5Bit | Self::Packed5BitMsbf | Self::Packed5BitLsbf => SubByteEncoding::PACKED_5BIT.strict_sub_byte_code(ch),
            Self::Packed6Bit | Self::Packed6BitMsbf | Self::Packed6BitLsbf => SubByteEncoding::PACKED_6BIT.strict_sub_byte_code(ch),
            Self::Icao => SubByteEncoding::ICAO.strict_sub_byte_code(ch),
            Self::Packed7Bit => SubByteEncoding::PACKED_7BIT.strict_sub_byte_code(ch),
            Self::Packed8Bit | Self::Packed8BitMsbf | Self::Packed8BitLsbf => SubByteEncoding::PACKED_8BIT.strict_sub_byte_code(ch),
            Self::Packed8BitReverse => SubByteEncoding::PACKED_8BIT_REVERSE.strict_sub_byte_code(ch),
            Self::DfiAlpha { bit_width, table } => SubByteEncoding { variant: SubByteVariant::DfiAlpha { bit_width: *bit_width, table: *table } }.strict_sub_byte_code(ch),
            Self::Dfi264Dui001 { bit_width } => SubByteEncoding { variant: SubByteVariant::Dfi264Dui001 { bit_width: *bit_width } }.strict_sub_byte_code(ch),
            Self::Dfi1661Dui001 { bit_width } => SubByteEncoding { variant: SubByteVariant::Dfi1661Dui001 { bit_width: *bit_width } }.strict_sub_byte_code(ch),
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

/// Conversion trait for types that can be resolved into an [`EncodingKind`].
pub trait IntoEncoding {
    /// Converts `self` into an [`EncodingKind`].
    fn into_encoding(self) -> EncodingKind;
}

impl IntoEncoding for EncodingKind {
    #[inline]
    fn into_encoding(self) -> EncodingKind {
        self
    }
}

impl IntoEncoding for &EncodingKind {
    #[inline]
    fn into_encoding(self) -> EncodingKind {
        self.clone()
    }
}

impl IntoEncoding for &str {
    #[inline]
    fn into_encoding(self) -> EncodingKind {
        EncodingKind::parse_name(self)
    }
}

impl IntoEncoding for &String {
    #[inline]
    fn into_encoding(self) -> EncodingKind {
        EncodingKind::parse_name(self.as_str())
    }
}

/// Decodes text bytes into a Unicode [`String`] according to the given encoding.
///
/// # Errors
/// Returns [`crate::error::DFDLError`] if decoding fails under strict error policy.
#[inline]
pub fn decode_text_bytes(bytes: &[u8], encoding: impl IntoEncoding) -> DFDLResult<String> {
    encoding.into_encoding().decode_text_bytes(bytes)
}

/// Encodes a Unicode string into raw bytes according to the given encoding.
#[inline]
pub fn encode_text_string(text: &str, encoding: impl IntoEncoding) -> Vec<u8> {
    encoding.into_encoding().encode_text_string(text)
}

/// Returns the first character of `text` that `encoding` cannot represent, if any.
#[must_use]
#[inline]
pub fn find_unmappable_char(text: &str, encoding: impl IntoEncoding) -> Option<char> {
    encoding.into_encoding().find_unmappable_char(text)
}

/// Decodes text bytes into a Unicode string while tracking source byte offsets.
#[must_use]
#[inline]
pub fn decode_text_bytes_with_offsets(bytes: &[u8], encoding: impl IntoEncoding) -> (String, Vec<usize>) {
    encoding.into_encoding().decode_text_bytes_with_offsets(bytes)
}

/// Returns `true` when `bytes` are not valid for `encoding`.
#[must_use]
#[inline]
pub fn has_malformed_input(bytes: &[u8], encoding: impl IntoEncoding) -> bool {
    encoding.into_encoding().has_malformed_input(bytes)
}

/// Returns the number of bits per character code unit if the encoding uses sub-byte widths.
#[must_use]
#[inline]
pub fn encoding_char_bits(encoding: impl IntoEncoding) -> Option<usize> {
    encoding.into_encoding().char_bits()
}

/// Returns the mandatory character alignment / unit width in bits for the given encoding.
#[must_use]
#[inline]
pub fn encoding_unit_bits(encoding: impl IntoEncoding) -> usize {
    encoding.into_encoding().unit_bits()
}

/// Returns the character bit width for an encoding (`char_bits()` for sub-byte,
/// otherwise `unit_bits()`), for `dfdl:lengthUnits="characters"` arithmetic.
#[must_use]
#[inline]
pub fn encoding_char_width_bits(encoding: impl IntoEncoding) -> usize {
    encoding.into_encoding().char_width_bits()
}

/// Returns the mandatory text alignment in bits for a given character set encoding.
#[must_use]
#[inline]
pub fn encoding_mandatory_alignment_bits(encoding: impl IntoEncoding) -> usize {
    encoding.into_encoding().mandatory_alignment_bits()
}

/// Decodes an integer code point into a character for sub-byte encodings.
#[must_use]
#[inline]
pub fn decode_sub_byte_char(code: u64, encoding: impl IntoEncoding) -> char {
    encoding.into_encoding().decode_sub_byte_char(code)
}

/// Strictly decodes an integer code point for sub-byte encodings (`None` if unmapped).
#[must_use]
#[inline]
pub fn decode_sub_byte_char_strict(code: u64, encoding: impl IntoEncoding) -> Option<char> {
    encoding.into_encoding().decode_sub_byte_char_strict(code)
}

/// Strictly maps a character to its code in a sub-byte encoding (`None` if unmappable).
#[must_use]
#[inline]
pub fn strict_sub_byte_code(ch: char, encoding: impl IntoEncoding) -> Option<u64> {
    encoding.into_encoding().strict_sub_byte_code(ch)
}

/// Code used in place of an unmappable character (encodingErrorPolicy `replace`).
#[must_use]
#[inline]
pub fn sub_byte_replacement_code(encoding: impl IntoEncoding) -> u64 {
    encoding.into_encoding().sub_byte_replacement_code()
}

/// Encodes a character into its integer code point and bit length for sub-byte encodings.
#[must_use]
#[inline]
pub fn encode_sub_byte_char(ch: char, encoding: impl IntoEncoding) -> Option<(u64, usize)> {
    encoding.into_encoding().encode_sub_byte_char(ch)
}

/// Returns true if the encoding is a variable-width character encoding (such as UTF-8).
#[must_use]
#[inline]
pub fn is_variable_width_encoding(encoding: impl IntoEncoding) -> bool {
    encoding.into_encoding().is_variable_width()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn test_encoding_kind_parsing_and_traits() {
        assert_eq!(EncodingKind::parse_name("UTF-8"), EncodingKind::Utf8);
        assert_eq!(EncodingKind::parse_name("US-ASCII"), EncodingKind::Ascii);
        assert_eq!(EncodingKind::parse_name("ISO-8859-1"), EncodingKind::Iso8859_1);
        assert_eq!(EncodingKind::parse_name("UTF-16BE"), EncodingKind::Utf16Be);
        assert_eq!(EncodingKind::parse_name("UTF-16LE"), EncodingKind::Utf16Le);
        assert_eq!(EncodingKind::parse_name("UTF-32BE"), EncodingKind::Utf32Be);
        assert_eq!(EncodingKind::parse_name("UTF-32LE"), EncodingKind::Utf32Le);
        assert_eq!(EncodingKind::parse_name("IBM037"), EncodingKind::Ebcdic);
        assert_eq!(EncodingKind::parse_name("X-DFDL-BITS"), EncodingKind::Bits);
        assert_eq!(EncodingKind::parse_name("X-DFDL-5-BIT-PACKED"), EncodingKind::Packed5Bit);
        assert_eq!(EncodingKind::parse_name("CUSTOM_ENC"), EncodingKind::Custom("CUSTOM_ENC".into()));

        let utf8 = EncodingKind::Utf8;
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
    fn test_packed_5bit_mapping() {
        let enc = "X-DFDL-5-BIT-PACKED";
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
        assert_eq!(strict_sub_byte_code('\u{A3}', "X-DFDL-US-ASCII-7-BIT-PACKED"), None);
        assert_eq!(strict_sub_byte_code('B', "X-DFDL-US-ASCII-7-BIT-PACKED"), Some(0x42));
        assert_eq!(strict_sub_byte_code('9', "X-DFDL-OCTAL-LSBF"), None);
        assert_eq!(strict_sub_byte_code('7', "X-DFDL-OCTAL-LSBF"), Some(7));
        assert_eq!(strict_sub_byte_code('g', "X-DFDL-HEX-LSBF"), None);
        assert_eq!(strict_sub_byte_code('a', "X-DFDL-US-ASCII-6-BIT-PACKED"), None);
        assert_eq!(strict_sub_byte_code('!', "X-DFDL-5-BIT-PACKED-LSBF"), None);
        assert_eq!(sub_byte_replacement_code("X-DFDL-US-ASCII-7-BIT-PACKED"), 0x3F);
        assert_eq!(sub_byte_replacement_code("X-DFDL-US-ASCII-6-BIT-PACKED"), 0x1F);
        assert_eq!(sub_byte_replacement_code("X-DFDL-OCTAL-LSBF"), 0);
        assert_eq!(
            encode_sub_byte_char('\u{A3}', "X-DFDL-US-ASCII-7-BIT-PACKED"),
            Some((0x3F, 7))
        );
    }

    #[test]
    fn test_packed_6bit_table_round_trip() {
        let enc = "X-DFDL-US-ASCII-6-BIT-PACKED";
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
        assert_eq!(find_unmappable_char("a\u{A3}", "US-ASCII"), Some('\u{A3}'));
        assert_eq!(find_unmappable_char("a\u{A3}", "ISO-8859-1"), None);
        assert_eq!(find_unmappable_char("a\u{20AC}", "ISO-8859-1"), Some('\u{20AC}'));
        assert_eq!(find_unmappable_char("a\u{20AC}", "UTF-8"), None);
        assert_eq!(find_unmappable_char("a", "IBM037"), None);
        assert_eq!(find_unmappable_char("\u{20AC}", "IBM037"), Some('\u{20AC}'));
        assert_eq!(encode_text_string("\u{20AC}", "ISO-8859-1"), [b'?']);
        assert_eq!(encode_text_string("\u{A3}", "US-ASCII"), [b'?']);
    }

    #[test]
    fn test_iso_8859_13_roundtrip() {
        let text = "Ą1234567";
        let encoded = encode_text_string(text, "ISO-8859-13");
        assert_eq!(encoded, [0xC0, b'1', b'2', b'3', b'4', b'5', b'6', b'7']);
        let decoded = decode_text_bytes(&encoded, "ISO-8859-13").unwrap();
        assert_eq!(decoded, text);
        assert_eq!(find_unmappable_char(text, "ISO-8859-13"), None);
        assert_eq!(find_unmappable_char("€", "ISO-8859-13"), Some('€'));
    }

    #[test]
    fn test_utf8_lossy_with_offsets() {
        let valid = b"hello";
        let (s, off) = decode_text_bytes_with_offsets(valid, "UTF-8");
        assert_eq!(s, "hello");
        assert_eq!(off, vec![0, 1, 2, 3, 4, 5]);

        let invalid = b"hello\xFFworld";
        assert!(has_malformed_input(invalid, "UTF-8"));
        let (s2, off2) = decode_text_bytes_with_offsets(invalid, "UTF-8");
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
            EncodingKind::parse_name_with_byte_order("UCS-2", crate::io::traits::ByteOrder::LittleEndian),
            EncodingKind::Utf16Le
        );
        assert_eq!(
            EncodingKind::parse_name_with_byte_order("UCS-4", crate::io::traits::ByteOrder::LittleEndian),
            EncodingKind::Utf32Le
        );
        assert!(matches!(EncodingKind::parse_name("X-BOGUS-HEX"), EncodingKind::Custom(_)));
        assert!(matches!(EncodingKind::parse_name("FOO-BITS"), EncodingKind::Custom(_)));
        assert!(matches!(EncodingKind::parse_name("X-DFDL-UNKNOWN"), EncodingKind::Custom(_)));
        assert_eq!(EncodingKind::parse_name("X-DFDL-HEX-MSBF"), EncodingKind::HexMsbf);
        assert_eq!(EncodingKind::parse_name("X-DFDL-HEX-LSBF"), EncodingKind::HexLsbf);
        assert_eq!(
            EncodingKind::HexMsbf.required_bit_order(),
            Some(crate::io::traits::BitOrder::MostSignificantBitFirst)
        );
        assert_eq!(
            EncodingKind::HexLsbf.required_bit_order(),
            Some(crate::io::traits::BitOrder::LeastSignificantBitFirst)
        );
        assert_eq!(
            EncodingKind::Packed8BitReverse.required_bit_order(),
            Some(crate::io::traits::BitOrder::LeastSignificantBitFirst)
        );
        assert_eq!(EncodingKind::Hex.required_bit_order(), None);
    }
}
