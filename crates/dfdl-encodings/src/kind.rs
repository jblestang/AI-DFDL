//! Unified copyable `EncodingKind` enum, name parsing, and metadata queries.

extern crate alloc;
use alloc::string::String;
use core::str::FromStr;

use crate::error::{EncodingError, EncodingResult};
use crate::order::{EncodingBitOrder, EncodingByteOrder};
use crate::sub_byte::DfiTable;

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
    /// Also selected for unsignaled `UTF-16` / `UTF16` per GFD-R-P.240 §11 (p. 80).
    Utf16Be,
    /// UTF-16 Little-Endian encoding (16-bit code units, 8-bit mandatory alignment).
    Utf16Le,
    /// UCS-2 Big-Endian fixed 16-bit BMP-only encoding (no surrogate pairs).
    Ucs2Be,
    /// UCS-2 Little-Endian fixed 16-bit BMP-only encoding (no surrogate pairs).
    Ucs2Le,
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
    /// `UTF-32`, `UTF32`, `UCS-4`) always resolve to big-endian per GFD-R-P.240 §11 (pp. 79–80);
    /// `dfdl:byteOrder` never establishes byte order for text/strings.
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
        // UTF-8 standard IANA, compact alias, and CCSID 1208.
        if enc.eq_ignore_ascii_case("UTF-8")
            || enc.eq_ignore_ascii_case("UTF8")
            || enc.eq_ignore_ascii_case("UTF_8")
            || enc.eq_ignore_ascii_case("CSUTF8")
            || enc.eq_ignore_ascii_case("1208")
            || enc.eq_ignore_ascii_case("CCSID1208")
        {
            return Ok(Self::Utf8);
        }
        // 7-bit US-ASCII, standard IANA aliases, and CCSID 367.
        if enc.eq_ignore_ascii_case("ASCII")
            || enc.eq_ignore_ascii_case("US-ASCII")
            || enc.eq_ignore_ascii_case("US")
            || enc.eq_ignore_ascii_case("ASCII-7")
            || enc.eq_ignore_ascii_case("ASCII7")
            || enc.eq_ignore_ascii_case("ANSI_X3.4-1968")
            || enc.eq_ignore_ascii_case("ISO646-US")
            || enc.eq_ignore_ascii_case("IBM367")
            || enc.eq_ignore_ascii_case("CP367")
            || enc.eq_ignore_ascii_case("CSASCII")
            || enc.eq_ignore_ascii_case("367")
            || enc.eq_ignore_ascii_case("CCSID367")
        {
            return Ok(Self::Ascii);
        }
        // ISO-8859-1 / Latin-1, standard IANA aliases, and CCSID 819 (kept distinct from CP1252).
        if enc.eq_ignore_ascii_case("ISO-8859-1")
            || enc.eq_ignore_ascii_case("ISO8859-1")
            || enc.eq_ignore_ascii_case("ISO88591")
            || enc.eq_ignore_ascii_case("ISO-8859_1")
            || enc.eq_ignore_ascii_case("ISO_8859-1")
            || enc.eq_ignore_ascii_case("ISO_8859-1:1987")
            || enc.eq_ignore_ascii_case("IBM819")
            || enc.eq_ignore_ascii_case("CP819")
            || enc.eq_ignore_ascii_case("L1")
            || enc.eq_ignore_ascii_case("CSISOLATIN1")
            || enc.eq_ignore_ascii_case("LATIN1")
            || enc.eq_ignore_ascii_case("LATIN-1")
            || enc.eq_ignore_ascii_case("819")
            || enc.eq_ignore_ascii_case("CCSID819")
        {
            return Ok(Self::Iso8859_1);
        }
        // Windows-1252 (CP1252) codepage and CCSID 1252.
        if enc.eq_ignore_ascii_case("CP1252")
            || enc.eq_ignore_ascii_case("WINDOWS-1252")
            || enc.eq_ignore_ascii_case("WINDOWS1252")
            || enc.eq_ignore_ascii_case("MS1252")
            || enc.eq_ignore_ascii_case("X-WINDOWS-1252")
            || enc.eq_ignore_ascii_case("1252")
            || enc.eq_ignore_ascii_case("CCSID1252")
        {
            return Ok(Self::Cp1252);
        }
        // ISO-8859-13 / Latin-7 (Baltic Rim) and standard IANA aliases.
        if enc.eq_ignore_ascii_case("ISO-8859-13")
            || enc.eq_ignore_ascii_case("ISO_8859-13")
            || enc.eq_ignore_ascii_case("ISO8859-13")
            || enc.eq_ignore_ascii_case("ISO8859_13")
            || enc.eq_ignore_ascii_case("L7")
            || enc.eq_ignore_ascii_case("CSISO885913")
            || enc.eq_ignore_ascii_case("CSISOLATIN7")
            || enc.eq_ignore_ascii_case("LATIN7")
            || enc.eq_ignore_ascii_case("LATIN-7")
        {
            return Ok(Self::Iso8859_13);
        }
        // UTF-16BE, unsignaled UTF-16 (equivalent to UTF-16BE per GFD-R-P.240 §11 p. 80), and CCSID 1200.
        if enc.eq_ignore_ascii_case("UTF-16")
            || enc.eq_ignore_ascii_case("UTF16")
            || enc.eq_ignore_ascii_case("UTF-16BE")
            || enc.eq_ignore_ascii_case("UTF16BE")
            || enc.eq_ignore_ascii_case("1200")
            || enc.eq_ignore_ascii_case("CCSID1200")
        {
            return Ok(Self::Utf16Be);
        }
        // Explicitly signaled UTF-16 little-endian names and CCSID 1202.
        if enc.eq_ignore_ascii_case("UTF-16LE")
            || enc.eq_ignore_ascii_case("UTF16LE")
            || enc.eq_ignore_ascii_case("1202")
            || enc.eq_ignore_ascii_case("CCSID1202")
        {
            return Ok(Self::Utf16Le);
        }
        // UCS-2 BMP-only encodings (kept distinct from UTF-16; no surrogate pairs).
        if enc.eq_ignore_ascii_case("UCS-2")
            || enc.eq_ignore_ascii_case("UCS-2BE")
            || enc.eq_ignore_ascii_case("ISO-10646-UCS-2")
            || enc.eq_ignore_ascii_case("CSUNICODE")
        {
            return Ok(Self::Ucs2Be);
        }
        if enc.eq_ignore_ascii_case("UCS-2LE") {
            return Ok(Self::Ucs2Le);
        }
        // UTF-32BE, unsignaled UTF-32/UCS-4 (equivalent to UTF-32BE per GFD-R-P.240 §11 p. 80), and CCSID 1232.
        if enc.eq_ignore_ascii_case("UTF-32")
            || enc.eq_ignore_ascii_case("UTF32")
            || enc.eq_ignore_ascii_case("UTF-32BE")
            || enc.eq_ignore_ascii_case("UTF32BE")
            || enc.eq_ignore_ascii_case("UCS-4")
            || enc.eq_ignore_ascii_case("UCS-4BE")
            || enc.eq_ignore_ascii_case("ISO-10646-UCS-4")
            || enc.eq_ignore_ascii_case("CSUCS4")
            || enc.eq_ignore_ascii_case("1232")
            || enc.eq_ignore_ascii_case("CCSID1232")
        {
            return Ok(Self::Utf32Be);
        }
        // Explicitly signaled UTF-32 / UCS-4 little-endian names and CCSID 1234.
        if enc.eq_ignore_ascii_case("UTF-32LE")
            || enc.eq_ignore_ascii_case("UTF32LE")
            || enc.eq_ignore_ascii_case("UCS-4LE")
            || enc.eq_ignore_ascii_case("1234")
            || enc.eq_ignore_ascii_case("CCSID1234")
        {
            return Ok(Self::Utf32Le);
        }
        // IBM037 / CP037 EBCDIC, IANA aliases, and CCSID 37 (no ambiguous bare "EBCDIC" name per §11).
        if enc.eq_ignore_ascii_case("IBM037")
            || enc.eq_ignore_ascii_case("IBM-037")
            || enc.eq_ignore_ascii_case("CP037")
            || enc.eq_ignore_ascii_case("CP37")
            || enc.eq_ignore_ascii_case("CSIBM037")
            || enc.eq_ignore_ascii_case("EBCDIC-CP-US")
            || enc.eq_ignore_ascii_case("EBCDIC-CP-CA")
            || enc.eq_ignore_ascii_case("EBCDIC-CP-WT")
            || enc.eq_ignore_ascii_case("EBCDIC-CP-NL")
            || enc.eq_ignore_ascii_case("37")
            || enc.eq_ignore_ascii_case("037")
            || enc.eq_ignore_ascii_case("CCSID37")
            || enc.eq_ignore_ascii_case("CCSID037")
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
        // 7-bit US-ASCII packed encoding (GFD-R-P.240 §33.4).
        if enc.eq_ignore_ascii_case("X-DFDL-US-ASCII-7-BIT-PACKED") {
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

    /// Attempts to parse an encoding name into a known `EncodingKind`, returning
    /// `None` if the name is empty or unrecognized.
    #[inline]
    #[must_use]
    pub fn try_parse_name(encoding: &str) -> Option<Self> {
        Self::parse_name(encoding).ok()
    }

    /// Parses a DFDL encoding name, ignoring `byte_order` per GFD-R-P.240 §11 (pp. 79–80).
    ///
    /// Per the DFDL 1.0 specification, `dfdl:byteOrder` never establishes byte order for
    /// text/strings: `"UTF-16"` is equivalent to `"UTF-16BE"`, `"UTF-32"` to `"UTF-32BE"`,
    /// `"UCS-2"` to `"UCS-2BE"`, and `"UCS-4"` to `"UTF-32BE"`.
    ///
    /// # Errors
    /// Returns `EncodingError::UnknownEncoding` when `name` is empty or unrecognized.
    #[inline]
    pub fn parse_name_with_byte_order(
        name: &str,
        _byte_order: EncodingByteOrder,
    ) -> EncodingResult<Self> {
        Self::parse_name(name)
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
            Self::Ucs2Be => "UCS-2BE",
            Self::Ucs2Le => "UCS-2LE",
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
            Self::DfiAlpha { bit_width, table } => match table {
                DfiTable::Alpha if *bit_width == 3 => "X-DFDL-3-BIT-DFI-746-DUI-002",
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
            | (Self::Ucs2Be, Self::Ucs2Be)
            | (Self::Ucs2Le, Self::Ucs2Le)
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
            ) => {
                bw1 == bw2
                    && matches!(
                        (t1, t2),
                        (DfiTable::Alpha, DfiTable::Alpha)
                            | (DfiTable::Dfi746Bit4, DfiTable::Dfi746Bit4)
                            | (DfiTable::Dfi747Dui001, DfiTable::Dfi747Dui001)
                            | (DfiTable::Dfi336Dui001, DfiTable::Dfi336Dui001)
                    )
            }
            // Parameterized `Dfi264Dui001` and `Dfi1661Dui001` must match bit width.
            (Self::Dfi264Dui001 { bit_width: bw1 }, Self::Dfi264Dui001 { bit_width: bw2 })
            | (Self::Dfi1661Dui001 { bit_width: bw1 }, Self::Dfi1661Dui001 { bit_width: bw2 }) => {
                bw1 == bw2
            }
            // Distinct codepages, byte orders, or bit orders are incompatible.
            _ => false,
        }
    }

    /// Returns the inherent bit order required by this encoding, if any.
    ///
    /// When `Some(order)` is returned, it overrides the schema's `dfdl:bitOrder` property
    /// for bit extraction and packing of characters in this encoding. Callers switching
    /// bit order MUST ensure byte-boundary alignment per GFD-R-P.240 §11 (p. 80).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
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
            Self::Utf16Be | Self::Utf16Le | Self::Ucs2Be | Self::Ucs2Le => 16,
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
            Self::Utf8
            | Self::Ascii
            | Self::Iso8859_1
            | Self::Cp1252
            | Self::Iso8859_13
            | Self::Ebcdic => 8,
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
            | Self::Ucs2Be
            | Self::Ucs2Le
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
    /// Returns `true` solely for `EncodingKind::Utf8`. Note that UTF-16 (`Utf16Be`/`Utf16Le`)
    /// is variable-width only when `dfdl:utf16Width="variable"`; callers that have access to
    /// `dfdl:utf16Width` should combine this with `self.is_utf16() && utf16_width == Utf16Width::Variable`.
    #[inline]
    #[must_use]
    pub const fn is_variable_width(&self) -> bool {
        matches!(self, Self::Utf8)
    }

    /// Returns `true` for UTF-16 encodings (`Utf16Be` or `Utf16Le`), excluding UCS-2.
    #[inline]
    #[must_use]
    pub const fn is_utf16(self) -> bool {
        matches!(self, Self::Utf16Be | Self::Utf16Le)
    }

    /// Returns `true` for UCS-2 BMP-only encodings (`Ucs2Be` or `Ucs2Le`).
    #[inline]
    #[must_use]
    pub const fn is_ucs2(self) -> bool {
        matches!(self, Self::Ucs2Be | Self::Ucs2Le)
    }

    /// Returns `true` for 16-bit code-unit encodings (`Utf16Be`, `Utf16Le`, `Ucs2Be`, or `Ucs2Le`).
    #[inline]
    #[must_use]
    pub const fn is_utf16_or_ucs2(self) -> bool {
        self.is_utf16() || self.is_ucs2()
    }

    /// Returns `true` for UTF-32 encodings (`Utf32Be` or `Utf32Le`).
    #[inline]
    #[must_use]
    pub const fn is_utf32(self) -> bool {
        matches!(self, Self::Utf32Be | Self::Utf32Le)
    }

    /// Returns `true` for big-endian multi-byte Unicode encodings (`Utf16Be`, `Ucs2Be`, `Utf32Be`).
    #[inline]
    #[must_use]
    pub const fn is_big_endian_multibyte(self) -> bool {
        matches!(self, Self::Utf16Be | Self::Ucs2Be | Self::Utf32Be)
    }

    /// Returns `true` if `self` is UTF-16 with fixed 16-bit code-unit semantics (`utf16_fixed == true`).
    #[inline]
    #[must_use]
    pub const fn is_fixed_utf16(self, utf16_fixed: bool) -> bool {
        self.is_utf16() && utf16_fixed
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

#[cfg(test)]
mod kind_predicate_tests {
    use super::EncodingKind;

    /// Verifies centralized `EncodingKind` width, family, and endianness predicates.
    #[test]
    fn test_encoding_kind_predicates() {
        assert!(EncodingKind::Utf16Be.is_utf16());
        assert!(EncodingKind::Utf16Le.is_utf16());
        assert!(!EncodingKind::Ucs2Be.is_utf16());
        assert!(EncodingKind::Ucs2Be.is_ucs2());
        assert!(EncodingKind::Ucs2Le.is_ucs2());
        assert!(EncodingKind::Ucs2Be.is_utf16_or_ucs2());
        assert!(EncodingKind::Utf16Le.is_utf16_or_ucs2());
        assert!(EncodingKind::Utf32Be.is_utf32());
        assert!(EncodingKind::Utf32Le.is_utf32());
        assert!(EncodingKind::Utf16Be.is_big_endian_multibyte());
        assert!(EncodingKind::Ucs2Be.is_big_endian_multibyte());
        assert!(EncodingKind::Utf32Be.is_big_endian_multibyte());
        assert!(!EncodingKind::Utf16Le.is_big_endian_multibyte());
        assert_eq!(EncodingKind::Utf16Be.code_unit_bytes(), Some(2));
        assert_eq!(EncodingKind::Ucs2Le.code_unit_bytes(), Some(2));
        assert_eq!(EncodingKind::Utf32Be.code_unit_bytes(), Some(4));
        assert_eq!(EncodingKind::Utf8.code_unit_bytes(), Some(1));
        assert_eq!(EncodingKind::Ascii.code_unit_bytes(), Some(1));
        assert!(EncodingKind::Utf16Be.is_fixed_utf16(true));
        assert!(!EncodingKind::Utf16Be.is_fixed_utf16(false));
        assert!(!EncodingKind::Ucs2Be.is_fixed_utf16(true));
        assert!(EncodingKind::Utf8.is_variable_width());
        assert!(!EncodingKind::Utf16Le.is_variable_width());
        assert!(EncodingKind::Utf16Le.is_utf16());
    }
}
