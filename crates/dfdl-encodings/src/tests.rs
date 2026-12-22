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
    assert_eq!(
        EncodingKind::parse_name("US-ASCII"),
        Ok(EncodingKind::Ascii)
    );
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
    assert!(EncodingKind::parse_name("IBM037")
        .unwrap()
        .is_compatible_with(EncodingKind::parse_name("CP037").unwrap()));

    // Assert: `peek_one_char` handles empty slices, multi-byte UTF-8, replacement, and strict errors.
    assert_eq!(EncodingKind::Utf8.peek_one_char(b"", false), Ok(None));
    assert_eq!(
        EncodingKind::Utf8.peek_one_char("é!".as_bytes(), true),
        Ok(Some('é'))
    );
    assert_eq!(
        EncodingKind::Utf8.peek_one_char(&[0xFF], false),
        Ok(Some('\u{FFFD}'))
    );
    assert!(matches!(
        EncodingKind::Utf8.peek_one_char(&[0xFF], true),
        Err(EncodingError::MalformedInput {
            encoding: EncodingKind::Utf8
        })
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
    EncodingKind::Iso8859_1
        .encode_into("abc", &mut buf)
        .unwrap();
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
    assert_eq!(
        strict_sub_byte_code('\u{A3}', EncodingKind::Packed7Bit),
        None
    );
    assert_eq!(
        strict_sub_byte_code('B', EncodingKind::Packed7Bit),
        Some(0x42)
    );
    assert_eq!(strict_sub_byte_code('9', EncodingKind::OctalLsbf), None);
    assert_eq!(strict_sub_byte_code('7', EncodingKind::OctalLsbf), Some(7));
    assert_eq!(strict_sub_byte_code('g', EncodingKind::HexLsbf), None);
    assert_eq!(strict_sub_byte_code('a', EncodingKind::Packed6Bit), None);
    assert_eq!(
        strict_sub_byte_code('!', EncodingKind::Packed5BitLsbf),
        None
    );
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
    assert_eq!(
        find_unmappable_char("a\u{A3}", EncodingKind::Ascii),
        Some('\u{A3}')
    );
    assert_eq!(
        find_unmappable_char("a\u{A3}", EncodingKind::Iso8859_1),
        None
    );
    assert_eq!(
        find_unmappable_char("a\u{20AC}", EncodingKind::Iso8859_1),
        Some('\u{20AC}')
    );
    assert_eq!(find_unmappable_char("a\u{20AC}", EncodingKind::Utf8), None);
    assert_eq!(find_unmappable_char("a", EncodingKind::Ebcdic), None);
    assert_eq!(
        find_unmappable_char("\u{20AC}", EncodingKind::Ebcdic),
        Some('\u{20AC}')
    );
    // Assert: lossy `encode_text_string` substitutes `b'?'` for unmappable characters.
    assert_eq!(
        encode_text_string("\u{20AC}", EncodingKind::Iso8859_1),
        [b'?']
    );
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
    assert_eq!(
        find_unmappable_char("€", EncodingKind::Iso8859_13),
        Some('€')
    );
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

/// Verifies GFD-R-P.240 §11: `dfdl:byteOrder` never affects text encodings,
/// strict unknown-name rejection, and inherent bit-order precedence.
#[test]
fn test_wave_pu6_encoding_name_strict_and_unsignaled() {
    // Assert: per GFD-R-P.240 §11 (pp. 79–80), `LittleEndian` byteOrder MUST NOT change text encoding endianness.
    assert_eq!(
        EncodingKind::parse_name_with_byte_order("UTF-16", EncodingByteOrder::LittleEndian),
        Ok(EncodingKind::Utf16Be)
    );
    assert_eq!(
        EncodingKind::parse_name_with_byte_order("UTF-32", EncodingByteOrder::LittleEndian),
        Ok(EncodingKind::Utf32Be)
    );
    assert_eq!(
        EncodingKind::parse_name_with_byte_order("UCS-2", EncodingByteOrder::LittleEndian),
        Ok(EncodingKind::Ucs2Be)
    );
    assert_eq!(
        EncodingKind::parse_name_with_byte_order("UCS-4", EncodingByteOrder::LittleEndian),
        Ok(EncodingKind::Utf32Be)
    );
    // Assert: non-standard bare "EBCDIC" and trailing-dot typo are rejected strictly.
    assert!(EncodingKind::parse_name("EBCDIC").is_err());
    assert!(EncodingKind::parse_name("X-DFDL-US-ASCII-7-BIT-PACKED.").is_err());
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

/// Verifies Wave 3 encoding conformance fixes: 3-bit DFI bounds/name, strict sub-byte
/// decode + `has_malformed_input`, `U+FFFD` replacement, UCS-2 BMP-only, and IANA aliases.
#[test]
fn test_wave3_encodings_conformance_fixes() {
    let dfi3 = EncodingKind::parse_name("X-DFDL-3-BIT-DFI-746-DUI-002").unwrap();
    assert_eq!(dfi3.as_str(), "X-DFDL-3-BIT-DFI-746-DUI-002");
    assert_eq!(strict_sub_byte_code('H', dfi3), Some(7));
    assert_eq!(strict_sub_byte_code('I', dfi3), None);
    assert_eq!(dfi3.decode_sub_byte_char_strict(7), Some('H'));
    assert_eq!(dfi3.decode_sub_byte_char_strict(8), None);
    assert!(has_malformed_input(&[8], dfi3));
    assert!(!has_malformed_input(&[7], dfi3));

    assert!(EncodingKind::Bits.peek_one_char(&[2], true).is_err());
    assert_eq!(EncodingKind::Bits.decode_sub_byte_char(2), '\u{FFFD}');
    assert_eq!(
        EncodingKind::Packed7Bit.decode_sub_byte_char(0x80),
        '\u{FFFD}'
    );
    assert!(EncodingKind::Packed7Bit
        .peek_one_char(&[0x80], true)
        .is_err());
    assert!(has_malformed_input(&[27], EncodingKind::Icao));

    let ucs2 = EncodingKind::parse_name("UCS-2BE").unwrap();
    assert_eq!(ucs2, EncodingKind::Ucs2Be);
    assert_eq!(find_unmappable_char("\u{1F600}", ucs2), Some('\u{1F600}'));
    assert!(has_malformed_input(&[0xD8, 0x3D, 0xDE, 0x00], ucs2));
    assert_eq!(
        decode_text_bytes(&[0xD8, 0x3D, 0xDE, 0x00], ucs2).unwrap(),
        "\u{FFFD}\u{FFFD}"
    );

    for alias in [
        "ISO_8859-1",
        "ISO_8859-1:1987",
        "IBM819",
        "CP819",
        "l1",
        "csISOLatin1",
    ] {
        assert_eq!(EncodingKind::parse_name(alias), Ok(EncodingKind::Iso8859_1));
    }
    for alias in ["ANSI_X3.4-1968", "ISO646-US", "IBM367", "cp367", "csASCII"] {
        assert_eq!(EncodingKind::parse_name(alias), Ok(EncodingKind::Ascii));
    }
    for alias in ["ISO_8859-13", "l7", "csISO885913"] {
        assert_eq!(
            EncodingKind::parse_name(alias),
            Ok(EncodingKind::Iso8859_13)
        );
    }
}

/// Comprehensive post-audit regression tests covering P0-1 through P3-4.
#[test]
fn test_audit_remediation_comprehensive() {
    // 1. P0-2: UTF-16BE / UTF-16LE surrogate pairs, unpaired surrogates, odd bytes, and utf16Width.
    let pair_be = [0xD8, 0x3D, 0xDE, 0x00]; // U+1F600
    let pair_le = [0x3D, 0xD8, 0x00, 0xDE];
    assert_eq!(
        decode_text_bytes(&pair_be, EncodingKind::Utf16Be).unwrap(),
        "\u{1F600}"
    );
    assert_eq!(
        decode_text_bytes(&pair_le, EncodingKind::Utf16Le).unwrap(),
        "\u{1F600}"
    );
    let (s_be, off_be) = decode_text_bytes_with_offsets(
        &[0xD8, 0x3D, 0xDE, 0x00, 0x00, 0x41],
        EncodingKind::Utf16Be,
    );
    assert_eq!(s_be, "\u{1F600}A");
    assert_eq!(off_be, vec![0, 4, 6]);
    let lone_high = [0xD8, 0x00];
    let lone_low = [0xDC, 0x00];
    let odd = [0x00, 0x41, 0x00];
    assert!(has_malformed_input_with_utf16_width(
        &lone_high,
        EncodingKind::Utf16Be,
        true
    ));
    assert!(has_malformed_input_with_utf16_width(
        &lone_low,
        EncodingKind::Utf16Be,
        true
    ));
    assert!(!has_malformed_input_with_utf16_width(
        &lone_high,
        EncodingKind::Utf16Be,
        false
    ));
    assert!(!has_malformed_input_with_utf16_width(
        &lone_low,
        EncodingKind::Utf16Be,
        false
    ));
    assert!(has_malformed_input_with_utf16_width(
        &odd,
        EncodingKind::Utf16Be,
        false
    ));
    assert!(EncodingKind::Utf16Be
        .peek_one_char_with_utf16_width(&lone_high, true, true)
        .is_err());
    assert_eq!(
        EncodingKind::Utf16Be.peek_one_char_with_utf16_width(&lone_high, true, false),
        Ok(Some('\u{E800}'))
    );
    // AUD-F10: lossless round-trip for lone surrogates and reversed pairs under utf16Width="fixed".
    for raw in [
        &[0xD8u8, 0x00][..],
        &[0xDCu8, 0x00][..],
        &[0xDCu8, 0x00, 0xD8, 0x00][..],
    ] {
        let decoded =
            decode_text_bytes_strict_with_utf16_width(raw, EncodingKind::Utf16Be, false).unwrap();
        let reencoded = encode_text_string_with_utf16_width(&decoded, EncodingKind::Utf16Be, false);
        assert_eq!(reencoded.as_slice(), raw);
    }
    assert!(is_variable_width_encoding(EncodingKind::Utf8));
    assert!(!is_variable_width_encoding(EncodingKind::Utf16Be));
    assert!(EncodingKind::Utf16Be.is_utf16());

    // 2. DFDL §11.1: BOM U+FEFF is never stripped.
    assert_eq!(
        decode_text_bytes(&[0xEF, 0xBB, 0xBF, b'A'], EncodingKind::Utf8).unwrap(),
        "\u{FEFF}A"
    );
    assert_eq!(
        decode_text_bytes(&[0xFE, 0xFF, 0x00, b'A'], EncodingKind::Utf16Be).unwrap(),
        "\u{FEFF}A"
    );
    assert_eq!(
        decode_text_bytes(&[0xFF, 0xFE, b'A', 0x00], EncodingKind::Utf16Le).unwrap(),
        "\u{FEFF}A"
    );
    assert_eq!(
        decode_text_bytes(
            &[0x00, 0x00, 0xFE, 0xFF, 0x00, 0x00, 0x00, b'A'],
            EncodingKind::Utf32Be
        )
        .unwrap(),
        "\u{FEFF}A"
    );

    // 3. UTF-32 surrogates and > U+10FFFF rejected in strict mode (BE & LE).
    assert!(has_malformed_input(
        &[0x00, 0x00, 0xD8, 0x00],
        EncodingKind::Utf32Be
    ));
    assert!(has_malformed_input(
        &[0x00, 0xD8, 0x00, 0x00],
        EncodingKind::Utf32Le
    ));
    assert!(has_malformed_input(
        &[0x00, 0x11, 0x00, 0x00],
        EncodingKind::Utf32Be
    ));
    assert!(has_malformed_input(
        &[0x00, 0x00, 0x11, 0x00],
        EncodingKind::Utf32Le
    ));

    // 4. CP1252 undefined holes, C1 controls, and U+FFFD rejection on encode.
    for hole in [0x81u8, 0x8D, 0x8F, 0x90, 0x9D] {
        assert!(has_malformed_input(&[hole], EncodingKind::Cp1252));
        assert!(Cp1252Encoding.has_malformed_input(&[hole]));
        assert_eq!(
            decode_text_bytes(&[hole], EncodingKind::Cp1252).unwrap(),
            "\u{FFFD}"
        );
    }
    assert_eq!(
        find_unmappable_char("\u{0080}", EncodingKind::Cp1252),
        Some('\u{0080}')
    );
    assert_eq!(
        find_unmappable_char("\u{009F}", EncodingKind::Cp1252),
        Some('\u{009F}')
    );
    assert_eq!(
        find_unmappable_char("\u{FFFD}", EncodingKind::Cp1252),
        Some('\u{FFFD}')
    );
    assert_eq!(find_unmappable_char("€", EncodingKind::Cp1252), None);

    // 5. P1-1: SubByteEncoding and concrete codecs match EncodingKind::has_malformed_input.
    assert!(BitsEncoding.has_malformed_input(&[2]));
    assert!(Base4Encoding.has_malformed_input(&[4]));
    assert!(OctalEncoding.has_malformed_input(&[8]));
    assert!(HexEncoding.has_malformed_input(&[16]));
    assert!(Packed5BitEncoding.has_malformed_input(&[32]));
    assert!(Packed6BitEncoding.has_malformed_input(&[64]));
    assert!(IcaoEncoding.has_malformed_input(&[27]));
    assert!(Packed7BitEncoding.has_malformed_input(&[0x80]));
    assert!(!Packed8BitEncoding.has_malformed_input(&[0xFF]));
    assert!(!Packed8BitReverseEncoding.has_malformed_input(&[0xFF]));
    assert!(SubByteEncoding::ICAO.has_malformed_input(&[27]));
    assert!(!SubByteEncoding::ICAO.has_malformed_input(&[1]));
    assert!(DfiAlphaEncoding {
        bit_width: 3,
        table: DfiTable::Alpha
    }
    .has_malformed_input(&[8]));
    assert!(Dfi264Dui001Encoding { bit_width: 6 }.has_malformed_input(&[37]));
    assert!(Dfi1661Dui001Encoding { bit_width: 5 }.has_malformed_input(&[27]));

    // 6. P1-2: SubByteEncoding::name() for 3-bit DfiAlpha matches EncodingKind::as_str().
    let dfi3_sub = SubByteEncoding {
        variant: SubByteVariant::DfiAlpha {
            bit_width: 3,
            table: DfiTable::Alpha,
        },
    };
    assert_eq!(dfi3_sub.name(), "X-DFDL-3-BIT-DFI-746-DUI-002");

    // 7. P1-3: Packed8Bit and Packed8BitReverse replacement codes match '?' semantics.
    assert_eq!(sub_byte_replacement_code(EncodingKind::Packed8Bit), 0x3F);
    assert_eq!(
        sub_byte_replacement_code(EncodingKind::Packed8BitReverse),
        0xC0
    );
    assert_eq!(
        decode_sub_byte_char(
            sub_byte_replacement_code(EncodingKind::Packed8BitReverse),
            EncodingKind::Packed8BitReverse
        ),
        '?'
    );

    // 8. P1-4: 32-bit u64 truncation safety and DFI bit_width == 0 / >= 64 bounds.
    let high_u64 = (1u64 << 32) | 5;
    assert_eq!(
        Packed5BitEncoding.decode_sub_byte_char_strict(high_u64),
        None
    );
    assert_eq!(
        EncodingKind::Utf8.decode_sub_byte_char_strict(high_u64),
        None
    );
    assert_eq!(EncodingKind::Utf8.decode_sub_byte_char_strict(0xD800), None);
    assert_eq!(
        EncodingKind::Utf8.decode_sub_byte_char_strict(0x11_0000),
        None
    );
    let dfi_zero = DfiAlphaEncoding {
        bit_width: 0,
        table: DfiTable::Alpha,
    };
    assert_eq!(dfi_zero.decode_sub_byte_char_strict(0), None);
    assert_eq!(dfi_zero.strict_sub_byte_code('A'), None);
    assert_eq!(
        Dfi264Dui001Encoding { bit_width: 0 }.decode_sub_byte_char_strict(0),
        None
    );
    assert_eq!(
        Dfi1661Dui001Encoding { bit_width: 0 }.decode_sub_byte_char_strict(0),
        None
    );
    let dfi_wide = DfiAlphaEncoding {
        bit_width: 64,
        table: DfiTable::Dfi336Dui001,
    };
    assert_eq!(dfi_wide.decode_sub_byte_char_strict(1u64 << 32), None);

    // 9. P1-6: peek_one_char O(1) clamp with trailing invalid UTF-8 bytes.
    let mut big = vec![0xC3u8, 0xA9]; // 'é'
    big.extend(core::iter::repeat_n(0xFFu8, 256));
    assert_eq!(EncodingKind::Utf8.peek_one_char(&big, true), Ok(Some('é')));

    // 10. P2-1: CCSIDs and IANA aliases.
    for (name, expected) in [
        ("1208", EncodingKind::Utf8),
        ("ccsid1208", EncodingKind::Utf8),
        ("367", EncodingKind::Ascii),
        ("819", EncodingKind::Iso8859_1),
        ("1252", EncodingKind::Cp1252),
        ("1200", EncodingKind::Utf16Be),
        ("1202", EncodingKind::Utf16Le),
        ("1232", EncodingKind::Utf32Be),
        ("1234", EncodingKind::Utf32Le),
        ("37", EncodingKind::Ebcdic),
        ("csIBM037", EncodingKind::Ebcdic),
        ("ISO-10646-UCS-2", EncodingKind::Ucs2Be),
        ("ISO-10646-UCS-4", EncodingKind::Utf32Be),
        ("csISOLatin7", EncodingKind::Iso8859_13),
    ] {
        assert_eq!(EncodingKind::parse_name(name), Ok(expected), "name={name}");
    }

    // 11. P2-2: decode_text_bytes_strict rejects malformed input.
    assert!(decode_text_bytes_strict(&[0xFF], EncodingKind::Utf8).is_err());
    assert!(decode_text_bytes_strict(&[0x80], EncodingKind::Ascii).is_err());
    assert_eq!(
        decode_text_bytes_strict(b"ok", EncodingKind::Ascii).unwrap(),
        "ok"
    );

    // 12. P1-5: encode_into across encoding classes.
    let mut out = Vec::new();
    EncodingKind::Ebcdic.encode_into("A", &mut out).unwrap();
    EncodingKind::Utf16Be.encode_into("A", &mut out).unwrap();
    EncodingKind::Utf32Le.encode_into("A", &mut out).unwrap();
    EncodingKind::Ucs2Be
        .encode_into("\u{1F600}", &mut out)
        .unwrap();
    EncodingKind::Packed8BitReverse
        .encode_into("\u{100}", &mut out)
        .unwrap();
    assert_eq!(
        out,
        vec![0xC1, 0x00, 0x41, 0x41, 0x00, 0x00, 0x00, 0xFF, 0xFD, 0xC0]
    );

    // 13. as_str() round-trip across every EncodingKind variant.
    let all_variants = [
        EncodingKind::Utf8,
        EncodingKind::Utf16Be,
        EncodingKind::Utf16Le,
        EncodingKind::Ucs2Be,
        EncodingKind::Ucs2Le,
        EncodingKind::Utf32Be,
        EncodingKind::Utf32Le,
        EncodingKind::Ascii,
        EncodingKind::Iso8859_1,
        EncodingKind::Cp1252,
        EncodingKind::Iso8859_13,
        EncodingKind::Ebcdic,
        EncodingKind::Bits,
        EncodingKind::BitsMsbf,
        EncodingKind::BitsLsbf,
        EncodingKind::Base4,
        EncodingKind::Base4Msbf,
        EncodingKind::Base4Lsbf,
        EncodingKind::Octal,
        EncodingKind::OctalMsbf,
        EncodingKind::OctalLsbf,
        EncodingKind::Hex,
        EncodingKind::HexMsbf,
        EncodingKind::HexLsbf,
        EncodingKind::Packed5Bit,
        EncodingKind::Packed5BitMsbf,
        EncodingKind::Packed5BitLsbf,
        EncodingKind::Packed6Bit,
        EncodingKind::Packed6BitMsbf,
        EncodingKind::Packed6BitLsbf,
        EncodingKind::Icao,
        EncodingKind::Packed7Bit,
        EncodingKind::Packed8Bit,
        EncodingKind::Packed8BitMsbf,
        EncodingKind::Packed8BitLsbf,
        EncodingKind::Packed8BitReverse,
        EncodingKind::DfiAlpha {
            bit_width: 3,
            table: DfiTable::Alpha,
        },
        EncodingKind::DfiAlpha {
            bit_width: 6,
            table: DfiTable::Alpha,
        },
        EncodingKind::DfiAlpha {
            bit_width: 4,
            table: DfiTable::Dfi746Bit4,
        },
        EncodingKind::DfiAlpha {
            bit_width: 3,
            table: DfiTable::Dfi747Dui001,
        },
        EncodingKind::DfiAlpha {
            bit_width: 3,
            table: DfiTable::Dfi336Dui001,
        },
        EncodingKind::Dfi264Dui001 { bit_width: 6 },
        EncodingKind::Dfi1661Dui001 { bit_width: 5 },
    ];
    for v in all_variants {
        assert_eq!(
            EncodingKind::parse_name(v.as_str()),
            Ok(v),
            "as_str={}",
            v.as_str()
        );
    }
}

/// Verifies lossless UTF-16 `utf16Width="fixed"` code-unit decode/encode,
/// `decode_text_bytes_strict_with_utf16_width`, and zero-intermediate-alloc `Iso8859_13::encode_into`.
#[test]
fn test_utf16_fixed_code_units_and_iso8859_13_encode_into() {
    // 1. BMP text round-trips in BE and LE.
    let bmp_be = [0x00, 0x41, 0x00, 0x42];
    assert_eq!(
        decode_utf16_code_units(&bmp_be, true),
        Ok(alloc::vec![0x0041, 0x0042])
    );
    assert_eq!(
        decode_utf16_code_units_strict(&bmp_be, true),
        Ok(alloc::vec![0x0041, 0x0042])
    );
    let mut rt = Vec::new();
    assert_eq!(
        encode_utf16_code_units(&[0x0041, 0x0042], true, &mut rt),
        Ok(())
    );
    assert_eq!(rt, bmp_be);

    // 2. Surrogate pair (U+1F600) preserves raw pair units losslessly.
    let pair_be = [0xD8, 0x3D, 0xDE, 0x00];
    let pair_units = decode_utf16_code_units_strict(&pair_be, true).unwrap();
    assert_eq!(pair_units, alloc::vec![0xD83D, 0xDE00]);
    rt.clear();
    assert_eq!(encode_utf16_code_units(&pair_units, true, &mut rt), Ok(()));
    assert_eq!(rt, pair_be);

    // 3. Lone high surrogate (BE & LE), lone low surrogate, and out-of-order pair are non-errors.
    let lone_high_be = [0xD8, 0x00];
    let lone_high_le = [0x00, 0xD8];
    let lone_low_be = [0xDC, 0x00];
    let reversed_be = [0xDC, 0x00, 0xD8, 0x00];
    assert_eq!(
        decode_utf16_code_units_strict(&lone_high_be, true),
        Ok(alloc::vec![0xD800])
    );
    assert_eq!(
        decode_utf16_code_units_strict(&lone_high_le, false),
        Ok(alloc::vec![0xD800])
    );
    assert_eq!(
        decode_utf16_code_units_strict(&lone_low_be, true),
        Ok(alloc::vec![0xDC00])
    );
    assert_eq!(
        decode_utf16_code_units_strict(&reversed_be, true),
        Ok(alloc::vec![0xDC00, 0xD800])
    );
    rt.clear();
    assert_eq!(
        encode_utf16_code_units(&[0xDC00, 0xD800], true, &mut rt),
        Ok(())
    );
    assert_eq!(rt, reversed_be);

    // 4. Odd trailing byte yields 0xFFFD in lossy mode and MalformedInput in strict mode.
    let odd_be = [0x00, 0x41, 0x00];
    assert_eq!(
        decode_utf16_code_units(&odd_be, true),
        Ok(alloc::vec![0x0041, 0xFFFD])
    );
    assert_eq!(
        decode_utf16_code_units_strict(&odd_be, true),
        Err(EncodingError::MalformedInput {
            encoding: EncodingKind::Utf16Be
        })
    );
    assert_eq!(
        decode_utf16_code_units_strict(&odd_be, false),
        Err(EncodingError::MalformedInput {
            encoding: EncodingKind::Utf16Le
        })
    );

    // 5. `decode_text_bytes_strict_with_utf16_width` respects `is_utf16_variable_width`.
    assert_eq!(
        decode_text_bytes_strict_with_utf16_width(&lone_high_be, EncodingKind::Utf16Be, false),
        Ok(String::from("\u{E800}"))
    );
    assert_eq!(
        decode_text_bytes_strict_with_utf16_width(&odd_be, EncodingKind::Utf16Be, false),
        Err(EncodingError::MalformedInput {
            encoding: EncodingKind::Utf16Be
        })
    );
    assert_eq!(
        decode_text_bytes_strict_with_utf16_width(&lone_high_be, EncodingKind::Utf16Be, true),
        Err(EncodingError::MalformedInput {
            encoding: EncodingKind::Utf16Be
        })
    );

    // 6. Zero-intermediate-alloc `Iso8859_13.encode_into` matches `encode_text_string`.
    let sample = "A\u{0100}\u{201D}\u{2019}\u{0161}\u{20AC}Z";
    let mut into_buf = Vec::new();
    assert_eq!(
        EncodingKind::Iso8859_13.encode_into(sample, &mut into_buf),
        Ok(())
    );
    assert_eq!(
        into_buf,
        EncodingKind::Iso8859_13.encode_text_string(sample)
    );
    assert_eq!(
        into_buf,
        alloc::vec![b'A', 0xC2, 0xA1, 0xFF, 0xF0, b'?', b'Z']
    );
}
