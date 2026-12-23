//! Comprehensive binary and extended text parser/unparser regression tests.
//!
//! # Architecture Role
//! This test module lives inside `crate::tests` and exercises the
//! end-to-end interaction between `ParserEngine`, `UnparserEngine`, `BitReader`,
//! `BitWriter`, `SchemaBuilder`, `PropertyStore`, and `ResolvedProperties`.
//! Unlike isolated unit tests for individual codecs, these tests validate cross-cutting
//! DFDL 1.0 dispatch rules across simple types, length kinds, bit/byte orders,
//! numeric representations, calendar epochs, character encodings, and error
//! classifications.
//!
//! # Key Invariants Verified
//! - **Static vs Dynamic Error Classification**: Compile-time/static schema violations
//!   (such as `lengthUnits="characters"` on non-string binary items, static 4-bit
//!   packed decimals, or binary `xs:boolean` wider than 32 bits) must raise
//!   `DFDLErrorKind::SchemaDefinition`, whereas equivalent invalid lengths produced
//!   by runtime expressions or prefixed lengths must raise `DFDLErrorKind::Parse` or
//!   `DFDLErrorKind::Unparse`.
//! - **Representation Scoping**: `dfdl:binaryNumberRep` (`packed`, `bcd`,
//!   `ibm4690Packed`) applies only to numeric decimal/integer types and must not
//!   hijack `xs:float`, `xs:double`, `xs:boolean`, or `xs:hexBinary`.
//! - **Virtual Decimal Scaling**: `dfdl:binaryDecimalVirtualPoint` scales
//!   `xs:decimal` (both positive and negative shifts, including arbitrary-precision
//!   `> 64`-bit integers) while remaining ignored for `xs:integer` and
//!   `xs:nonNegativeInteger`.
//! - **Calendar Epochs & Patterns**: Packed/BCD/IBM4690 binary calendars validate
//!   pattern characters (`yyyyMMdd`, `HHmmss`, `hhmmss`, `A`, `Q`/`q`), reject
//!   negative packed/BCE dates as parse/unparse errors, and perform checked `i128`
//!   epoch arithmetic with Euclidean floor division for negative sub-second deltas.
//! - **Delimiter & Escape Isolation**: Fixed-length parents bound `endOfParent`
//!   children so enclosing separators (e.g., `0x34` matching ASCII `'4'`) inside
//!   binary BCD payloads are never misidentified as delimiters; `%WSP;`, `%WSP*;`,
//!   `%WSP+;`, and `%NL;` handle standalone CR and CRLF consistently.
//! - **Strict Encoding & Policy Enforcement**: Unknown `X-DFDL-*` encodings fail
//!   strictly, and `encodingErrorPolicy` distinguishes `replace` (`U+FFFD`) from
//!   `error` on truncated UTF-8, UTF-16, and UTF-32 sequences.
//!
//! # Normative References
//! - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Processing Model & Error Types)
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals & Character Entities)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Character Encoding & `encodingErrorPolicy`)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Length, Alignment & Framing Properties)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Simple Types & Escape Schemes)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Number Properties)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Number Properties: TwosComplement, Packed, BCD, IBM4690)
//! - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary Float Properties: IEEE & IBM390)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Boolean Properties)
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar & Binary Calendar Properties)
//! - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (Opaque / `xs:hexBinary` Properties)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
//!
//! # Wire-Format & Framing Reference
//!
//! ```text
//! Packed Decimal (DFDL §13.7):
//!   [ d0 | d1 ] [ d2 | sign ]    sign in { C(+), D(-), F(unsigned), 0(zero) }
//!   e.g. 0x12 0x3C = +123, 0x12 0x3D = -123, 0x01 0x2F = 12 (unsigned)
//!
//! BCD (Binary Coded Decimal, DFDL §13.7):
//!   [ d0 | d1 ] [ d2 | d3 ]      every nibble strictly in 0..=9 (unsigned only)
//!   e.g. 0x12 0x34 = 1234, 0x1F = invalid low nibble error
//!
//! IBM 4690 Packed (DFDL §13.7):
//!   Optional leading 0xD sign nibble, digits 0..=9, optional 0xF filler
//!   e.g. 0x12 = +12, 0xD0 = -0 (rejected when decimalSigned="no"), 0xDF12 = error
//!
//! IBM 390 Hex Float (DFDL §13.8):
//!   [ 1-bit sign | 7-bit excess-64 base-16 exp | 24-bit normalized fraction ]
//!   e.g. 0x4110_0000 = +16^(65-64) * (0x100000 / 2^24) = 1.0
//! ```
//!
//! # Static vs. Runtime Error Classification Matrix
//!
//! | Condition | Static Schema Property | Dynamic Expression / Prefixed / EndOfParent |
//! |---|---|---|
//! | Binary integer width `0` or exceeding type bits | `SchemaDefinition` | `Parse` / `Unparse` |
//! | Binary `xs:boolean` width `> 32` bits | `SchemaDefinition` | `Parse` / `Unparse` |
//! | Packed number/calendar width `< 8` bits | `SchemaDefinition` | `Parse` / `Unparse` |
//! | `lengthUnits="characters"` on non-String binary | `SchemaDefinition` | `SchemaDefinition` |
//! | `lengthKind="delimited"` / `"endOfParent"` on binary Int/Float/Bool | `SchemaDefinition` | `SchemaDefinition` |
//! | `lengthKind="pattern"` on non-String/HexBinary binary | `SchemaDefinition` | `SchemaDefinition` |
//! | `binarySeconds` invalid byte length | `SchemaDefinition` | `Parse` |
//!
//! # Module Organization
//! - `test_binary_parser_comprehensive_coverage`: Core binary dispatch (46 sub-scenarios).
//! - `test_text_parser_extended_coverage`: Extended text decoding, escape schemes, and facets (18 sub-scenarios).
//! - `test_wave_pu4b_binary_numbers_booleans_and_calendars`: Virtual point, sign codes, boolean & calendar unparse.
//! - `test_wave_pu16_binary_numbers_and_calendars`: Boundary error classifications & IBM 390 overflow.
//! - `test_wave_pu22_domain5_binary`: Boolean rep bounds, packed sign codes, `i128` epoch overflow, `'A'`/`'Q'`/`'q'` patterns.
//! - `test_wave_pu28_domain5_binary`: Full-document `endOfParent`, `implicit` length ignoring, `lengthUnits`/`lengthKind` SDEs, dynamic `binaryFloatRep`.
//! - `test_wave_pu40_binary_numbers_and_pattern_guards`: `EndOfParent` parse error classification, `pattern` SDE, 4-bit packed SDE.
//! - `test_wave3_p1_10_bcd_end_of_parent_skips_enclosing_delimiter`: BCD `endOfParent` isolation from outer separator `0x34`.
//!
//! # Framing & Test Harness Architecture
//! - **Bit & Byte Order**: Unless a sub-case overrides `ByteOrder::LittleEndian`, tests configure
//!   `BitReader` and `BitWriter` with `BitOrder::MostSignificantBitFirst` and `ByteOrder::BigEndian`
//!   (network byte order). Multi-byte integers, IEEE floats, and packed/BCD nibbles therefore place
//!   the most significant byte/nibble first unless explicitly noted.
//! - **Direct Codec Calls vs. Full Document Runs**: Focused codec assertions invoke
//!   `ParserEngine::parse_binary_value`, `ParserEngine::parse_text_value`, or
//!   `UnparserEngine::unparse_binary_value_with_plan` against a minimal `dummy_schema()` or
//!   `build_test_term_schema`, whereas framing, delimiter-scope, and expression-resolution tests
//!   construct full `SchemaBuilder` trees and execute `parse_document` / `unparse_document`.
//! - **Error-Kind Assertions**: Error tests distinguish compile-time-equivalent
//!   `DFDLErrorKind::SchemaDefinition` (static property violations) from runtime
//!   `DFDLErrorKind::Parse` / `DFDLErrorKind::Unparse` (malformed data or dynamic expression bounds).

use super::*;
use dfdl_core::encoding::EncodingKind;

/// Verifies virtual decimal formatting and core binary parser dispatch across
/// floating-point, boolean, integer, hexBinary, packed/BCD/IBM4690 decimal,
/// binary calendar, sub-byte string, UTF-8 string, and delimiter CR/CRLF paths.
///
/// # Scenarios Covered
/// 1. `ParserEngine::format_virtual_decimal` positive, zero, and negative exponents.
/// 2. IEEE-754 big-endian and little-endian `xs:float` and `xs:double`.
/// 3. Custom `binaryBooleanTrueRep`/`binaryBooleanFalseRep` matching and mismatch errors.
/// 4. Integer bit-width validation (`0` bits, exceeding type width) raising SDE.
/// 5. `xs:hexBinary` bit-aligned byte rounding, partial bytes, and max length guards.
/// 6. Packed decimal sign validation (`decimalSigned`), type ranges, and BCD nibbles.
/// 7. Arbitrary-precision (`128`-bit and `256`-bit) binary `xs:decimal` values.
/// 8. Binary calendars (`Packed`, `Bcd`, `Ibm4690Packed`, `BinarySeconds`, `BinaryMilliseconds`).
/// 9. Sub-byte encodings (`Bits`, `Hex`, `Base4`, `Octal`, `Dfi264Dui001`) and UTF-8 strings.
/// 10. Delimited packed/calendar EOF handling and `%WSP;`/`%WSP*;`/`%WSP+;`/`%NL;` CR matching.
///
/// # Coverage Breakdown (Items 1–46)
/// - **Numeric & Decimal (`1`, `6`–`8`, `13`, `13b`, `15`, `17`, `22`, `24`–`25`, `29`–`30`, `33`–`34`, `39`–`44`)**:
///   Virtual decimal scaling, packed sign nibbles (`C`/`D`/`F`/`B`), BCD digit/overflow
///   boundaries, IBM 4690 packed integers, 16/24/32/64-bit LE decimals, 128/256-bit
///   arbitrary-precision decimals, and delimited/EOF packed streams.
/// - **Floating Point (`2`, `27`)**: Big- and little-endian IEEE-754 `xs:float`/`xs:double`.
/// - **Boolean (`3`, `14`, `26`)**: Custom true/false tokens, LE/BE 16/32-bit, `u32::MAX` rep,
///   `> 32`-bit SDE, and default non-zero truthiness.
/// - **HexBinary & Bit Bounds (`4`–`5`, `11`, `16`, `32`, `41`, `45`)**: Zero-bit / over-width
///   integer SDEs, 12-bit / 4-bit partial-byte `xs:hexBinary`, and `max_hex_binary_length_in_bytes`.
/// - **Calendars (`12`, `23`, `31`, `35`–`37`, `40`, `43`, `45`)**: `Packed`, `Bcd`, `Ibm4690Packed`,
///   `BinarySeconds`, `BinaryMilliseconds`, invalid BCD nibbles, and negative packed sign rejection.
/// - **Strings & Delimiters (`9`–`10`, `18`–`21`, `28`, `38`, `46`)**: `Bits`/`Hex`/`Base4`/`Octal`/
///   `Dfi264Dui001` sub-byte encodings, multi-byte UTF-8, strict `X-DFDL-*` lookup, and
///   standalone CR / CRLF matching for `%WSP;`, `%WSP*;`, `%WSP+;`, and `%NL;`.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (Whitespace & Newline Character Classes)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (Sub-Byte Binary Encodings)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Explicit Length & `lengthUnits`)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers & Virtual Decimal Point)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary Floats)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Binary Calendars)
/// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`xs:hexBinary` Length Semantics)
///
/// # Test Execution Notes
/// - Most cases invoke `ParserEngine::parse_binary_value` directly with explicit `Option<usize>`
///   lengths measured in `props.length_units` (`Bytes`, `Bits`, or `Characters`).
/// - Passing `None` as the explicit length exercises implicit type widths (e.g., 32-bit `xs:float`,
///   64-bit `xs:double`) or delimited/EOF scanning when `LengthKind::Delimited` is configured.
#[test]
fn test_binary_parser_comprehensive_coverage() {
    use dfdl_sir::types::{BinaryBooleanRep, BinaryCalendarRep, BinaryNumberRep, LengthUnits};

    // 1. format_virtual_decimal: verify decimal-point insertion and trailing/leading zero padding.
    // Positive virtual point shifts decimal point left; negative virtual point appends zeros.
    // Zero virtual point leaves the integer string unscaled.
    // Unscaled integer `12345` with virtual point `0`:
    assert_eq!(ParserEngine::format_virtual_decimal(12345, 0), "12345");
    // Negative scale (-2) multiplies by 10^2 via two trailing zeros.
    assert_eq!(ParserEngine::format_virtual_decimal(12345, -2), "1234500");
    // Positive scale (2) inserts the decimal point two digits from the right.
    assert_eq!(ParserEngine::format_virtual_decimal(12345, 2), "123.45");
    // Small magnitudes must be zero-padded after the decimal point (e.g., 12 * 10^-4 -> "0.0012").
    assert_eq!(ParserEngine::format_virtual_decimal(12, 4), "0.0012");
    // Negative values preserve the leading '-' before the scaled magnitude.
    assert_eq!(ParserEngine::format_virtual_decimal(-12345, 2), "-123.45");
    // Preserve minus sign before leading zero padding on negative sub-unit values.
    assert_eq!(ParserEngine::format_virtual_decimal(-5, 3), "-0.005");
    // Extreme `binaryDecimalVirtualPoint` scales must fail cleanly with `ImplementationLimit` (`AUD-M07`).
    for extreme_scale in [i32::MAX, i32::MIN] {
        assert_eq!(
            ParserEngine::format_virtual_decimal_str("12", extreme_scale)
                .unwrap_err()
                .kind,
            DFDLErrorKind::ImplementationLimit
        );
    }

    // Construct a shared minimal schema for direct `parse_binary_value` calls.
    let schema = dummy_schema();

    // 2. Binary Float & Double (BigEndian IEEE-754 single and double precision per DFDL §13.8).
    // 0x42F6E666 is the IEEE-754 binary32 representation of ~123.45 in network byte order:
    // sign=0, biased exponent=0x85 (unbiased +6 -> 2^6=64), significand=1.92890625 -> 123.45.
    let float_bytes = [0x42, 0xF6, 0xE6, 0x66]; // 123.45f32 in BE
                                                // Wrap the 4-byte float vector in a `SliceByteSource` for streaming:
    let src = SliceByteSource::new(&float_bytes);
    // Configure an MSB-first, BigEndian bit reader backed by the 4-byte slice.
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    // Instantiate a `ParserEngine` bound to `schema` and `reader` positioned at bit offset 0.
    let mut engine = ParserEngine::new(&schema, &mut reader);

    // Explicitly select big-endian IEEE binary representation for `xs:float`.
    let mut props_float = ResolvedProperties::default();
    // Big-endian network byte order puts MSB exponent byte (`0x42`) at offset 0:
    props_float.byte_order = ByteOrder::BigEndian;
    // Ensure binary representation is active (IEEE-754 single precision is the default float rep):
    props_float.representation = Representation::Binary;
    // Length `None` uses the implicit 32-bit width of `xs:float`.
    let val_float = engine
        .parse_binary_value(DfdlSimpleType::Float, &props_float, None)
        .unwrap();
    // Verify parsed IEEE-754 `f32` matches 123.45 within single-precision tolerance.
    if let DfdlValue::Float(f) = val_float {
        assert!((f - 123.45).abs() < 0.01);
    } else {
        // Fail loudly if the engine misclassified `xs:float` as another `DfdlValue` variant.
        panic!("Expected Float");
    }

    // 0x405EDCCCCCCCCCCD is the IEEE-754 binary64 representation of 123.45 in big-endian:
    // sign=0, 11-bit biased exponent=0x405 (+6), 52-bit mantissa=0xEDCCCCCCCCCCD.
    let double_bytes = [0x40, 0x5E, 0xDC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCD]; // 123.45f64 in BE
    let src_d = SliceByteSource::new(&double_bytes);
    // Instantiate a separate 8-byte reader for the `xs:double` test vector.
    let mut reader_d = BitReader::new(
        src_d,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine_d = ParserEngine::new(&schema, &mut reader_d);

    // Use big-endian byte order with default IEEE binary float representation.
    let mut props_double = ResolvedProperties::default();
    // Big-endian order aligns the 64-bit IEEE double with network byte layout:
    props_double.byte_order = ByteOrder::BigEndian;
    // Length `None` uses the implicit 64-bit width of `xs:double`.
    let val_double = engine_d
        .parse_binary_value(DfdlSimpleType::Double, &props_double, None)
        .unwrap();
    // Verify parsed IEEE-754 `f64` matches 123.45 within double-precision tolerance.
    if let DfdlValue::Double(d) = val_double {
        assert!((d - 123.45).abs() < 0.001);
    } else {
        // Guard against unexpected variant return for `xs:double`.
        panic!("Expected Double");
    }

    // 3. Binary Boolean custom representation match and mismatch error (DFDL §13.10).
    // Stream contains two 32-bit big-endian integers: 1 (matches trueRep) and 2 (matches neither).
    let bool_bytes = [0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x02];
    let src_b = SliceByteSource::new(&bool_bytes);
    // Reader advances sequentially through both 32-bit boolean tokens.
    let mut reader_b = BitReader::new(
        src_b,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine_b = ParserEngine::new(&schema, &mut reader_b);

    // Set explicit numeric tokens for both true (`1`) and false (`0`).
    let mut props_bool = ResolvedProperties::default();
    // Only integer values equal to `1` or `0` are valid; all others are processing errors:
    props_bool.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(1);
    props_bool.boolean_mut().binary_boolean_false_rep = BinaryBooleanRep::Value(0);
    // First 32-bit word (1) matches `binaryBooleanTrueRep = 1` (implicit 32-bit width):
    let val_b_true = engine_b
        .parse_binary_value(DfdlSimpleType::Boolean, &props_bool, None)
        .unwrap();
    // Confirm decoded boolean value is `true` before advancing to the second 32-bit word.
    assert_eq!(val_b_true, DfdlValue::Boolean(true));

    // Reading value 2 matches neither 1 nor 0 -> Parse Error
    assert!(engine_b
        .parse_binary_value(DfdlSimpleType::Boolean, &props_bool, None)
        .is_err());

    // 4. Binary integer bit bounds validation (SDE per DFDL §13.7.1).
    // Static bit lengths outside `1..=max_bits_for_type` must fail before consuming data.
    let dummy_bytes = [0xAA, 0xBB];
    let src_lim = SliceByteSource::new(&dummy_bytes);
    // Supply 2 valid bytes so any failure is strictly due to bit-width SDE, not EOF.
    let mut reader_lim = BitReader::new(
        src_lim,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine_lim = ParserEngine::new(&schema, &mut reader_lim);

    // Configure bit-level explicit length units so `Some(len)` is interpreted in bits.
    let mut props_lim = ResolvedProperties::default();
    // Switching from default `Bytes` to `Bits` ensures `Some(0)` and `Some(10)` measure bits:
    props_lim.length_units = LengthUnits::Bits;

    // Unsigned with 0 bits -> SDE (minimum binary integer width is 1 bit).
    // `Some(0)` under `LengthUnits::Bits` fails static bit-width bounds validation before stream reads:
    assert!(engine_lim
        .parse_binary_value(DfdlSimpleType::UnsignedInt, &props_lim, Some(0))
        .is_err());

    // Signed with 0 bits -> SDE (signed two's complement requires at least a sign bit).
    // Even 1-bit signed integers are valid (`-1..=0`), whereas 0 bits cannot represent any signed value:
    assert!(engine_lim
        .parse_binary_value(DfdlSimpleType::Int, &props_lim, Some(0))
        .is_err());

    // Byte with 10 bits (> 8) -> SDE (`xs:byte` cannot exceed 8 bits).
    // Static bit length > 8 on `xs:byte` violates the XSD type's 8-bit maximum storage width:
    assert!(engine_lim
        .parse_binary_value(DfdlSimpleType::Byte, &props_lim, Some(10))
        .is_err());

    // 5. HexBinary length in bits (12 bits rounds up to ceil(12/8) = 2 bytes per DFDL §13.14).
    let hex_data = [0xAB, 0xCD, 0xEF];
    let src_hex = SliceByteSource::new(&hex_data);
    // Back the reader with 3 bytes (`0xAB, 0xCD, 0xEF`); 12 bits reads `0xABC` into 2 output octets.
    let mut reader_hex = BitReader::new(
        src_hex,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine_hex = ParserEngine::new(&schema, &mut reader_hex);

    // Request 12 bits of `xs:hexBinary` and confirm the resulting octet vector has length 2.
    let mut props_hex = ResolvedProperties::default();
    // Select `LengthUnits::Bits` so `Some(12)` specifies exact bit length rather than bytes:
    props_hex.length_units = LengthUnits::Bits;
    let hex_val = engine_hex
        .parse_binary_value(DfdlSimpleType::HexBinary, &props_hex, Some(12))
        .unwrap();
    if let DfdlValue::HexBinary(b) = hex_val {
        // Confirm ceiling byte count: ceil(12 / 8) = 2 bytes.
        assert_eq!(b.len(), 2);
    } else {
        // Guard against unexpected variant return for `xs:hexBinary`.
        panic!("Expected HexBinary");
    }

    // 6. Packed decimal negative rejection when decimalSigned='no' (DFDL §13.7).
    // `0x12, 0x3D` encodes -123 (`0xD` negative sign nibble).
    let neg_packed = [0x12, 0x3D]; // -123 in packed decimal
    let src_pack = SliceByteSource::new(&neg_packed);
    // First pass tests `xs:decimal` under `decimalSigned = false`.
    let mut reader_pack = BitReader::new(
        src_pack,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine_pack = ParserEngine::new(&schema, &mut reader_pack);

    // Configure packed decimal with `decimalSigned = false` (only non-negative decimal values allowed).
    let mut props_pack = ResolvedProperties::default();
    // Packed nibble layout puts digits high-to-low, ending with sign nibble in the last byte's low half:
    props_pack.binary_number_rep = BinaryNumberRep::Packed;
    // Disable signed `xs:decimal` parsing so trailing `0xD` is rejected:
    props_pack.decimal_signed = false;
    // `xs:decimal` honors `decimalSigned="no"` and rejects negative sign nibbles.
    assert!(engine_pack
        .parse_binary_value(DfdlSimpleType::Decimal, &props_pack, Some(2))
        .is_err());
    // Integer types ignore `decimalSigned="no"` (always signed unless an unsigned XSD type).
    let mut reader_pack_int = BitReader::new(
        SliceByteSource::new(&neg_packed),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Construct a separate engine over a fresh reader positioned at offset 0:
    let mut engine_pack_int = ParserEngine::new(&schema, &mut reader_pack_int);
    // `xs:int` decodes `[0x12, 0x3D]` as `-123` despite `decimalSigned = false`.
    assert_eq!(
        engine_pack_int
            .parse_binary_value(DfdlSimpleType::Int, &props_pack, Some(2))
            .unwrap(),
        DfdlValue::Int(-123)
    );

    // 7. Packed decimal valid conversions across types.
    // Local helper that instantiates a fresh BigEndian MSB-first reader per test vector.
    // Accepts optional explicit length in the units configured on `p` (`Bytes` or `Bits`).
    let parse_bin =
        |bytes: &[u8], st: DfdlSimpleType, p: &ResolvedProperties, len: Option<usize>| {
            // Isolate each test vector inside its own `SliceByteSource` and `BitReader`:
            let src = SliceByteSource::new(bytes);
            let mut reader =
                BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut eng = ParserEngine::new(&schema, &mut reader);
            eng.parse_binary_value(st, p, len)
        };

    // `0x01, 0x2C` encodes +12 (`0xC` positive sign nibble) across 2 bytes.
    let pos_packed = [0x01, 0x2C]; // +12 in packed decimal (2 bytes)
                                   // Re-enable `decimal_signed` so `xs:decimal` also accepts signed packed sign nibbles (`C`/`D`):
    props_pack.decimal_signed = true;

    // Verify narrowing and widening conversions for all signed, unsigned, and decimal XSD targets.
    // 16-bit signed (`i16`) and 8-bit signed (`i8`) conversions:
    // `+12` fits comfortably within `i16::MIN..=i16::MAX` and `i8::MIN..=i8::MAX`.
    // Verify 16-bit signed `Short`:
    assert_eq!(
        parse_bin(&pos_packed, DfdlSimpleType::Short, &props_pack, Some(2)).unwrap(),
        DfdlValue::Short(12)
    );
    // Verify 8-bit signed `Byte`:
    assert_eq!(
        parse_bin(&pos_packed, DfdlSimpleType::Byte, &props_pack, Some(2)).unwrap(),
        DfdlValue::Byte(12)
    );
    // 64-bit (`u64`), 32-bit (`u32`), 16-bit (`u16`), and 8-bit (`u8`) unsigned integer conversions:
    // Signed packed positive `0xC` sign nibble is valid for unsigned integer targets as long as magnitude >= 0.
    // Verify 64-bit `UnsignedLong`:
    assert_eq!(
        parse_bin(
            &pos_packed,
            DfdlSimpleType::UnsignedLong,
            &props_pack,
            Some(2)
        )
        .unwrap(),
        DfdlValue::UnsignedLong(12)
    );
    // Verify 32-bit `UnsignedInt`:
    assert_eq!(
        parse_bin(
            &pos_packed,
            DfdlSimpleType::UnsignedInt,
            &props_pack,
            Some(2)
        )
        .unwrap(),
        DfdlValue::UnsignedInt(12)
    );
    // Verify 16-bit `UnsignedShort`:
    assert_eq!(
        parse_bin(
            &pos_packed,
            DfdlSimpleType::UnsignedShort,
            &props_pack,
            Some(2)
        )
        .unwrap(),
        DfdlValue::UnsignedShort(12)
    );
    // Verify 8-bit `UnsignedByte`:
    assert_eq!(
        parse_bin(
            &pos_packed,
            DfdlSimpleType::UnsignedByte,
            &props_pack,
            Some(2)
        )
        .unwrap(),
        DfdlValue::UnsignedByte(12)
    );
    // Arbitrary-precision decimal canonical string (`"12"`):
    // Packed `xs:decimal` strips leading zeros from `"012"` to produce `"12"`.
    assert_eq!(
        parse_bin(&pos_packed, DfdlSimpleType::Decimal, &props_pack, Some(2)).unwrap(),
        DfdlValue::Decimal("12".into())
    );

    // Packed decimal out of range for Byte (12345 > i8::MAX) but valid for Short (<= i16::MAX).
    let big_packed = [0x12, 0x34, 0x5C]; // +12345
                                         // Reject when targeting 8-bit signed `xs:byte` (max 127); accept for 16-bit signed `xs:short` (max 32767).
    assert!(parse_bin(&big_packed, DfdlSimpleType::Byte, &props_pack, Some(3)).is_err());
    assert!(parse_bin(&big_packed, DfdlSimpleType::Short, &props_pack, Some(3)).is_ok());

    // 8. BCD conversions across types and errors (unsigned nibble pairs 0..9 per DFDL §13.7).
    let bcd_data = [0x12, 0x34]; // 1234 in BCD
    let mut props_bcd = ResolvedProperties::default();
    // BCD uses all nibbles (`0..9`) for decimal digits without a trailing sign nibble:
    props_bcd.binary_number_rep = BinaryNumberRep::Bcd;

    // 1234 fits in Int, Short, UnsignedLong, UnsignedInt, and UnsignedShort, but overflows Byte.
    // Signed 32-bit and 16-bit BCD targets:
    // 1234 <= `i32::MAX` and `i16::MAX`, so both signed types decode `[0x12, 0x34]` cleanly:
    // Verify 32-bit signed `Int`:
    assert_eq!(
        parse_bin(&bcd_data, DfdlSimpleType::Int, &props_bcd, Some(2)).unwrap(),
        DfdlValue::Int(1234)
    );
    // Verify 16-bit signed `Short`:
    assert_eq!(
        parse_bin(&bcd_data, DfdlSimpleType::Short, &props_bcd, Some(2)).unwrap(),
        DfdlValue::Short(1234)
    );
    // Unsigned 64-bit, 32-bit, and 16-bit BCD targets:
    // Unsigned integral targets share the same upper-bound check against `u64`/`u32`/`u16`:
    // Verify 64-bit `UnsignedLong`:
    assert_eq!(
        parse_bin(&bcd_data, DfdlSimpleType::UnsignedLong, &props_bcd, Some(2)).unwrap(),
        DfdlValue::UnsignedLong(1234)
    );
    // Verify 32-bit `UnsignedInt`:
    assert_eq!(
        parse_bin(&bcd_data, DfdlSimpleType::UnsignedInt, &props_bcd, Some(2)).unwrap(),
        DfdlValue::UnsignedInt(1234)
    );
    // Verify 16-bit `UnsignedShort`:
    assert_eq!(
        parse_bin(
            &bcd_data,
            DfdlSimpleType::UnsignedShort,
            &props_bcd,
            Some(2)
        )
        .unwrap(),
        DfdlValue::UnsignedShort(1234)
    );
    // 1234 exceeds `i8::MAX` (127), so `xs:byte` must reject it.
    assert!(parse_bin(&bcd_data, DfdlSimpleType::Byte, &props_bcd, Some(2)).is_err()); // 1234 > 127

    // BCD invalid nibble: low nibble `0xF` is not a valid decimal digit (0..=9).
    // Even though `0xF` is a packed unsigned sign nibble, pure BCD treats every nibble as a digit:
    let bad_bcd = [0x1F];
    assert!(parse_bin(&bad_bcd, DfdlSimpleType::Int, &props_bcd, Some(1)).is_err());

    // 9. Sub-byte binary strings (X-DFDL-BITS, X-DFDL-HEX per DFDL §11.4).
    // `0xA5` = `1010_0101` in binary: 4-bit `Bits` yields "1010"; 2-nibble `Hex` yields "A5".
    let bits_data = [0xA5]; // 10100101
    let mut props_sub = ResolvedProperties::default();
    // Sub-byte character encodings (`Bits`/`Hex`) operate cleanly under `Representation::Binary`:
    props_sub.representation = Representation::Binary;
    // `EncodingKind::Bits` maps each consumed bit sequentially to `'0'` or `'1'`:
    props_sub.encoding = EncodingKind::Bits;
    // Read 4 individual bits (`1`, `0`, `1`, `0`) under default `LengthUnits::Characters`.
    let val_bits = parse_bin(&bits_data, DfdlSimpleType::String, &props_sub, Some(4)).unwrap();
    // Confirm MSB-first bit order extracted the upper nibble `0b1010`:
    assert_eq!(val_bits, DfdlValue::String("1010".into()));

    // Switch to 4-bit hex nibbles (`X-DFDL-HEX-LSBF`/`MSBF`) and read 2 characters ("A" and "5").
    props_sub.encoding = EncodingKind::Hex;
    // Two 4-bit nibbles from `0xA5` consume the entire single byte:
    let val_hex_s = parse_bin(&bits_data, DfdlSimpleType::String, &props_sub, Some(2)).unwrap();
    // Confirm uppercase hex formatting for each 4-bit code unit:
    assert_eq!(val_hex_s, DfdlValue::String("A5".into()));

    // 10. UTF-8 binary string by characters lengthUnits (2 characters spanning 3 UTF-8 bytes).
    let utf8_chars_data = [0x41, 0xC3, 0xA9]; // "Aé" (2 characters, 3 bytes)
    let mut props_u8 = ResolvedProperties::default();
    // Character-measured binary strings decode full multi-byte Unicode scalar values per unit:
    props_u8.representation = Representation::Binary;
    props_u8.encoding = EncodingKind::Utf8;
    props_u8.length_units = LengthUnits::Characters;
    // `Some(2)` characters consumes 1 ASCII byte (`0x41`) plus 2 UTF-8 bytes (`0xC3, 0xA9`).
    let val_u8 = parse_bin(&utf8_chars_data, DfdlSimpleType::String, &props_u8, Some(2)).unwrap();
    // Confirm decoded Rust `String` equals `"A\u{00E9}"`:
    assert_eq!(val_u8, DfdlValue::String("Aé".into()));

    // 11. HexBinary max length limit guard (`max_hex_binary_length_in_bytes` = 2 vs 3-byte input).
    // Tunable `max_hex_binary_length_in_bytes` protects against unbounded hexBinary allocation:
    let schema_hex_lim = dummy_schema_with_max_hex(Some(2));
    let raw_hex = [0x11, 0x22, 0x33];
    let src_hl = SliceByteSource::new(&raw_hex);
    // Wrap the 3-byte hex buffer and test against schema configured with 2-byte cap.
    let mut reader_hl = BitReader::new(
        src_hl,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine_hl = ParserEngine::new(&schema_hex_lim, &mut reader_hl);
    // Default byte length units interpret `Some(3)` as 3 raw octets:
    let mut props_hl = ResolvedProperties::default();
    props_hl.representation = Representation::Binary;
    // Requesting 3 bytes exceeds the 2-byte schema tunable limit and must return an error.
    assert!(engine_hl
        .parse_binary_value(DfdlSimpleType::HexBinary, &props_hl, Some(3))
        .is_err());

    // 12. Binary Calendar (Packed positive & negative error, BCD valid & invalid nibble, IBM4690Packed).
    // `yyyyMMdd` requires 8 digits: 5-byte packed holds 9 digits + sign nibble (`020261007` + `C`).
    let mut props_cal = ResolvedProperties::default();
    // Configure explicit pattern mode (`calendarPatternKind="explicit"`) with packed binary calendar rep:
    props_cal.representation = Representation::Binary;
    // Packed calendar stores decimal date digits followed by a mandatory positive sign nibble (`C`/`F`):
    props_cal.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Packed;
    props_cal.calendar_mut().calendar_pattern_kind_explicit = true;
    props_cal.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
    // Leading `0` digit pads the 9-digit 5-byte packed calendar field to match 8-digit `yyyyMMdd`.
    let cal_bytes = [0x02, 0x02, 0x61, 0x00, 0x7C]; // 020261007 + C -> digits ends with 20261007
    let v_date = parse_bin(&cal_bytes, DfdlSimpleType::Date, &props_cal, Some(5));
    // Positive `0xC` sign nibble parses cleanly to `2026-10-07`.
    assert!(v_date.is_ok());

    // Negative packed sign `0xD` is invalid for calendar types (dates/times cannot be negative packed numbers).
    let cal_neg_bytes = [0x02, 0x02, 0x61, 0x00, 0x7D]; // Negative D -> error
    assert!(parse_bin(&cal_neg_bytes, DfdlSimpleType::Date, &props_cal, Some(5)).is_err());

    // Switch to BCD calendar: 4 bytes = 8 decimal digits (`20261007`), no sign nibble.
    props_cal.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
    let cal_bcd = [0x20, 0x26, 0x10, 0x07];
    // Valid 8-digit BCD calendar matches `"yyyyMMdd"`:
    assert!(parse_bin(&cal_bcd, DfdlSimpleType::Date, &props_cal, Some(4)).is_ok());
    // High nibble `0xA` and low nibble `0xF` must both fail strict BCD digit validation.
    // High nibble `0xA` (> 9) in byte 0 triggers a parse error:
    let cal_bad_bcd_high = [0xA0, 0x26, 0x10, 0x07];
    assert!(parse_bin(&cal_bad_bcd_high, DfdlSimpleType::Date, &props_cal, Some(4)).is_err());
    // Low nibble `0xF` (> 9) in byte 0 also triggers a parse error:
    let cal_bad_bcd_low = [0x0F, 0x26, 0x10, 0x07];
    assert!(parse_bin(&cal_bad_bcd_low, DfdlSimpleType::Date, &props_cal, Some(4)).is_err());

    // IBM 4690 packed treats nibble-digits with no `0xD` negative prefix as unsigned/positive.
    props_cal.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Ibm4690Packed;
    // Reuse the 4-byte `20261007` payload to verify positive IBM 4690 date parsing:
    assert!(parse_bin(&cal_bcd, DfdlSimpleType::Date, &props_cal, Some(4)).is_ok());

    // 13. Binary Decimal LittleEndian (16, 24, 32, 64-bit) with virtual point = 2 (scale 10^-2).
    let mut props_dec = ResolvedProperties::default();
    // Configure signed little-endian two's complement integer shifted by 10^-2:
    props_dec.representation = Representation::Binary;
    // Little-endian stores the least-significant byte at offset 0:
    props_dec.byte_order = ByteOrder::LittleEndian;
    // Positive `binary_decimal_virtual_point = 2` shifts the decimal point 2 digits left:
    props_dec.binary_decimal_virtual_point = 2;
    props_dec.decimal_signed = true;
    // Widths `16`, `24`, `32`, and `64` below are measured in bits:
    props_dec.length_units = LengthUnits::Bits;

    // 0x04D2 = 1234 -> 12.34 across 16-bit, 32-bit, and 64-bit widths; 0x01E240 = 123456 -> 1234.56 (24-bit).
    let d16 = [0xD2, 0x04]; // 1234 in LE
                            // 16-bit LE two's complement decodes `0x04D2` = 1234 -> `"12.34"`:
    assert_eq!(
        parse_bin(&d16, DfdlSimpleType::Decimal, &props_dec, Some(16)).unwrap(),
        DfdlValue::Decimal("12.34".into())
    );

    // Non-power-of-two 24-bit (3-byte) little-endian integer.
    let d24 = [0x40, 0xE2, 0x01]; // 123456 in LE 24-bit
                                  // 3 bytes in LE reconstruct `0x01E240` = 123456 -> `"1234.56"`:
    assert_eq!(
        parse_bin(&d24, DfdlSimpleType::Decimal, &props_dec, Some(24)).unwrap(),
        DfdlValue::Decimal("1234.56".into())
    );

    // 32-bit little-endian integer with virtual point scaling (`[0xD2, 0x04, 0x00, 0x00]` = 1234).
    let d32 = [0xD2, 0x04, 0x00, 0x00];
    assert_eq!(
        parse_bin(&d32, DfdlSimpleType::Decimal, &props_dec, Some(32)).unwrap(),
        DfdlValue::Decimal("12.34".into())
    );

    // 64-bit little-endian integer with virtual point scaling.
    let d64 = [0xD2, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
    assert_eq!(
        parse_bin(&d64, DfdlSimpleType::Decimal, &props_dec, Some(64)).unwrap(),
        DfdlValue::Decimal("12.34".into())
    );

    // 13b. Arbitrary-precision Binary Decimal (>64 bits: 128-bit unsigned and 256-bit signed).
    // Exercises multi-limb big-integer decoding when bit length exceeds native `u64`/`i64`.
    let mut props_bigdec = ResolvedProperties::default();
    // Big-endian bytes feed the multi-precision accumulator from most-significant byte downward:
    props_bigdec.representation = Representation::Binary;
    props_bigdec.byte_order = ByteOrder::BigEndian;
    props_bigdec.length_units = LengthUnits::Bytes;

    // 16-byte big-endian unsigned integer: 0x1999999999999999 = 1844674407370955161.
    // Upper 8 bytes are zero so the 128-bit value tests multi-byte big-int decoding without overflowing u64 magnitude.
    let d128 = [
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x19, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99,
        0x99,
    ];
    assert_eq!(
        parse_bin(&d128, DfdlSimpleType::Decimal, &props_bigdec, Some(16)).unwrap(),
        DfdlValue::Decimal("1844674407370955161".into())
    );

    // 32-byte (256-bit) big-endian two's complement negative integer: -2^64 = -18446744073709551616.
    // Fill upper 24 bytes with `0xFF` (sign extension) and low 8 bytes with `0x00`.
    let mut d256_neg = [0xFFu8; 32];
    // Clear lower 64 bits so the two's complement bit pattern equals exactly `-2^64`:
    for b in &mut d256_neg[24..32] {
        *b = 0x00;
    }
    // Enable signed interpretation so leading `0xFF` sign-extends via two's complement negation:
    props_bigdec.decimal_signed = true;
    // Verify arbitrary-precision decimal negation outputs `-2^64` without 64-bit or 128-bit truncation:
    assert_eq!(
        parse_bin(&d256_neg, DfdlSimpleType::Decimal, &props_bigdec, Some(32)).unwrap(),
        DfdlValue::Decimal("-18446744073709551616".into())
    );

    // 14. Binary Boolean LittleEndian (16, 32-bit; > 32 bits rejected per DFDL §13.10).
    let mut props_bool2 = ResolvedProperties::default();
    // Configure explicit 1/0 boolean reps in little-endian bit-counted units:
    props_bool2.representation = Representation::Binary;
    props_bool2.byte_order = ByteOrder::LittleEndian;
    props_bool2.length_units = LengthUnits::Bits;
    // Explicit `Value(1)` / `Value(0)` require exact numeric equality after endian conversion:
    props_bool2.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(1);
    props_bool2.boolean_mut().binary_boolean_false_rep = BinaryBooleanRep::Value(0);

    // 16-bit and 32-bit little-endian true/false reps match; 64-bit static length is an SDE.
    // `[0x01, 0x00]` in 16-bit LE = 1 (true); `[0x00, 0x00]` = 0 (false):
    assert_eq!(
        parse_bin(
            &[0x01, 0x00],
            DfdlSimpleType::Boolean,
            &props_bool2,
            Some(16)
        )
        .unwrap(),
        DfdlValue::Boolean(true)
    );
    assert_eq!(
        parse_bin(
            &[0x00, 0x00],
            DfdlSimpleType::Boolean,
            &props_bool2,
            Some(16)
        )
        .unwrap(),
        DfdlValue::Boolean(false)
    );
    // 32-bit LE `[0x01, 0x00, 0x00, 0x00]` = 1 (true):
    assert_eq!(
        parse_bin(
            &[0x01, 0x00, 0x00, 0x00],
            DfdlSimpleType::Boolean,
            &props_bool2,
            Some(32)
        )
        .unwrap(),
        DfdlValue::Boolean(true)
    );
    // 64-bit binary boolean violates the 32-bit maximum width in DFDL §13.10.
    // Static `Some(64)` triggers `SchemaDefinition` before reading all 8 bytes.
    assert_eq!(
        parse_bin(
            &[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            DfdlSimpleType::Boolean,
            &props_bool2,
            Some(64)
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 15. Binary Integers with LittleEndian across all 8-, 16-, 32-, and 64-bit signed/unsigned types.
    let mut props_int = ResolvedProperties::default();
    // `ByteOrder::LittleEndian` swaps byte significance for multi-byte integral widths (`16`, `32`, `64` bits):
    props_int.representation = Representation::Binary;
    props_int.byte_order = ByteOrder::LittleEndian;

    // `0x2A` = 42 in least-significant byte first.
    // Implicit widths (`None`): Short=2B, Int=4B, Long=8B, Byte=1B.
    // Signed 16-, 32-, and 64-bit little-endian integers:
    assert_eq!(
        parse_bin(&[0x2A, 0x00], DfdlSimpleType::Short, &props_int, None).unwrap(),
        DfdlValue::Short(42)
    );
    assert_eq!(
        parse_bin(
            &[0x2A, 0x00, 0x00, 0x00],
            DfdlSimpleType::Int,
            &props_int,
            None
        )
        .unwrap(),
        DfdlValue::Int(42)
    );
    assert_eq!(
        parse_bin(
            &[0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            DfdlSimpleType::Long,
            &props_int,
            None
        )
        .unwrap(),
        DfdlValue::Long(42)
    );
    // Unsigned 16-, 32-, and 64-bit little-endian integers:
    assert_eq!(
        parse_bin(
            &[0x2A, 0x00],
            DfdlSimpleType::UnsignedShort,
            &props_int,
            None
        )
        .unwrap(),
        DfdlValue::UnsignedShort(42)
    );
    assert_eq!(
        parse_bin(
            &[0x2A, 0x00, 0x00, 0x00],
            DfdlSimpleType::UnsignedInt,
            &props_int,
            None
        )
        .unwrap(),
        DfdlValue::UnsignedInt(42)
    );
    assert_eq!(
        parse_bin(
            &[0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            DfdlSimpleType::UnsignedLong,
            &props_int,
            None
        )
        .unwrap(),
        DfdlValue::UnsignedLong(42)
    );
    // Single-byte signed (`i8`) and unsigned (`u8`) integers are endianness-invariant:
    assert_eq!(
        parse_bin(&[0x2A], DfdlSimpleType::Byte, &props_int, None).unwrap(),
        DfdlValue::Byte(42)
    );
    assert_eq!(
        parse_bin(&[0x2A], DfdlSimpleType::UnsignedByte, &props_int, None).unwrap(),
        DfdlValue::UnsignedByte(42)
    );

    // 16. HexBinary with Bits lengthUnits and partial byte (4 MSB bits `0xA` shifted into high nibble `0xA0`).
    let mut props_hex = ResolvedProperties::default();
    // Bit-measured hexBinary preserves MSB bit order and zero-pads trailing unused bits of the final octet:
    props_hex.representation = Representation::Binary;
    props_hex.length_units = LengthUnits::Bits;
    props_hex.bit_order = BitOrder::MostSignificantBitFirst;
    // 4 bits read from `0xA0` preserve the upper nibble `0xA` in the output byte `0xA0`.
    assert_eq!(
        parse_bin(&[0xA0], DfdlSimpleType::HexBinary, &props_hex, Some(4)).unwrap(),
        DfdlValue::HexBinary(alloc::vec![0xA0])
    );

    // 17. IBM 4690 packed integer conversion: 1 byte `0x12` with no sign prefix decodes as +12.
    let mut props_ibm = ResolvedProperties::default();
    // Unlike mainframe packed decimal, IBM 4690 omits trailing sign nibble unless negative `0xD` leads:
    props_ibm.binary_number_rep = BinaryNumberRep::Ibm4690Packed;
    props_ibm.decimal_signed = true;
    let ibm_data = [0x12];
    // Verify 1-byte IBM 4690 packed `+12` converts cleanly to `DfdlValue::Short(12)`.
    assert_eq!(
        parse_bin(&ibm_data, DfdlSimpleType::Short, &props_ibm, Some(1)).unwrap(),
        DfdlValue::Short(12)
    );

    // 18. Sub-byte strings (BASE4 and OCTAL per DFDL §11.4).
    // `0x1B` = `00_01_10_11` -> 4 base-4 digits "0123"; `0x2B` = `001_010_11` -> 2 octal digits "12".
    let mut props_sub_types = ResolvedProperties::default();
    // `EncodingKind::Base4` reads 2-bit pairs (`00..11`) and renders ASCII `'0'..='3'`:
    props_sub_types.representation = Representation::Binary;
    props_sub_types.encoding = EncodingKind::Base4;
    assert_eq!(
        parse_bin(&[0x1B], DfdlSimpleType::String, &props_sub_types, Some(4)).unwrap(),
        DfdlValue::String("0123".into())
    );
    // `EncodingKind::Octal` reads 3-bit groups (`000..111`), leaving trailing 2 bits unconsumed on 2 chars:
    props_sub_types.encoding = EncodingKind::Octal;
    assert_eq!(
        parse_bin(&[0x2B], DfdlSimpleType::String, &props_sub_types, Some(2)).unwrap(),
        DfdlValue::String("12".into())
    );

    // 19. Sub-byte string without explicit length reading until EOF (lines 614-622).
    // `len = None` drains remaining full code units from the bit stream until EOF.
    // With `EncodingKind::Octal` (3 bits/char), an 8-bit byte yields 2 octal digits (`0b000`, `0b110`) before partial EOF.
    let sub_unbounded = parse_bin(&[0x1B], DfdlSimpleType::String, &props_sub_types, None).unwrap();
    assert!(matches!(sub_unbounded, DfdlValue::String(_)));

    // 20. Binary string with LengthUnits::Characters and UTF-8 multi-byte characters (lines 629-647).
    // `0xC3 0xA9` = U+00E9 ('é', 2 bytes); `0xE2 0x82 0xAC` = U+20AC ('€', 3 bytes); total = 2 chars.
    let mut props_utf8 = ResolvedProperties::default();
    // Character count reads complete UTF-8 sequences rather than a fixed octet count:
    props_utf8.representation = Representation::Binary;
    props_utf8.encoding = EncodingKind::Utf8;
    props_utf8.length_units = LengthUnits::Characters;
    // 2-byte + 3-byte UTF-8 buffer representing `"é€"`:
    let utf8_data = [0xC3, 0xA9, 0xE2, 0x82, 0xAC];
    let utf8_res = parse_bin(&utf8_data, DfdlSimpleType::String, &props_utf8, Some(2)).unwrap();
    // Confirm exact Unicode scalar reconstruction across variable-width UTF-8 code points:
    assert_eq!(utf8_res, DfdlValue::String("\u{00E9}\u{20AC}".into()));

    // 21. Binary string with LengthUnits::Bits and LengthUnits::Bytes (lines 648-668).
    // 16 bits in ASCII = 2 bytes ("AB"); 4 bytes in ASCII = 4 characters ("Test").
    let mut props_str_bits = ResolvedProperties::default();
    // Bit-length ASCII strings read 8 bits per character sequentially via `BitReader`:
    props_str_bits.representation = Representation::Binary;
    props_str_bits.encoding = EncodingKind::Ascii;
    props_str_bits.length_units = LengthUnits::Bits;
    props_str_bits.bit_order = BitOrder::MostSignificantBitFirst;
    // 16 bits read MSB-first decode to the 2-byte ASCII string `"AB"`.
    let str_bits_res = parse_bin(b"AB", DfdlSimpleType::String, &props_str_bits, Some(16)).unwrap();
    assert_eq!(str_bits_res, DfdlValue::String("AB".into()));

    // Switch to byte length units (`LengthUnits::Bytes`) for fixed 4-byte ASCII decoding.
    let mut props_str_bytes = ResolvedProperties::default();
    // Fixed 4-byte buffer decodes 4 ASCII octets directly:
    props_str_bytes.representation = Representation::Binary;
    props_str_bytes.encoding = EncodingKind::Ascii;
    props_str_bytes.length_units = LengthUnits::Bytes;
    let str_bytes_res =
        parse_bin(b"Test", DfdlSimpleType::String, &props_str_bytes, Some(4)).unwrap();
    // Verify full 4-byte ASCII slice decodes cleanly to `"Test"`:
    assert_eq!(str_bytes_res, DfdlValue::String("Test".into()));

    // 22. Binary Decimal with virtual point (lines 396-402): BCD `1234` * 10^-2 = "12.34".
    let mut props_vdec = ResolvedProperties::default();
    // Implied decimal point shifts BCD integer `1234` left by 2 places:
    props_vdec.representation = Representation::Binary;
    props_vdec.binary_number_rep = BinaryNumberRep::Bcd;
    props_vdec.binary_decimal_virtual_point = 2;
    // Unscaled BCD `[0x12, 0x34]` = 1234 -> `1234 * 10^-2` = `"12.34"`:
    let bcd_dec = parse_bin(&[0x12, 0x34], DfdlSimpleType::Decimal, &props_vdec, Some(2)).unwrap();
    assert_eq!(bcd_dec, DfdlValue::Decimal("12.34".into()));

    // 23. Binary Calendar Date and Time variants (lines 740-744, 809-812).
    // BCD `20261008` with `yyyyMMdd` -> Date; BCD `143000` with `HHmmss` -> Time.
    let mut props_cal_date = ResolvedProperties::default();
    // Configure explicit pattern mode (`yyyyMMdd` = 8 nibbles = 4 bytes) for BCD date:
    props_cal_date.representation = Representation::Binary;
    props_cal_date.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
    props_cal_date.calendar_mut().calendar_pattern_kind_explicit = true;
    props_cal_date.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
    // 4 BCD bytes decode to ISO date `2026-10-08`.
    let date_bcd = parse_bin(
        &[0x20, 0x26, 0x10, 0x08],
        DfdlSimpleType::Date,
        &props_cal_date,
        Some(4),
    )
    .unwrap();
    assert!(matches!(date_bcd, DfdlValue::Date(_)));

    // 3 BCD bytes `[0x14, 0x30, 0x00]` decode under `HHmmss` to `14:30:00`.
    let mut props_cal_time = ResolvedProperties::default();
    // Configure explicit pattern mode (`HHmmss` = 6 nibbles = 3 bytes) for BCD time:
    props_cal_time.representation = Representation::Binary;
    props_cal_time.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
    props_cal_time.calendar_mut().calendar_pattern_kind_explicit = true;
    props_cal_time.calendar_mut().calendar_pattern_prop = Some("HHmmss".into());
    let time_bcd = parse_bin(
        &[0x14, 0x30, 0x00],
        DfdlSimpleType::Time,
        &props_cal_time,
        Some(3),
    )
    .unwrap();
    assert!(matches!(time_bcd, DfdlValue::Time(_)));

    // Negative packed calendar error for Date and Time (`0xD` sign nibble in final byte `0x8D`).
    let mut props_neg_cal = ResolvedProperties::default();
    // Configure explicit pattern `yyyyMMdd` on packed calendar representation:
    props_neg_cal.representation = Representation::Binary;
    props_neg_cal.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Packed;
    props_neg_cal.calendar_mut().calendar_pattern_kind_explicit = true;
    props_neg_cal.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
    // Final nibble `0xD` signals a negative packed number, which is prohibited for calendar fields:
    let neg_packed_data = [0x02, 0x02, 0x61, 0x00, 0x8D];
    // Both `xs:date` and `xs:time` must fail when the packed representation carries a negative sign.
    assert!(parse_bin(
        &neg_packed_data,
        DfdlSimpleType::Date,
        &props_neg_cal,
        Some(5)
    )
    .is_err());
    assert!(parse_bin(
        &neg_packed_data,
        DfdlSimpleType::Time,
        &props_neg_cal,
        Some(5)
    )
    .is_err());

    // 24. Out of range error branches for packed/BCD numbers (lines 235-250, 340-392).
    // `9999999` exceeds 16-bit signed/unsigned and 8-bit signed/unsigned bounds.
    let mut props_packed_err = ResolvedProperties::default();
    // Configure packed representation with explicit 4-byte length (`7` digits + `0xC` sign):
    props_packed_err.binary_number_rep = BinaryNumberRep::Packed;
    let huge_packed = [0x99, 0x99, 0x99, 0x9C];
    // Reject overflow against `xs:short`, `xs:byte`, `xs:unsignedShort`, and `xs:unsignedByte`.
    // Note: `9999999` > `32767` (`i16::MAX`), `127` (`i8::MAX`), `65535` (`u16::MAX`), `255` (`u8::MAX`).
    // 9999999 > i16::MAX (32767):
    assert!(parse_bin(
        &huge_packed,
        DfdlSimpleType::Short,
        &props_packed_err,
        Some(4)
    )
    .is_err());
    // 9999999 > i8::MAX (127):
    assert!(parse_bin(
        &huge_packed,
        DfdlSimpleType::Byte,
        &props_packed_err,
        Some(4)
    )
    .is_err());
    // 9999999 > u16::MAX (65535):
    assert!(parse_bin(
        &huge_packed,
        DfdlSimpleType::UnsignedShort,
        &props_packed_err,
        Some(4)
    )
    .is_err());
    // 9999999 > u8::MAX (255):
    assert!(parse_bin(
        &huge_packed,
        DfdlSimpleType::UnsignedByte,
        &props_packed_err,
        Some(4)
    )
    .is_err());

    // 25. 128-bit integer with insufficient data / EOF (lines 54-65).
    // Both 8-bit (1-byte) and 64-bit (8-byte) buffers must fail with EOF when 128 bits are requested.
    let mut props_128 = ResolvedProperties::default();
    // Configure 128-bit explicit length in `Bits` on `xs:long`:
    props_128.representation = Representation::Binary;
    props_128.length_units = LengthUnits::Bits;
    // 1 byte cannot satisfy 128-bit read:
    assert!(parse_bin(&[0x42], DfdlSimpleType::Long, &props_128, Some(128)).is_err());
    // 8 bytes (64 bits) also fall short of 128 bits:
    let bytes_64 = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
    // Expect EOF / processing error because only 64 of the 128 requested bits exist:
    assert!(parse_bin(&bytes_64, DfdlSimpleType::Long, &props_128, Some(128)).is_err());

    // 26. Boolean representations and byte orders (lines 465, 470, 473, 482, 508).
    // Verify BE 16-bit, LE 32-bit, signed negative `-1` vs `u32::MAX` rep matching,
    // `i64::MAX` / 64-bit SDE enforcement, and default non-zero truthiness (`0x00000005`).
    let mut props_bool_be16 = ResolvedProperties::default();
    // Set 16-bit BigEndian boolean with `binaryBooleanTrueRep = 1` (default falseRep = 0):
    props_bool_be16.representation = Representation::Binary;
    props_bool_be16.byte_order = ByteOrder::BigEndian;
    props_bool_be16.length_units = LengthUnits::Bits;
    props_bool_be16.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(1);
    // 16-bit big-endian `0x0001` matches trueRep `1`.
    assert_eq!(
        parse_bin(
            &[0x00, 0x01],
            DfdlSimpleType::Boolean,
            &props_bool_be16,
            Some(16)
        )
        .unwrap(),
        DfdlValue::Boolean(true)
    );

    let mut props_bool_le32 = ResolvedProperties::default();
    // Set 32-bit LittleEndian boolean with `binaryBooleanTrueRep = 1`:
    props_bool_le32.representation = Representation::Binary;
    props_bool_le32.byte_order = ByteOrder::LittleEndian;
    props_bool_le32.length_units = LengthUnits::Bits;
    props_bool_le32.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(1);
    // 32-bit little-endian `0x00000001` (`[0x01, 0x00, 0x00, 0x00]`) matches trueRep `1`.
    assert_eq!(
        parse_bin(
            &[0x01, 0x00, 0x00, 0x00],
            DfdlSimpleType::Boolean,
            &props_bool_le32,
            Some(32)
        )
        .unwrap(),
        DfdlValue::Boolean(true)
    );

    let mut props_bool_be32 = ResolvedProperties::default();
    // Verify 32-bit BigEndian boolean unsigned rep comparison rules:
    props_bool_be32.representation = Representation::Binary;
    props_bool_be32.byte_order = ByteOrder::BigEndian;
    props_bool_be32.length_units = LengthUnits::Bits;
    // `binaryBooleanTrueRep` is compared as an unsigned 32-bit integer, so `-1` never matches `0xFFFFFFFF`.
    props_bool_be32.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(-1);
    assert!(parse_bin(
        &[0xFF, 0xFF, 0xFF, 0xFF],
        DfdlSimpleType::Boolean,
        &props_bool_be32,
        Some(32)
    )
    .is_err());
    // Static 64-bit boolean length triggers `SchemaDefinition` error per DFDL §13.10.
    props_bool_be32.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(i64::MAX);
    assert_eq!(
        parse_bin(
            &[0x7F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
            DfdlSimpleType::Boolean,
            &props_bool_be32,
            Some(64)
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // `u32::MAX` (4294967295) is the maximum valid unsigned 32-bit rep and matches `[0xFF; 4]`.
    props_bool_be32.boolean_mut().binary_boolean_true_rep =
        BinaryBooleanRep::Value(i64::from(u32::MAX));
    assert_eq!(
        parse_bin(
            &[0xFF, 0xFF, 0xFF, 0xFF],
            DfdlSimpleType::Boolean,
            &props_bool_be32,
            Some(32)
        )
        .unwrap(),
        DfdlValue::Boolean(true)
    );

    // Default boolean rep treats 0 as false and any other 32-bit integer as true.
    let mut props_bool_def = ResolvedProperties::default();
    // With implicit `trueRep`/`falseRep`, `5` (!= 0) evaluates to `Boolean(true)`.
    props_bool_def.representation = Representation::Binary;
    assert_eq!(
        parse_bin(
            &[0x00, 0x00, 0x00, 0x05],
            DfdlSimpleType::Boolean,
            &props_bool_def,
            None
        )
        .unwrap(),
        DfdlValue::Boolean(true)
    );

    // 27. Float LittleEndian (line 518): byte-reversed `0x42F6E666` = 123.45f32.
    let mut props_float_le = ResolvedProperties::default();
    // Configure LittleEndian IEEE-754 single-precision float (`[0x66, 0xE6, 0xF6, 0x42]`):
    props_float_le.representation = Representation::Binary;
    props_float_le.byte_order = ByteOrder::LittleEndian;
    let float_le_bytes = [0x66, 0xE6, 0xF6, 0x42];
    let v_flt_le = parse_bin(
        &float_le_bytes,
        DfdlSimpleType::Float,
        &props_float_le,
        None,
    )
    .unwrap();
    // Confirm byte-swapped float equals 123.45 within single-precision rounding tolerance:
    if let DfdlValue::Float(f) = v_flt_le {
        assert!((f - 123.45).abs() < 0.01);
    }

    // 28. 4-byte UTF-8 character and sub-byte 6-BIT / partial bit string (lines 598, 605, 638, 656).
    // Tests 4-byte astral plane UTF-8 (`U+1F600`), 6-bit DFI-264-DUI-001 character decoding,
    // and non-byte-aligned 7-bit ASCII string extraction.
    let mut props_u8_4 = ResolvedProperties::default();
    // `LengthUnits::Characters` causes the binary string reader to decode 1 complete UTF-8 scalar:
    props_u8_4.representation = Representation::Binary;
    props_u8_4.encoding = EncodingKind::Utf8;
    props_u8_4.length_units = LengthUnits::Characters;
    // 4-byte UTF-8 encoding of grinning face emoji `U+1F600`.
    let emoji_data = [0xF0, 0x9F, 0x98, 0x80];
    // Requesting 1 character consumes all 4 UTF-8 bytes and produces `"😀"`.
    assert_eq!(
        parse_bin(&emoji_data, DfdlSimpleType::String, &props_u8_4, Some(1)).unwrap(),
        DfdlValue::String("😀".into())
    );

    // 6-bit MIL-STD-6016 / DFI-264-DUI-001 character encoding (`bit_width = 6`).
    let mut props_6bit = ResolvedProperties::default();
    // `bit_width: 6` packs 6-bit tactical data-link character codes into the bitstream:
    props_6bit.representation = Representation::Binary;
    props_6bit.encoding = EncodingKind::Dfi264Dui001 { bit_width: 6 };
    props_6bit.length_units = LengthUnits::Bits;
    // Consumes exactly 6 bits from `0x04` and maps code `0b000001` through the 6-bit table.
    let res_6bit = parse_bin(&[0x04], DfdlSimpleType::String, &props_6bit, Some(6)).unwrap();
    assert!(matches!(res_6bit, DfdlValue::String(_)));

    // Non-byte-aligned 7-bit ASCII slice extracted via `BitReader` MSB-first bit stream.
    let mut props_partial = ResolvedProperties::default();
    // Bit-measured ASCII string reads 7 bits without requiring an 8-bit octet boundary:
    props_partial.representation = Representation::Binary;
    props_partial.encoding = EncodingKind::Ascii;
    props_partial.length_units = LengthUnits::Bits;
    props_partial.bit_order = BitOrder::MostSignificantBitFirst;
    // 7 MSB bits of `0b01000001` yield a valid decoded `DfdlValue::String`.
    let res_part = parse_bin(
        &[0b01000001],
        DfdlSimpleType::String,
        &props_partial,
        Some(7),
    )
    .unwrap();
    assert!(matches!(res_part, DfdlValue::String(_)));

    // 29. Binary integer with xs:unsignedLong out of range for negative value (lines 254-258).
    // Packed `-123` (`0x123D`) must fail range validation when target type is `xs:unsignedLong`.
    let mut props_ulong = ResolvedProperties::default();
    // Configure signed packed decimal targeting unsigned 64-bit `xs:unsignedLong`:
    props_ulong.representation = Representation::Binary;
    props_ulong.binary_number_rep = BinaryNumberRep::Packed;
    props_ulong.decimal_signed = true;
    // `0x123D` encodes `-123`, which cannot be represented as `u64`.
    let neg_bytes = [0x12, 0x3D];
    // Parse as `xs:unsignedLong` and capture the range error:
    let err_ulong = parse_bin(
        &neg_bytes,
        DfdlSimpleType::UnsignedLong,
        &props_ulong,
        Some(2),
    )
    .unwrap_err();
    // Verify type-specific range diagnostic names `xs:unsignedLong`:
    assert!(err_ulong
        .message
        .as_str()
        .contains("out of range for type xs:unsignedLong"));

    // 30. BCD out of range checks for integer and unsigned types (lines 340-394).
    // Each test supplies `TYPE::MAX + 1` in BCD to verify exact boundary enforcement.
    let mut props_bcd = ResolvedProperties::default();
    // Configure byte-measured unsigned BCD representation:
    props_bcd.representation = Representation::Binary;
    props_bcd.binary_number_rep = BinaryNumberRep::Bcd;
    props_bcd.length_units = LengthUnits::Bytes;

    // BCD > i32::MAX for Int (2147483648 = 2^31 = i32::MAX + 1, 5 bytes = 10 digits):
    // Note: `0x21, 0x47, 0x48, 0x36, 0x48` encodes `"2147483648"` (i32::MAX + 1).
    let bcd_int_overflow = [0x21, 0x47, 0x48, 0x36, 0x48];
    // Verify `i32` overflow diagnostic names `xs:int`:
    let err_bcd_int =
        parse_bin(&bcd_int_overflow, DfdlSimpleType::Int, &props_bcd, Some(5)).unwrap_err();
    assert!(err_bcd_int
        .message
        .as_str()
        .contains("out of range for type xs:int"));

    // BCD > i16::MAX for Short (32768 = 2^15 = i16::MAX + 1, 3 bytes = 6 digits):
    // `0x03, 0x27, 0x68` encodes `"032768"` (i16::MAX + 1).
    let bcd_short_overflow = [0x03, 0x27, 0x68];
    // Verify `i16` overflow diagnostic names `xs:short`:
    let err_bcd_short = parse_bin(
        &bcd_short_overflow,
        DfdlSimpleType::Short,
        &props_bcd,
        Some(3),
    )
    .unwrap_err();
    assert!(err_bcd_short
        .message
        .as_str()
        .contains("out of range for type xs:short"));

    // BCD > i8::MAX for Byte (128 = 2^7 = i8::MAX + 1, 2 bytes = 4 digits):
    // `0x01, 0x28` encodes `"0128"` (i8::MAX + 1).
    let bcd_byte_overflow = [0x01, 0x28];
    // Verify `i8` overflow diagnostic names `xs:byte`:
    let err_bcd_byte = parse_bin(
        &bcd_byte_overflow,
        DfdlSimpleType::Byte,
        &props_bcd,
        Some(2),
    )
    .unwrap_err();
    assert!(err_bcd_byte
        .message
        .as_str()
        .contains("out of range for type xs:byte"));

    // BCD > u32::MAX for UnsignedInt (4294967296 = 2^32 = u32::MAX + 1, 5 bytes = 10 digits):
    // `0x42, 0x94, 0x96, 0x72, 0x96` encodes `"4294967296"` (u32::MAX + 1).
    let bcd_uint_overflow = [0x42, 0x94, 0x96, 0x72, 0x96];
    // Verify `u32` overflow diagnostic names `xs:unsignedInt`:
    let err_bcd_uint = parse_bin(
        &bcd_uint_overflow,
        DfdlSimpleType::UnsignedInt,
        &props_bcd,
        Some(5),
    )
    .unwrap_err();
    assert!(err_bcd_uint
        .message
        .as_str()
        .contains("out of range for type xs:unsignedInt"));

    // BCD > u16::MAX for UnsignedShort (65536 = 2^16 = u16::MAX + 1, 3 bytes = 6 digits):
    // `0x06, 0x55, 0x36` encodes `"065536"` (u16::MAX + 1).
    let bcd_ushort_overflow = [0x06, 0x55, 0x36];
    // Verify `u16` overflow diagnostic names `xs:unsignedShort`:
    let err_bcd_ushort = parse_bin(
        &bcd_ushort_overflow,
        DfdlSimpleType::UnsignedShort,
        &props_bcd,
        Some(3),
    )
    .unwrap_err();
    assert!(err_bcd_ushort
        .message
        .as_str()
        .contains("out of range for type xs:unsignedShort"));

    // BCD > u8::MAX for UnsignedByte (256 = 2^8 = u8::MAX + 1, 2 bytes = 4 digits):
    // `0x02, 0x56` encodes `"0256"` (u8::MAX + 1).
    let bcd_ubyte_overflow = [0x02, 0x56];
    // Verify `u8` overflow diagnostic names `xs:unsignedByte`:
    let err_bcd_ubyte = parse_bin(
        &bcd_ubyte_overflow,
        DfdlSimpleType::UnsignedByte,
        &props_bcd,
        Some(2),
    )
    .unwrap_err();
    assert!(err_bcd_ubyte
        .message
        .as_str()
        .contains("out of range for type xs:unsignedByte"));

    // BCD Decimal with virtual point (lines 396-402): `1234` with virtual point 2 -> "12.34".
    let mut props_bcd_dec = props_bcd.clone();
    // Divide BCD integer `1234` by `10^2` via `binary_decimal_virtual_point = 2`:
    props_bcd_dec.binary_decimal_virtual_point = 2;
    // Confirm BCD `[0x12, 0x34]` scales to `"12.34"`:
    let bcd_dec = parse_bin(
        &[0x12, 0x34],
        DfdlSimpleType::Decimal,
        &props_bcd_dec,
        Some(2),
    )
    .unwrap();
    assert_eq!(bcd_dec, DfdlValue::Decimal("12.34".into()));

    // 31. Negative packed calendar for xs:date and xs:time (lines 742, 743).
    // Both `0xD` (preferred negative) and `0xB` (alternate negative) sign nibbles are rejected.
    let mut props_packed_cal = ResolvedProperties::default();
    // Calendar properties require explicit pattern mode when `binaryCalendarRep="packed"`:
    props_packed_cal.representation = Representation::Binary;
    props_packed_cal.calendar_mut().binary_calendar_rep =
        dfdl_sir::types::BinaryCalendarRep::Packed;
    props_packed_cal
        .calendar_mut()
        .calendar_pattern_kind_explicit = true;
    props_packed_cal.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
    props_packed_cal.length_units = LengthUnits::Bytes;

    // Test `0xD` negative sign nibble for `xs:date` (`2026010` + `-` sign):
    let neg_packed_date = [0x20, 0x26, 0x01, 0x0D]; // ends in 0x0D (negative)
                                                    // Confirm diagnostic explicitly rejects negative packed number for `xs:date`:
    let err_p_date = parse_bin(
        &neg_packed_date,
        DfdlSimpleType::Date,
        &props_packed_cal,
        Some(4),
    )
    .unwrap_err();
    assert!(err_p_date
        .message
        .as_str()
        .contains("Unable to parse xs:date from negative packed number"));

    // Test `0xB` alternate negative sign nibble for `xs:time` (`1230000` + `-` sign):
    let neg_packed_time = [0x12, 0x30, 0x00, 0x0B]; // ends in 0x0B (negative)
                                                    // Confirm diagnostic explicitly rejects alternate negative `0xB` sign nibble for `xs:time`:
    let err_p_time = parse_bin(
        &neg_packed_time,
        DfdlSimpleType::Time,
        &props_packed_cal,
        Some(4),
    )
    .unwrap_err();
    assert!(err_p_time
        .message
        .as_str()
        .contains("Unable to parse xs:time from negative packed number"));

    // 32. HexBinary exceeding maximum allowed length in bytes (lines 575-582).
    // Exercises the full `parse_document` path with `LengthKind::Delimited` and 4 bytes > limit 2.
    let mut builder_hex = SchemaBuilder::new();
    // Configure schema tunable cap at 2 bytes to verify runtime byte-length enforcement:
    builder_hex.max_hex_binary_length_in_bytes = Some(2);
    // Build a single delimited `xs:hexBinary` root element so `parse_document` enforces `max_hex_binary_length_in_bytes`.
    let elem_hex = dfdl_hir::ir::CompiledElement {
        // Required non-nillable root element (`1..1`) of type `xs:hexBinary`:
        name: QName::local("hex_data"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::HexBinary),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Set binary representation with delimited length kind (consumes up to EOF when no terminator is set).
    let mut props_hex = ResolvedProperties::default();
    // Without a terminator, delimited hexBinary reads all available octets until EOF:
    props_hex.representation = Representation::Binary;
    props_hex.length_kind = LengthKind::Delimited;
    // Register `hex_data` as root and compile semantic schema:
    let hex_id = builder_hex
        .add_term_with_props(
            QName::local("hex_data"),
            TermKind::Element(elem_hex),
            props_hex,
        )
        .unwrap();
    builder_hex.set_root(hex_id);
    let schema_hex = builder_hex.build_semantic().unwrap();
    // Feed 4 bytes to exceed the configured 2-byte cap and verify the diagnostic message.
    let hex_bytes = [0xAA, 0xBB, 0xCC, 0xDD];
    let src_hex = SliceByteSource::new(&hex_bytes);
    // Instantiate reader and `ParserEngine` bound to `schema_hex` (which carries the 2-byte tunable):
    let mut reader_hex = BitReader::new(
        src_hex,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut p_engine_hex = ParserEngine::new(&schema_hex, &mut reader_hex);
    let err_hex = p_engine_hex.parse_document().unwrap_err();
    // Confirm exact length-limit diagnostic mentions 2 bytes:
    assert!(err_hex
        .message
        .as_str()
        .contains("exceeds maximum allowed length of 2 bytes"));

    // 33. BCD valid Byte, UnsignedByte, and Long variants (lines 364, 394, 403).
    // Verifies in-range BCD decoding for 8-bit signed (42), 8-bit unsigned (200), and 64-bit (1234).
    let mut props_bcd_valid = ResolvedProperties::default();
    // Configure explicit 2-byte BCD decoding (`4` decimal digits per 2 bytes):
    props_bcd_valid.representation = Representation::Binary;
    props_bcd_valid.binary_number_rep = BinaryNumberRep::Bcd;
    props_bcd_valid.length_units = LengthUnits::Bytes;

    // `0042` fits in `xs:byte` (`-128..=127`):
    let bcd_byte_val = parse_bin(
        &[0x00, 0x42],
        DfdlSimpleType::Byte,
        &props_bcd_valid,
        Some(2),
    )
    .unwrap();
    assert_eq!(bcd_byte_val, DfdlValue::Byte(42));

    // `0200` fits in `xs:unsignedByte` (`0..=255`):
    let bcd_ubyte_val = parse_bin(
        &[0x02, 0x00],
        DfdlSimpleType::UnsignedByte,
        &props_bcd_valid,
        Some(2),
    )
    .unwrap();
    assert_eq!(bcd_ubyte_val, DfdlValue::UnsignedByte(200));

    // `1234` decodes into `xs:long`:
    let bcd_long_val = parse_bin(
        &[0x12, 0x34],
        DfdlSimpleType::Long,
        &props_bcd_valid,
        Some(2),
    )
    .unwrap();
    assert_eq!(bcd_long_val, DfdlValue::Long(1234));

    // 34. Packed Decimal Long variant (line 296): `[0x12, 0x3C]` -> +123 as `i64`.
    let mut props_packed_long = ResolvedProperties::default();
    // Signed packed `xs:long` reads 3 digits + `0xC` positive sign nibble:
    props_packed_long.representation = Representation::Binary;
    props_packed_long.binary_number_rep = BinaryNumberRep::Packed;
    props_packed_long.length_units = LengthUnits::Bytes;
    props_packed_long.decimal_signed = true;
    // 2-byte packed `+123` (`0x12, 0x3C`) maps cleanly to `DfdlValue::Long(123)`.
    let packed_long_val = parse_bin(
        &[0x12, 0x3C],
        DfdlSimpleType::Long,
        &props_packed_long,
        Some(2),
    )
    .unwrap();
    assert_eq!(packed_long_val, DfdlValue::Long(123));

    // 35. Binary Calendar BinarySeconds and BinaryMilliseconds (lines 803-806, DFDL §13.11.2).
    // 32-bit `BinarySeconds` (4 bytes) and 64-bit `BinaryMilliseconds` (8 bytes) at epoch offset 0.
    let mut props_cal_sec = ResolvedProperties::default();
    // BinarySeconds defaults to 1970-01-01T00:00:00 when `binaryCalendarEpoch` is omitted:
    props_cal_sec.representation = Representation::Binary;
    props_cal_sec.calendar_mut().binary_calendar_rep =
        dfdl_sir::types::BinaryCalendarRep::BinarySeconds;
    props_cal_sec.length_units = LengthUnits::Bytes;
    // 0 seconds since epoch (1970-01-01T00:00:00)
    let cal_sec_val = parse_bin(
        &[0x00, 0x00, 0x00, 0x00],
        DfdlSimpleType::DateTime,
        &props_cal_sec,
        Some(4),
    )
    .unwrap();
    // Confirm result is a `DfdlValue::DateTime` variant representing the epoch instant:
    assert!(matches!(cal_sec_val, DfdlValue::DateTime(_)));

    // 8-byte zero offset under `BinaryMilliseconds` yields epoch `DateTime`.
    let mut props_cal_ms = ResolvedProperties::default();
    // BinaryMilliseconds uses 64-bit signed millisecond deltas relative to epoch:
    props_cal_ms.representation = Representation::Binary;
    props_cal_ms.calendar_mut().binary_calendar_rep =
        dfdl_sir::types::BinaryCalendarRep::BinaryMilliseconds;
    props_cal_ms.length_units = LengthUnits::Bytes;
    let cal_ms_val = parse_bin(
        &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        DfdlSimpleType::DateTime,
        &props_cal_ms,
        Some(8),
    )
    .unwrap();
    // Confirm 8-byte millisecond offset 0 also produces a valid `DfdlValue::DateTime`:
    assert!(matches!(cal_ms_val, DfdlValue::DateTime(_)));

    // 36. Negative packed calendar rejection for DateTime, Date, and Time (lines 688-700).
    // Verifies distinct type-specific diagnostic messages for all three calendar types.
    let mut props_packed_cal = ResolvedProperties::default();
    // Explicit `"yyyyMMdd"` pattern isolates negative sign rejection from pattern-kind errors:
    props_packed_cal.representation = Representation::Binary;
    props_packed_cal.calendar_mut().binary_calendar_rep =
        dfdl_sir::types::BinaryCalendarRep::Packed;
    props_packed_cal
        .calendar_mut()
        .calendar_pattern_kind_explicit = true;
    props_packed_cal.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
    props_packed_cal.length_units = LengthUnits::Bytes;
    // Reject `-123` (`[0x12, 0x3D]`) for `xs:dateTime`:
    let err_dt = parse_bin(
        &[0x12, 0x3D],
        DfdlSimpleType::DateTime,
        &props_packed_cal,
        Some(2),
    )
    .unwrap_err();
    // Verify type-specific diagnostic cites `xs:dateTime`:
    assert!(err_dt
        .message
        .as_str()
        .contains("Unable to parse xs:dateTime from negative packed number"));

    // Reject `-123` (`[0x12, 0x3D]`) for `xs:date`:
    let err_d = parse_bin(
        &[0x12, 0x3D],
        DfdlSimpleType::Date,
        &props_packed_cal,
        Some(2),
    )
    .unwrap_err();
    // Verify type-specific diagnostic cites `xs:date`:
    assert!(err_d
        .message
        .as_str()
        .contains("Unable to parse xs:date from negative packed number"));

    // Reject `-123` (`[0x12, 0x3D]`) for `xs:time`:
    let err_t = parse_bin(
        &[0x12, 0x3D],
        DfdlSimpleType::Time,
        &props_packed_cal,
        Some(2),
    )
    .unwrap_err();
    // Verify type-specific diagnostic cites `xs:time`:
    assert!(err_t
        .message
        .as_str()
        .contains("Unable to parse xs:time from negative packed number"));

    // 37. BCD calendar invalid high and low nibbles (lines 731-741).
    // `0xA0` has invalid high nibble `A`; `0x0A` has invalid low nibble `A`.
    let mut props_bcd_cal = ResolvedProperties::default();
    // Configure explicit pattern BCD `DateTime` decoder to verify nibble-level diagnostics:
    props_bcd_cal.representation = Representation::Binary;
    props_bcd_cal.calendar_mut().binary_calendar_rep = dfdl_sir::types::BinaryCalendarRep::Bcd;
    props_bcd_cal.calendar_mut().calendar_pattern_kind_explicit = true;
    props_bcd_cal.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
    props_bcd_cal.length_units = LengthUnits::Bytes;

    // Invalid high nibble (`0xA` > `9`):
    let err_high =
        parse_bin(&[0xA0], DfdlSimpleType::DateTime, &props_bcd_cal, Some(1)).unwrap_err();
    // Confirm BCD nibble decoder surfaces high-nibble position context:
    assert!(err_high.message.as_str().contains("Invalid high nibble"));

    // Invalid low nibble (`0xA` > `9`):
    let err_low =
        parse_bin(&[0x0A], DfdlSimpleType::DateTime, &props_bcd_cal, Some(1)).unwrap_err();
    // Confirm BCD nibble decoder surfaces low-nibble position context:
    assert!(err_low.message.as_str().contains("Invalid low nibble"));

    // 38. Unrecognized X-DFDL encoding name fails strictly (no silent fallback to ASCII/UTF-8).
    // Confirm `EncodingKind::parse_name` rejects unknown `X-DFDL-*` while valid `Ascii` parses `"AB"`.
    // Rejecting unknown `X-DFDL-*` prevents silent corruption of custom military/legacy bit encodings:
    assert!(EncodingKind::parse_name("X-DFDL-UNKNOWN").is_err());
    let mut props_xdfdl_ascii = ResolvedProperties::default();
    // Known ASCII encoding decodes standard 8-bit octets `"AB"` cleanly:
    props_xdfdl_ascii.representation = Representation::Binary;
    props_xdfdl_ascii.encoding = EncodingKind::Ascii;
    props_xdfdl_ascii.length_units = LengthUnits::Bytes;
    let xdfdl_res = parse_bin(b"AB", DfdlSimpleType::String, &props_xdfdl_ascii, Some(2)).unwrap();
    assert_eq!(xdfdl_res, DfdlValue::String("AB".into()));

    // 39. Decimal little-endian with 8 bits (line 637): single byte `0x2A` = 42.
    let mut props_dec_le = ResolvedProperties::default();
    // Single-byte binary `xs:decimal` under `LittleEndian` decodes `0x2A` -> `"42"`:
    props_dec_le.representation = Representation::Binary;
    props_dec_le.byte_order = ByteOrder::LittleEndian;
    props_dec_le.length_units = LengthUnits::Bytes;
    // 1-byte little-endian `xs:decimal` decodes `0x2A` as `"42"`.
    let dec_le_res = parse_bin(&[0x2A], DfdlSimpleType::Decimal, &props_dec_le, Some(1)).unwrap();
    // Verify canonical decimal string representation `"42"`:
    assert_eq!(dec_le_res, DfdlValue::Decimal("42".into()));

    // 40. Delimited binary integer/packed decimal and delimited binary calendar (lines 156-175, 660-679).
    // Scanner reads packed bytes until the `;` terminator (`0x3B`), without consuming `;` as a nibble.
    let mut props_delim_pack = ResolvedProperties::default();
    // Terminated binary packed scanner stops at `;` (`0x3B`) because `0x3B` ends the delimited element:
    props_delim_pack.representation = Representation::Binary;
    props_delim_pack.binary_number_rep = BinaryNumberRep::Packed;
    props_delim_pack.decimal_signed = true;
    props_delim_pack.terminator_prop = Some(";".into());
    // Packed `+123` (`[0x12, 0x3C]`) followed immediately by `;` (`0x3B`):
    let delim_pack_bytes = [0x12, 0x3C, b';'];
    // Delimited packed integer stops at `;` (`0x3B`) and decodes `[0x12, 0x3C]` -> `123`.
    let val_delim_pack = parse_bin(
        &delim_pack_bytes,
        DfdlSimpleType::Int,
        &props_delim_pack,
        None,
    )
    .unwrap();
    // Confirm `;` delimiter terminated the packed read cleanly:
    assert_eq!(val_delim_pack, DfdlValue::Int(123));

    // Delimited packed calendar stops scanning at `;` and parses the preceding 5 bytes (`020261007C`).
    let mut props_delim_cal = ResolvedProperties::default();
    // Explicit delimited lengthKind instructs packed calendar parser to scan until `;` terminator:
    props_delim_cal.representation = Representation::Binary;
    props_delim_cal.length_kind = LengthKind::Delimited;
    props_delim_cal.calendar_mut().binary_calendar_rep = dfdl_sir::types::BinaryCalendarRep::Packed;
    props_delim_cal
        .calendar_mut()
        .calendar_pattern_kind_explicit = true;
    props_delim_cal.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
    props_delim_cal.terminator_prop = Some(";".into());
    // 5-byte packed date `20261007` + sign `C` terminated by `;`:
    let delim_cal_bytes = [0x02, 0x02, 0x61, 0x00, 0x7C, b';'];
    let val_delim_cal = parse_bin(
        &delim_cal_bytes,
        DfdlSimpleType::Date,
        &props_delim_cal,
        None,
    )
    .unwrap();
    // Confirm `;`-terminated packed calendar produced a valid `DfdlValue::Date`:
    assert!(matches!(val_delim_cal, DfdlValue::Date(_)));

    // 41. Delimited HexBinary with length = None and dynamic_len = None (lines 509-516, 523-527).
    // Reads raw octets up to EOF when no explicit length or terminator is present.
    let mut props_hb_delim = ResolvedProperties::default();
    // No terminator configured -> EOF bounds the delimited `xs:hexBinary` payload:
    props_hb_delim.representation = Representation::Binary;
    props_hb_delim.length_kind = LengthKind::Delimited;
    // `[0xDE, 0xAD]` drains to EOF and returns `HexBinary([0xDE, 0xAD])`.
    let hb_delim_res = parse_bin(
        &[0xDE, 0xAD],
        DfdlSimpleType::HexBinary,
        &props_hb_delim,
        None,
    )
    .unwrap();
    // Verify all 2 bytes before EOF were captured verbatim:
    assert_eq!(hb_delim_res, DfdlValue::HexBinary(alloc::vec![0xDE, 0xAD]));

    // 42. Delimited packed decimal reaching EOF without terminator (line 171).
    // EOF acts as an implicit enclosing boundary for the delimited packed value.
    let delim_pack_eof = [0x12, 0x3C];
    // Reuses `props_delim_pack` (`terminator = ";"`): EOF satisfies delimited boundary without error.
    let val_pack_eof = parse_bin(
        &delim_pack_eof,
        DfdlSimpleType::Int,
        &props_delim_pack,
        None,
    )
    .unwrap();
    // Confirm EOF-terminated packed `xs:int` equals `123`:
    assert_eq!(val_pack_eof, DfdlValue::Int(123));

    // 43. Delimited binary calendar reaching EOF and with terminator (lines 656-673).
    // Verify both EOF-terminated and explicit `;`-terminated packed calendar slices succeed.
    let delim_cal_eof = [0x02, 0x02, 0x61, 0x00, 0x7C];
    // Even with `terminator_prop = Some(";")`, EOF terminates delimited calendar scan cleanly:
    let val_cal_eof =
        parse_bin(&delim_cal_eof, DfdlSimpleType::Date, &props_delim_cal, None).unwrap();
    // Verify EOF-bounded packed calendar produced `DfdlValue::Date`:
    assert!(matches!(val_cal_eof, DfdlValue::Date(_)));

    // Clone properties with explicit `;` terminator and parse `;`-delimited calendar slice.
    let mut props_term_cal = props_delim_cal.clone();
    // Explicitly reassert `;` terminator on cloned calendar properties:
    props_term_cal.terminator_prop = Some(";".into());
    // 5-byte packed date `20261007` (`0x02 0x02 0x61 0x00 0x7C`) followed immediately by `;`:
    let delim_cal_term = [0x02, 0x02, 0x61, 0x00, 0x7C, b';'];
    let val_cal_term =
        parse_bin(&delim_cal_term, DfdlSimpleType::Date, &props_term_cal, None).unwrap();
    // Verify `;`-terminated packed calendar produced `DfdlValue::Date`:
    assert!(matches!(val_cal_term, DfdlValue::Date(_)));

    // 44. Delimited binary packed integer with terminator and EOF (lines 156-174).
    // Exercises `LengthKind::Delimited` explicitly with `xs:long` for both `;` and EOF.
    let mut props_term_packed = ResolvedProperties::default();
    // Configure explicit `LengthKind::Delimited` on 64-bit `xs:long` packed representation:
    props_term_packed.representation = Representation::Binary;
    props_term_packed.length_kind = LengthKind::Delimited;
    props_term_packed.binary_number_rep = BinaryNumberRep::Packed;
    props_term_packed.terminator_prop = Some(";".into());
    // Terminator-bounded packed `xs:long` stops scanning at `b';'` (`0x3B`):
    let delim_packed_term = [0x12, 0x3C, b';'];
    let val_packed_term = parse_bin(
        &delim_packed_term,
        DfdlSimpleType::Long,
        &props_term_packed,
        None,
    )
    .unwrap();
    assert_eq!(val_packed_term, DfdlValue::Long(123));
    // EOF-bounded packed `xs:long` stops cleanly when the slice ends:
    let val_packed_eof = parse_bin(
        &[0x12, 0x3C],
        DfdlSimpleType::Long,
        &props_term_packed,
        None,
    )
    .unwrap();
    assert_eq!(val_packed_eof, DfdlValue::Long(123));

    // 45. Binary packed calendar negative sign (lines 682-694) & HexBinary max length guard.
    // Negative packed calendar `[0x02, 0x02, 0x61, 0x00, 0x7D]` fails on `xs:date`.
    let neg_cal_bytes = [0x02, 0x02, 0x61, 0x00, 0x7D];
    let err_cal_neg = parse_bin(
        &neg_cal_bytes,
        DfdlSimpleType::Date,
        &props_delim_cal,
        Some(5),
    )
    .unwrap_err();
    // Confirm diagnostic identifies `xs:date` negative packed calendar failure:
    assert!(err_cal_neg
        .message
        .as_str()
        .contains("Unable to parse xs:date from negative packed number"));

    // 45. HexBinary exceeding max allowed length in bytes via parse_binary_value (lines 523-531).
    // Direct `parse_binary_value` call enforces `max_hex_binary_length_in_bytes` on delimited reads too.
    let schema_hb_max = dummy_schema_with_max_hex(Some(1));
    let src_hb_max = SliceByteSource::new(&[0x11, 0x22]);
    let mut r_hb_max = BitReader::new(
        src_hb_max,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut eng_hb_max = ParserEngine::new(&schema_hb_max, &mut r_hb_max);
    let mut p_hb_max = ResolvedProperties::default();
    // Delimited binary hexBinary reads up to 2 bytes, exceeding the 1-byte schema cap:
    p_hb_max.representation = Representation::Binary;
    p_hb_max.length_kind = LengthKind::Delimited;
    // 2-byte input exceeds `max_hex_binary_length_in_bytes = Some(1)` and must fail.
    let err_hb_max = eng_hb_max
        .parse_binary_value(DfdlSimpleType::HexBinary, &p_hb_max, None)
        .unwrap_err();
    assert!(err_hb_max
        .message
        .as_str()
        .contains("exceeds maximum allowed length"));

    // 46. Delimiter CR / CRLF matching across WSP, WSP*, WSP+, and NL (DFDL §6.3.2, §6.3.3).
    // Helper attempts to match `pattern` at offset 0 and drains all remaining unconsumed bytes
    // to verify exact delimiter consumption boundaries (especially around standalone `\r` vs `\r\n`).
    let test_delim = |bytes: &[u8], pattern: &str| {
        // Fresh reader per delimiter pattern starts at byte offset 0:
        let src = SliceByteSource::new(bytes);
        let mut r = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng = ParserEngine::new(&schema, &mut r);
        // Attempt delimiter match at byte 0; on success, `eng.reader` sits right after the delimiter.
        let res = eng.match_literal_delimiter(pattern);
        // Drain every remaining byte in `eng.reader` so assertions can inspect unconsumed input.
        let mut rem = alloc::vec::Vec::new();
        while !eng.reader.is_eof() {
            // Read 1 octet at a time until EOF or bit-read failure:
            if let Ok(byte) = eng.reader.read_bits(8) {
                rem.push(byte as u8);
            } else {
                // Stop draining cleanly on partial trailing bits or stream error:
                break;
            }
        }
        (res, rem)
    };
    // `%WSP;` matches a single whitespace unit (including standalone `\r`), leaving `'X'` intact:
    let (res, rem) = test_delim(b"\rX", "%WSP;");
    // Confirm `%WSP;` succeeds on `\r` and does not consume `'X'`:
    assert!(res.is_ok());
    assert_eq!(rem, b"X");

    // `%WSP*;` matches zero or more whitespace chars greedily (`\r\n` + `\r`), leaving `'X'`:
    let (res, rem) = test_delim(b"\r\n\rX", "%WSP*;");
    // Confirm CRLF + CR are consumed as a contiguous whitespace run:
    assert!(res.is_ok());
    assert_eq!(rem, b"X");

    // `%WSP+;` requires >= 1 whitespace char and greedily consumes `\r`, `' '`, `\r\n`, and `\r`:
    let (res, rem) = test_delim(b"\r \r\n\rX", "%WSP+;");
    // Confirm mixed CR, SPACE, CRLF, CR sequence terminates strictly before `'X'`:
    assert!(res.is_ok());
    assert_eq!(rem, b"X");

    // `%NL;` matches any single newline form (LF, CRLF, or standalone CR), leaving `'X'` intact:
    let (res, rem) = test_delim(b"\rX", "%NL;");
    // Confirm standalone `\r` is recognized as a complete `%NL;` delimiter:
    assert!(res.is_ok());
    assert_eq!(rem, b"X");
}

/// Verifies extended text parser edge cases including character-length decoding,
/// `encodingErrorPolicy`, escape schemes, XSD facets, dynamic text number separators,
/// sub-byte delimited strings, trimming modes, and zoned numeric type restrictions.
///
/// # Scenarios Covered
/// 1. Truncated UTF-8, UTF-16BE, and UTF-32BE sequences under `replace` vs `error` policy.
/// 2. `LengthUnits::Bits` text parsing and unexpected EOF handling.
/// 3. `EscapeKind::EscapeCharacter` self-doubling and `EscapeKind::EscapeBlock` unescaping.
/// 4. Non-self-escaping `escapeEscapeCharacter` semantics (`%%/` -> `%/`, `[a%%]b]` -> `a%]b`).
/// 5. XSD facet enforcement (`fractionDigits`, `minInclusive`) on integer types.
/// 6. Dynamic `{ '...' }` decimal/grouping separator length validation and exponent expressions.
/// 7. Non-base-10 (`textStandardBase = 16`) sign rejection and `42.000` integral coercion.
/// 8. Sub-byte `EncodingKind::Bits` delimited by terminator or separator.
/// 9. `TextTrimKind::Tail` / `TextTrimKind::None`, `textStandardZeroRep`, and `zoned` float SDE.
///
/// # Escape Scheme & Text-Number Reference
///
/// ```text
/// EscapeCharacter (no escapeEscapeChar):  "foo//bar," -> "foo/bar"
/// EscapeCharacter (escapeEscapeChar='%'): "a%%/b,"    -> "a%/b"   ('%' does not self-escape)
/// EscapeBlock     (start='[', end=']'):   "[foo#]bar]," -> "foo]bar"
/// EscapeBlock     (escapeEscapeChar='%'): "[a%%]b],"  -> "a%]b"  ('%' does not self-escape)
/// Sub-byte Bits   (b"101," -> 3 bytes):   "001100010011000000110001" (24 bits)
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple Type Facets)
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Encoding Error Policy: `replace` vs `error`)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Length Units: `bits`, `bytes`, `characters`)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Schemes)
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (Padding & Trimming)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Number Properties)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`textNumberRep="zoned"` Restrictions)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple Type Value Spaces & Facets)
#[test]
fn test_text_parser_extended_coverage() {
    use dfdl_sir::common::CompiledEscapeScheme;
    use dfdl_sir::types::{EscapeKind, LengthUnits};

    // Shared minimal schema to supply valid parser engine context for direct `parse_text_value` tests.
    let schema = dummy_schema();
    // Helper parsing text values into an isolated InfosetBuilder context.
    // Configures MSB-first / big-endian framing matching standard network byte order.
    // `builder` and `None` (no parent element id) satisfy `parse_text_value`'s expression-eval signature.
    let parse_text =
        |bytes: &[u8], st: DfdlSimpleType, p: &ResolvedProperties, len: Option<usize>| {
            // Isolate each text test vector inside a fresh `BitReader` and empty `InfosetBuilder`:
            let src = SliceByteSource::new(bytes);
            let mut reader =
                BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut eng = ParserEngine::new(&schema, &mut reader);
            let builder = dfdl_core::infoset::tree::InfosetBuilder::new();
            eng.parse_text_value(st, p, len, &builder, None)
        };

    // 1. Incomplete multi-byte UTF-8 sequence: replace yields U+FFFD, error policy fails (§11).
    // `0xC3` is a 2-byte UTF-8 lead byte with missing continuation byte.
    let mut props_u8 = ResolvedProperties::default();
    // Configure UTF-8 character-counted length so 1 character attempts a full UTF-8 scalar read:
    props_u8.encoding = EncodingKind::Utf8;
    props_u8.length_units = LengthUnits::Characters;
    // Default `encodingErrorPolicy="replace"` substitutes Unicode replacement char U+FFFD.
    assert_eq!(
        parse_text(&[0xC3], DfdlSimpleType::String, &props_u8, Some(1)).unwrap(),
        DfdlValue::String("\u{FFFD}".into())
    );
    // Switching to `encodingErrorPolicy="error"` must surface a processing error instead.
    props_u8.encoding_error_policy_error = true;
    assert!(parse_text(&[0xC3], DfdlSimpleType::String, &props_u8, Some(1)).is_err());

    // 2. UTF-32 parsing with Characters lengthUnits and EOF branch (lines 197-208 in text.rs).
    // `[0x00, 0x00, 0x00, 0x41]` is U+0041 ('A') in UTF-32BE.
    let mut props_u32 = ResolvedProperties::default();
    // UTF-32BE uses fixed 4-byte code units in big-endian byte order:
    props_u32.encoding = EncodingKind::Utf32Be;
    props_u32.length_units = LengthUnits::Characters;
    let u32_bytes = [0x00, 0x00, 0x00, 0x41];
    // One UTF-32BE character consumes all 4 bytes and yields `"A"`.
    let val_u32 = parse_text(&u32_bytes, DfdlSimpleType::String, &props_u32, Some(1)).unwrap();
    assert_eq!(val_u32, DfdlValue::String("A".into()));
    // Empty input still fails even under replace, truncated 2-byte UTF-32 code unit emits U+FFFD
    // under replace (DFDL §11.1 / P2-2) and fails under encodingErrorPolicy="error".
    // Zero bytes available when 1 character is requested -> EOF error regardless of replace policy:
    assert!(parse_text(&[], DfdlSimpleType::String, &props_u32, Some(1)).is_err());
    // Partial 2-byte code unit `[0x00, 0x00]` triggers malformed-code-unit replacement with `U+FFFD`:
    assert_eq!(
        parse_text(&[0x00, 0x00], DfdlSimpleType::String, &props_u32, Some(1)).unwrap(),
        DfdlValue::String("\u{FFFD}".into())
    );
    // Same 2-byte truncated UTF-32 unit must fail when `encodingErrorPolicy="error"` is active.
    props_u32.encoding_error_policy_error = true;
    assert!(parse_text(&[0x00, 0x00], DfdlSimpleType::String, &props_u32, Some(1)).is_err());

    // 3. LengthUnits::Bits text parsing and EOF (lines 209-218 in text.rs).
    // 40 bits = 5 ASCII bytes ("Hello"); requesting 32 bits from 2 bytes ("Hi") triggers EOF.
    let mut props_bits = ResolvedProperties::default();
    // Bit-measured ASCII text reads `length / 8` whole octets from the bit stream:
    props_bits.encoding = EncodingKind::Ascii;
    props_bits.length_units = LengthUnits::Bits;
    let val_bits = parse_text(b"Hello", DfdlSimpleType::String, &props_bits, Some(40)).unwrap();
    assert_eq!(val_bits, DfdlValue::String("Hello".into()));
    // Requesting 32 bits (4 bytes) from 16-bit input `b"Hi"` fails with unexpected EOF:
    assert!(parse_text(b"Hi", DfdlSimpleType::String, &props_bits, Some(32)).is_err());

    // 4. EscapeCharacter doubling without escapeEscapeCharacter (lines 463-470 in text.rs).
    // When `escapeEscapeCharacter` is absent, `escapeCharacter` escapes itself: `//` -> `/`.
    let mut props_esc_char = ResolvedProperties::default();
    // Configure ASCII text element terminated by `,`:
    props_esc_char.encoding = EncodingKind::Ascii;
    props_esc_char.terminator_prop = Some(",".into());
    // Construct an EscapeCharacter scheme with `/` as escapeCharacter and no escapeEscapeCharacter.
    // Unused block fields are `None`; `WhenNeeded` governs unparsing only.
    let esc_scheme_char = CompiledEscapeScheme {
        // Single-character escape mode; `/` escapes following delimiter or `/` itself:
        escape_kind: EscapeKind::EscapeCharacter,
        escape_character: Some("/".into()),
        escape_escape_character: None,
        extra_escaped_characters: alloc::vec![],
        escape_block_start: None,
        escape_block_end: None,
        generate_escape_block: dfdl_sir::types::GenerateEscapeBlock::WhenNeeded,
        ..Default::default()
    };
    props_esc_char.escape_scheme = Some(alloc::boxed::Box::new(esc_scheme_char));
    // Input `foo//bar,` terminates at `,` and collapses `//` into a single `/`.
    let val_doubled =
        parse_text(b"foo//bar,", DfdlSimpleType::String, &props_esc_char, None).unwrap();
    assert_eq!(val_doubled, DfdlValue::String("foo/bar".into()));

    // 5. EscapeBlock with escaped block end character (lines 330-355 in text.rs).
    // Outer `[` and `]` delimit the escape block; `#]` inside unescapes to `]`.
    let mut props_esc_block = ResolvedProperties::default();
    // Configure ASCII text element terminated by `,` outside any active escape block:
    props_esc_block.encoding = EncodingKind::Ascii;
    props_esc_block.terminator_prop = Some(",".into());
    // Construct an EscapeBlock scheme bounded by `[` and `]` using `#` as escapeEscapeCharacter.
    // `escape_character` is `None` because escaping inside blocks uses `escape_escape_character`.
    let esc_scheme_block = CompiledEscapeScheme {
        // Block mode strips surrounding `[` and `]` and uses `#` to escape interior `]`:
        escape_kind: EscapeKind::EscapeBlock,
        escape_character: None,
        escape_escape_character: Some("#".into()),
        extra_escaped_characters: alloc::vec![],
        escape_block_start: Some("[".into()),
        escape_block_end: Some("]".into()),
        generate_escape_block: dfdl_sir::types::GenerateEscapeBlock::WhenNeeded,
        ..Default::default()
    };
    props_esc_block.escape_scheme = Some(alloc::boxed::Box::new(esc_scheme_block));
    // Strip outer `[`/`]` delimiters and unescape `#]` into literal `]`.
    let val_block = parse_text(
        b"[foo#]bar],",
        DfdlSimpleType::String,
        &props_esc_block,
        None,
    )
    .unwrap();
    assert_eq!(val_block, DfdlValue::String("foo]bar".into()));

    // 5b. escapeEscapeCharacter does NOT self-escape (DFDL §13.2.1 / Appendix A §31.2, §31.4).
    // Only the escape sequence `%/` (or `%]`) is recognized; the preceding `%` remains literal.
    let mut props_eec_char = ResolvedProperties::default();
    // Configure ASCII comma-terminated string with distinct `%` escape-escape character:
    props_eec_char.encoding = EncodingKind::Ascii;
    props_eec_char.terminator_prop = Some(",".into());
    // Configure EscapeCharacter scheme with `escape_character = "/"` and `escape_escape_character = "%"`.
    props_eec_char.escape_scheme = Some(alloc::boxed::Box::new(CompiledEscapeScheme {
        // `%` only escapes `/` (via `%/`), never a second `%`:
        escape_kind: EscapeKind::EscapeCharacter,
        escape_character: Some("/".into()),
        escape_escape_character: Some("%".into()),
        extra_escaped_characters: alloc::vec![],
        escape_block_start: None,
        escape_block_end: None,
        generate_escape_block: dfdl_sir::types::GenerateEscapeBlock::WhenNeeded,
        ..Default::default()
    }));
    // In `a%%/b,`, the first `%` is literal, and `%/` unescapes `/` -> `"a%/b"`.
    let val_eec_char =
        parse_text(b"a%%/b,", DfdlSimpleType::String, &props_eec_char, None).unwrap();
    assert_eq!(val_eec_char, DfdlValue::String("a%/b".into()));

    let mut props_eec_block = ResolvedProperties::default();
    // Repeat non-self-escaping verification inside an `EscapeBlock` delimited by `[` and `]`:
    props_eec_block.encoding = EncodingKind::Ascii;
    props_eec_block.terminator_prop = Some(",".into());
    // Configure EscapeBlock scheme with `[`/`]` bounds and `escape_escape_character = "%"`.
    props_eec_block.escape_scheme = Some(alloc::boxed::Box::new(CompiledEscapeScheme {
        // `%` only escapes `]` (via `%]`), leaving the first `%` in `%%]` literal:
        escape_kind: EscapeKind::EscapeBlock,
        escape_character: None,
        escape_escape_character: Some("%".into()),
        extra_escaped_characters: alloc::vec![],
        escape_block_start: Some("[".into()),
        escape_block_end: Some("]".into()),
        generate_escape_block: dfdl_sir::types::GenerateEscapeBlock::WhenNeeded,
        ..Default::default()
    }));
    // In `[a%%]b],`, the first `%` is literal, and `%]` unescapes `]` -> `"a%]b"`.
    let val_eec_block =
        parse_text(b"[a%%]b],", DfdlSimpleType::String, &props_eec_block, None).unwrap();
    assert_eq!(val_eec_block, DfdlValue::String("a%]b".into()));

    // 6. Integer fractional and nonNegativeInteger range checks (XML Schema Part 2 facets).
    let mut props_facet = ResolvedProperties::default();
    // `fractionDigits = 0` rejects non-integral `42.5` for `xs:integer`.
    props_facet.facets.fraction_digits = Some(0);
    // Fractional `.5` violates `xs:integer`'s zero-fraction-digits value space constraint:
    assert!(parse_text(b"42.5", DfdlSimpleType::Integer, &props_facet, Some(4)).is_err());

    // `minInclusive = "0"` rejects negative `-5` for `xs:nonNegativeInteger`.
    props_facet.facets.min_inclusive = Some("0".into());
    // `-5 < 0` violates the `minInclusive="0"` facet on `xs:nonNegativeInteger`:
    assert!(parse_text(
        b"-5",
        DfdlSimpleType::NonNegativeInteger,
        &props_facet,
        Some(2)
    )
    .is_err());

    // 7. Dynamic decimal and grouping separators with invalid length (lines 582-588, 607-610).
    // DFDL §13.6 requires single-character separators after expression evaluation.
    let mut props_bad_dec = ResolvedProperties::default();
    // Expression `{ '..' }` evaluates to 2 characters, violating `textStandardDecimalSeparator` length 1.
    props_bad_dec
        .text_number_extras_mut()
        .text_standard_decimal_separator_prop =
        dfdl_sir::types::DfdlProp::parse_str("{ '..' }").unwrap();
    let err_bad_dec =
        parse_text(b"12.34", DfdlSimpleType::Double, &props_bad_dec, Some(5)).unwrap_err();
    // Confirm exact validation message for multi-char dynamic decimal separator:
    assert!(err_bad_dec
        .message
        .as_str()
        .contains("must be exactly 1 character for textStandardDecimalSeparator"));

    // Dynamic grouping separator evaluating to 2-char `',,'` must fail with exact diagnostic.
    let mut props_bad_grp = ResolvedProperties::default();
    // Expression `{ ',,' }` resolves at parse time and fails the single-char length invariant:
    props_bad_grp
        .text_number_extras_mut()
        .text_standard_grouping_separator_prop =
        dfdl_sir::types::DfdlProp::parse_str("{ ',,' }").unwrap();
    let err_bad_grp =
        parse_text(b"12,34", DfdlSimpleType::Double, &props_bad_grp, Some(5)).unwrap_err();
    assert!(err_bad_grp
        .message
        .as_str()
        .contains("must be exactly 1 character for textStandardGroupingSeparator"));

    // 8. Dynamic exponent rep evaluation (line 632): `{ 'E' }` parses scientific notation `1.2E3`.
    let mut props_dyn_exp = ResolvedProperties::default();
    // `textStandardExponentRep` accepts multi-char/single-char string expressions; `'E'` matches `1.2E3` = 1200.0:
    props_dyn_exp
        .text_number_extras_mut()
        .text_standard_exponent_rep_prop =
        Some(dfdl_sir::types::DfdlProp::parse_str("{ 'E' }").unwrap());
    let res_dyn_exp =
        parse_text(b"1.2E3", DfdlSimpleType::Double, &props_dyn_exp, Some(5)).unwrap();
    assert_eq!(res_dyn_exp, DfdlValue::Double(1200.0));

    // 9. Non-base-10 with leading sign rejected (line 654): hex/octal/binary text numbers are unsigned-syntax.
    let mut props_hex_base = ResolvedProperties::default();
    // DFDL §13.6 disallows `+`/`-` sign characters when `textStandardBase` is 2, 8, or 16:
    props_hex_base.text_standard_base = 16;
    // Both explicit `+` and `-` prefixes are illegal in base-16 text numbers.
    assert!(parse_text(b"+FF", DfdlSimpleType::Int, &props_hex_base, Some(3)).is_err());
    assert!(parse_text(b"-FF", DfdlSimpleType::Int, &props_hex_base, Some(3)).is_err());

    // 10. Parse uint with decimal part all zeros (lines 705-710): `42.000` is an exact integer.
    let props_uint_dec = ResolvedProperties::default();
    // Trailing all-zero fraction `.000` represents an exact whole number (`42`), valid for `xs:unsignedInt`:
    let res_uint_dec = parse_text(
        b"42.000",
        DfdlSimpleType::UnsignedInt,
        &props_uint_dec,
        Some(6),
    )
    .unwrap();
    assert_eq!(res_uint_dec, DfdlValue::UnsignedInt(42));

    // 11. Sub-byte delimited text stopped by terminator (lines 151-155).
    // `b"101"` = `[0x31, 0x30, 0x31]` -> 24 bits `"001100010011000000110001"`, stopping before `,`.
    let mut props_sub_delim = ResolvedProperties::default();
    // Delimiter `,` is detected at byte boundaries, then the preceding 3 bytes are read bit-by-bit:
    props_sub_delim.encoding = EncodingKind::Bits;
    props_sub_delim.terminator_prop = Some(",".into());
    let res_sub_bits = parse_text(b"101,", DfdlSimpleType::String, &props_sub_delim, None).unwrap();
    assert_eq!(
        res_sub_bits,
        DfdlValue::String("001100010011000000110001".into())
    );

    // 12. Parse signed int with decimal part all zeros (lines 671-676): `+42.000` and `-42.000`.
    // Fractional `.000` has zero value and is coerced to signed `i32` without error.
    let props_int_dec = ResolvedProperties::default();
    // Positive `42.000` -> `Int(42)`:
    let res_int_dec = parse_text(b"42.000", DfdlSimpleType::Int, &props_int_dec, Some(6)).unwrap();
    assert_eq!(res_int_dec, DfdlValue::Int(42));
    // Negative `-42.000` -> `Int(-42)`:
    let res_neg_int_dec =
        parse_text(b"-42.000", DfdlSimpleType::Int, &props_int_dec, Some(7)).unwrap();
    assert_eq!(res_neg_int_dec, DfdlValue::Int(-42));

    // 13. Sub-byte delimited text stopped by separator (lines 146-150): `b"1"` = `0x31` -> `"00110001"`.
    let mut props_sub_sep = ResolvedProperties::default();
    // Enclosing separator `;` bounds the sub-byte `Bits` string without being consumed into the bit payload:
    props_sub_sep.encoding = EncodingKind::Bits;
    props_sub_sep.separator_prop = Some(";".into());
    let res_sub_sep = parse_text(b"1;", DfdlSimpleType::String, &props_sub_sep, None).unwrap();
    assert_eq!(res_sub_sep, DfdlValue::String("00110001".into()));

    // 14. TextTrimKind Tail and None (lines 562, 567).
    // `Tail` strips trailing `#` pad characters (`"42##"` -> 42); `None` parses raw text `"42"`.
    let mut props_trim_tail = ResolvedProperties::default();
    // `TextPadKind` defaults to pad-char trimming of trailing `#` bytes before numeric parsing:
    props_trim_tail.text_trim_kind = dfdl_sir::types::TextTrimKind::Tail;
    props_trim_tail.text_pad_char = "#".into();
    let res_tail = parse_text(b"42##", DfdlSimpleType::Int, &props_trim_tail, Some(4)).unwrap();
    assert_eq!(res_tail, DfdlValue::Int(42));

    // Verify `TextTrimKind::None` parses unpadded text without modifying content.
    let mut props_trim_none = ResolvedProperties::default();
    // `TextTrimKind::None` leaves whitespace/pad characters untouched (exact `"42"` succeeds):
    props_trim_none.text_trim_kind = dfdl_sir::types::TextTrimKind::None;
    let res_none = parse_text(b"42", DfdlSimpleType::Int, &props_trim_none, Some(2)).unwrap();
    assert_eq!(res_none, DfdlValue::Int(42));

    // 15. Sub-byte text parsing explicit length with EOF (lines 129-135): empty buffer fails.
    let mut props_sub_eof = ResolvedProperties::default();
    // Requesting 2 sub-byte characters (`Bits`) requires at least 2 bits in the stream:
    props_sub_eof.encoding = EncodingKind::Bits;
    props_sub_eof.length_units = LengthUnits::Characters;
    // Requesting 2 bits from an empty slice returns an unexpected EOF error.
    assert!(parse_text(b"", DfdlSimpleType::String, &props_sub_eof, Some(2)).is_err());

    // 16. UTF-16 text parsing explicit length with EOF (lines 178-184).
    // Empty input fails even under replace; 1-byte truncated UTF-16BE yields U+FFFD or error.
    let mut props_u16_eof = ResolvedProperties::default();
    // Configure big-endian UTF-16 character-counted length (2 bytes per BMP code unit):
    props_u16_eof.encoding = EncodingKind::Utf16Be;
    props_u16_eof.length_units = LengthUnits::Characters;
    // Zero bytes for 1 UTF-16 character is an unexpected EOF regardless of error policy.
    assert!(parse_text(b"", DfdlSimpleType::String, &props_u16_eof, Some(1)).is_err());
    // Single byte `0x00` is a truncated 2-byte UTF-16BE code unit -> U+FFFD under `replace`.
    assert_eq!(
        parse_text(&[0x00], DfdlSimpleType::String, &props_u16_eof, Some(1)).unwrap(),
        DfdlValue::String("\u{FFFD}".into())
    );
    // With `encodingErrorPolicy="error"`, the truncated UTF-16BE code unit must fail.
    props_u16_eof.encoding_error_policy_error = true;
    // Verify error policy surfaces processing error rather than emitting replacement character:
    assert!(parse_text(&[0x00], DfdlSimpleType::String, &props_u16_eof, Some(1)).is_err());

    // 17. text_standard_zero_rep across numeric types (lines 828-842).
    // Exact match with `textStandardZeroRep="ZERO"` produces canonical zero across all numeric XSD types.
    let mut props_zr = ResolvedProperties::default();
    // Configure literal `"ZERO"` as the sole zero representation token:
    props_zr.text_number_extras_mut().text_standard_zero_rep = Some("ZERO".into());
    // Signed integral zero representations:
    // Verify 64-bit, 16-bit, and 8-bit signed integer variants map `"ZERO"` to `0`:
    assert_eq!(
        parse_text(b"ZERO", DfdlSimpleType::Long, &props_zr, Some(4)).unwrap(),
        DfdlValue::Long(0)
    );
    assert_eq!(
        parse_text(b"ZERO", DfdlSimpleType::Short, &props_zr, Some(4)).unwrap(),
        DfdlValue::Short(0)
    );
    assert_eq!(
        parse_text(b"ZERO", DfdlSimpleType::Byte, &props_zr, Some(4)).unwrap(),
        DfdlValue::Byte(0)
    );
    // Unsigned integral zero representations:
    // Verify 32-bit, 64-bit, 16-bit, and 8-bit unsigned integer variants map `"ZERO"` to `0`:
    assert_eq!(
        parse_text(b"ZERO", DfdlSimpleType::UnsignedInt, &props_zr, Some(4)).unwrap(),
        DfdlValue::UnsignedInt(0)
    );
    assert_eq!(
        parse_text(b"ZERO", DfdlSimpleType::UnsignedLong, &props_zr, Some(4)).unwrap(),
        DfdlValue::UnsignedLong(0)
    );
    assert_eq!(
        parse_text(b"ZERO", DfdlSimpleType::UnsignedShort, &props_zr, Some(4)).unwrap(),
        DfdlValue::UnsignedShort(0)
    );
    assert_eq!(
        parse_text(b"ZERO", DfdlSimpleType::UnsignedByte, &props_zr, Some(4)).unwrap(),
        DfdlValue::UnsignedByte(0)
    );
    // Floating-point and arbitrary-precision decimal zero representations:
    // IEEE floats emit `0.0`; `xs:decimal` normalizes to canonical string `"0"`:
    assert_eq!(
        parse_text(b"ZERO", DfdlSimpleType::Float, &props_zr, Some(4)).unwrap(),
        DfdlValue::Float(0.0)
    );
    assert_eq!(
        parse_text(b"ZERO", DfdlSimpleType::Double, &props_zr, Some(4)).unwrap(),
        DfdlValue::Double(0.0)
    );
    assert_eq!(
        parse_text(b"ZERO", DfdlSimpleType::Decimal, &props_zr, Some(4)).unwrap(),
        DfdlValue::Decimal("0".into())
    );

    // 18. textNumberRep="zoned" for Float and Double triggers SDE (lines 852-857, DFDL §13.6.1).
    // Zoned decimal format only applies to integral/decimal types, never binary/decimal floating point.
    let mut props_zoned_flt = ResolvedProperties::default();
    // Configure `TextNumberRep::Zoned` and check both 32-bit `Float` and 64-bit `Double` reject it:
    props_zoned_flt.text_number_rep = dfdl_sir::types::TextNumberRep::Zoned;
    // `xs:float` with zoned representation raises SDE:
    let err_zflt =
        parse_text(b"123", DfdlSimpleType::Float, &props_zoned_flt, Some(3)).unwrap_err();
    assert!(err_zflt
        .message
        .as_str()
        .contains("textNumberRep=\"zoned\" is not allowed for Float"));
    // `xs:double` with zoned representation raises SDE:
    let err_zdbl =
        parse_text(b"123", DfdlSimpleType::Double, &props_zoned_flt, Some(3)).unwrap_err();
    assert!(err_zdbl
        .message
        .as_str()
        .contains("textNumberRep=\"zoned\" is not allowed for Double"));
}

/// Regression suite (Wave PU40) verifying packed `endOfParent` runtime error
/// classification, `lengthKind="pattern"` guards on non-string/hexBinary binary types,
/// and eager 8-bit minimum validation before nibble reads.
///
/// # Scenarios Covered
/// 1. **`endOfParent` Packed Decimal Empty Input (`P1-26`)**: An empty parent stream for
///    `binaryNumberRep="packed"` with `lengthKind="endOfParent"` reports `DFDLErrorKind::Parse`
///    (via `runtime_or_prefixed_len`), not `SchemaDefinition`.
/// 2. **`lengthKind="pattern"` Guard (`P1-30`)**: Binary `Int`, `Float`, `Boolean`, and
///    `Date` reject `lengthKind="pattern"` with `DFDLErrorKind::SchemaDefinition`.
/// 3. **4-Bit Packed Minimum Guard (`P2-12`)**: Explicit `4`-bit packed decimal raises
///    `SchemaDefinition` ("at least 8 bits") even on an empty `BitReader` before attempting
///    `read_nibble_bytes`.
///
/// # Wire & Precondition Details
/// - `P1-26`: `root -> seq -> p(Decimal, Packed, EndOfParent, Bits)` on `&[]` yields `Parse`.
/// - `P1-30`: `lengthKind="pattern"` with `lengthPattern="[0-9]+"` on `Int`, `Float`, `Boolean`,
///   and `Date` yields `SchemaDefinition`.
/// - `P2-12`: `length = 4` `Bits` on `Packed` `Decimal` triggers `"at least 8 bits"` SDE before
///   attempting any nibble reads from the empty `BitReader`.
///
/// # Normative References
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="endOfParent"`)
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"` Applicability)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Packed Decimal Minimum Width)
///
/// # Key Invariants Checked
/// - `AlignmentKind::Manual` is configured on bit-level schemas so implicit alignment padding
///   does not mask 0-bit `endOfParent` or 4-bit static packed minimum width checks.
/// - Static invalid widths (`4`-bit packed) fail before any stream I/O occurs, whereas dynamic
///   `endOfParent` bounds classify empty-parent failures as runtime `DFDLErrorKind::Parse`.
#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu40_binary_numbers_and_pattern_guards() {
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{
        CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind,
    };
    use dfdl_sir::types::{BinaryNumberRep, LengthKind, LengthUnits};

    // 1. P1-26: Binary EndOfParent packed decimal errors classify as Parse Error (runtime_or_prefixed_len).
    // Empty input provides 0 bits to the `endOfParent` child, which must fail as a Parse error.
    {
        let mut sb = SchemaBuilder::new();
        // Child `p` is a packed `xs:decimal` whose length extends to the end of its enclosing parent.
        let eop_packed = sb
            .add_term_with_props(
                QName::local("p"),
                TermKind::Element(CompiledElement {
                    // Scalar `xs:decimal` element `p` (`1..1`, non-nillable):
                    name: QName::local("p"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Decimal),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Manual alignment prevents implicit byte alignment from masking bit-level EOP checks:
                    representation: Representation::Binary,
                    binary_number_rep: BinaryNumberRep::Packed,
                    length_kind: LengthKind::EndOfParent,
                    length_units: LengthUnits::Bits,
                    alignment_kind: dfdl_sir::types::AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        // Sequence wrapping the `endOfParent` packed decimal child.
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Single child `p` inherits parent's remaining bit boundary:
                    members: alloc::vec![eop_packed],
                }),
            )
            .unwrap();
        // Complex root element containing the sequence; default framing reaches EOF (0 bytes here).
        let root = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Complex root element (`1..1`, non-nillable) hosting `seq`:
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Finalize semantic schema tree and execute `parse_document` on empty input:
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        // Feed empty byte slice `&[]` so `p` receives 0 bits and raises `DFDLErrorKind::Parse`.
        let mut rd = BitReader::new(
            SliceByteSource::new(&[]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Empty EOP region must NOT be classified as SDE because `endOfParent` length is runtime-derived:
        assert_eq!(
            ParserEngine::new(&sch, &mut rd)
                .parse_document()
                .unwrap_err()
                .kind,
            DFDLErrorKind::Parse
        );
    }

    // 2. P1-30: lengthKind="pattern" on non-string/hexBinary binary types returns SchemaDefinition.
    // DFDL §12.3.5 restricts binary `lengthKind="pattern"` to `xs:string` and `xs:hexBinary`.
    let sch = dummy_schema();
    let mut pat_props = ResolvedProperties {
        // Binary element using `lengthKind="pattern"` (forbidden except for `String`/`HexBinary`):
        representation: Representation::Binary,
        length_kind: LengthKind::Pattern,
        ..Default::default()
    };
    // Supply a valid regex `lengthPattern` so the error isolates type applicability rather than missing pattern.
    pat_props.ext_mut().length_pattern = Some("[0-9]+".into());
    // Sweep representative non-string/non-hexBinary simple types (`Int`, `Float`, `Boolean`, `Date`).
    for st in [
        DfdlSimpleType::Int,
        DfdlSimpleType::Float,
        DfdlSimpleType::Boolean,
        DfdlSimpleType::Date,
    ] {
        // Provide an 8-byte buffer so failure cannot be attributed to EOF:
        let mut rd = BitReader::new(
            SliceByteSource::new(&[0u8; 8]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Dispatch direct binary parse for simple type `st` with `pat_props`:
        let err = ParserEngine::new(&sch, &mut rd)
            .parse_binary_value(st, &pat_props, None)
            .unwrap_err();
        // Every disallowed binary type must fail at schema validation time (`SchemaDefinition`).
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    // 3. P2-12: Packed decimal length == 4 bits triggers min 8-bit SDE BEFORE read_nibble_bytes
    //    (even when no data bytes exist), while 7 bits preserves unaligned packedCharset09 path.
    let packed_4_props = ResolvedProperties {
        // Explicit 4-bit packed decimal with manual alignment violates the 8-bit minimum width:
        representation: Representation::Binary,
        binary_number_rep: BinaryNumberRep::Packed,
        length_kind: LengthKind::Explicit,
        length_units: LengthUnits::Bits,
        length: Some(4),
        alignment_kind: dfdl_sir::types::AlignmentKind::Manual,
        ..Default::default()
    };
    // Pass an empty `BitReader` to prove the 8-bit minimum SDE fires eagerly before reading input bytes.
    let mut rd_empty = BitReader::new(
        SliceByteSource::new(&[]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Invoke packed `xs:decimal` parse at 4-bit static length on an empty stream:
    let err4 = ParserEngine::new(&sch, &mut rd_empty)
        .parse_binary_value(DfdlSimpleType::Decimal, &packed_4_props, Some(4))
        .unwrap_err();
    // Assert both `SchemaDefinition` error kind and the minimum 8-bit diagnostic message:
    // Confirm the error classifies as `SchemaDefinition` (not `Parse` / unexpected EOF):
    assert_eq!(err4.kind, DFDLErrorKind::SchemaDefinition);
    // Confirm diagnostic explicitly names the 8-bit minimum width requirement:
    assert!(err4.message.as_str().contains("at least 8 bits"));
}

/// Regression test (`Wave 3 P1-10`) verifying that a BCD `xs:integer` element with
/// `lengthKind="endOfParent"` inside a fixed-length (`3`-byte) parent element reads
/// all bytes up to the parent boundary without prematurely terminating on an interior byte
/// (`0x34`) that matches the enclosing sequence's infix separator (`'4'`).
///
/// # Wire Layout (`7` bytes) & Schema Hierarchy
///
/// ```text
/// Schema:  root -> outer(seq, sep='4', Infix) -> item[1..2](Explicit 3B) -> inner(seq) -> bcd_eop(BCD Integer, EndOfParent)
/// Stream:  [ 0x12, 0x34, 0x56 ]  [ 0x34 ('4') ]  [ 0x78, 0x90, 0x12 ]
///          |--- item[0] (3B) ---|  |--- sep ---|   |--- item[1] (3B) ---|
///                 123456                                  789012
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="endOfParent"`)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence Separators & Delimiter Scope)
///
/// # Delimiter Isolation Invariant
/// In DFDL, a child element with `lengthKind="endOfParent"` inside a fixed-length (`3`-byte)
/// parent must consume the parent's remaining `24` bits directly without pushing enclosing
/// sequence delimiters (`'4'` = `0x34`) as an early termination boundary.
#[test]
fn test_wave3_p1_10_bcd_end_of_parent_skips_enclosing_delimiter() {
    use dfdl_core::infoset::{tree::InfosetNode, ElementState};
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{
        CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind,
    };
    use dfdl_sir::types::{
        BinaryNumberRep, LengthKind, LengthUnits, SeparatorPosition, SeparatorSuppressionPolicy,
    };

    // Packed/BCD lengthKind="endOfParent" inside a fixed-length parent with an enclosing
    // separator '4' (0x34) reads all bytes up to end-of-parent without stopping on 0x34.
    // Arrange: build `root -> outer(seq, sep='4') -> item[1..2](3 bytes) -> inner(seq) -> bcd_eop(BCD Integer, endOfParent)`.
    let mut sb = SchemaBuilder::new();
    // Leaf `bcd_eop`: BCD `xs:integer` whose extent is governed strictly by its parent's 3-byte boundary.
    let item = sb
        .add_term_with_props(
            QName::local("bcd_eop"),
            TermKind::Element(CompiledElement {
                // Single scalar BCD integer per `item` parent occurrence:
                name: QName::local("bcd_eop"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Integer),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // `EndOfParent` must bound reading to the parent's remaining bit count rather than scanning delimiters:
                representation: Representation::Binary,
                binary_number_rep: BinaryNumberRep::Bcd,
                length_kind: LengthKind::EndOfParent,
                alignment_kind: dfdl_sir::types::AlignmentKind::Manual,
                ..Default::default()
            },
        )
        .unwrap();
    // Inner sequence containing the single `bcd_eop` leaf element.
    let inner_seq = sb
        .add_term(
            QName::local("inner"),
            TermKind::Sequence(CompiledSequence {
                // Sequence forwards parent bit limit to `bcd_eop`:
                members: alloc::vec![item],
            }),
        )
        .unwrap();
    // Parent element `item` has explicit fixed length of 3 bytes (`24` bits) and occurs twice.
    let parent_props = ResolvedProperties {
        // Fixed 3-byte content envelope bounds inner `endOfParent` child strictly to 24 bits:
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length_units: LengthUnits::Bytes,
        length: Some(3),
        alignment_kind: dfdl_sir::types::AlignmentKind::Manual,
        ..Default::default()
    };
    // Register complex array element `item` (1..=2 occurrences) wrapping `inner_seq`:
    let parent_el = sb
        .add_term_with_props(
            QName::local("item"),
            TermKind::Element(CompiledElement {
                // Array element `item` occurs 1..=2 times separated by outer infix `'4'`:
                name: QName::local("item"),
                type_ir: CompiledType::Complex(inner_seq),
                min_occurs: 1,
                max_occurs: Some(2),
                is_nillable: false,
                default_value: None,
            }),
            parent_props,
        )
        .unwrap();
    // Outer sequence uses infix separator `'4'` (`0x34`), which intentionally collides with BCD byte `0x34`.
    let outer_props = ResolvedProperties {
        // `SeparatorSuppressionPolicy::AnyEmpty` + `Infix` separator `'4'` models realistic CSV-like binary framing:
        separator_prop: Some("4".into()),
        separator_position: SeparatorPosition::Infix,
        separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
        alignment_kind: dfdl_sir::types::AlignmentKind::Manual,
        ..Default::default()
    };
    // Register outer sequence hosting the separated `item` array:
    let outer_seq = sb
        .add_term_with_props(
            QName::local("outer"),
            TermKind::Sequence(CompiledSequence {
                // Array container holding `[item[0], sep='4', item[1]]`:
                members: alloc::vec![parent_el],
            }),
            outer_props,
        )
        .unwrap();
    // Root complex element wrapping `outer_seq`.
    let root = sb
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root container element (`1..1`):
                name: QName::local("root"),
                type_ir: CompiledType::Complex(outer_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Compile semantic schema with `root` as document entry point:
    sb.set_root(root);
    let sch = sb.build_semantic().unwrap();
    // Bytes: [0x12, 0x34 ('4'), 0x56] = BCD 123456 inside fixed 3-byte parent, followed by separator '4' and [0x78, 0x90, 0x12]
    let data = [0x12u8, 0x34, 0x56, b'4', 0x78, 0x90, 0x12];
    // Configure big-endian MSB-first `BitReader` over the 7-byte test stream:
    let mut rd = BitReader::new(
        SliceByteSource::new(&data),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Act: parse the two-occurrence infix-separated document.
    let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
    // Assert: both 3-byte items decode completely (`123456` and `789012`).
    let root_node = doc.root.unwrap();
    // Exactly two `item` elements were parsed (not truncated inside `item[0]` at `0x34`):
    assert_eq!(root_node.children.len(), 2);
    // First occurrence (`item[0]`) consumed all 3 bytes including `0x34`:
    let InfosetNode::Element(el0) = &root_node.children[0];
    // Unwrap `inner` leaf `bcd_eop` inside `item[0]` and confirm full `"123456"` value:
    let InfosetNode::Element(inner0) = &el0.children[0];
    assert_eq!(
        inner0.state,
        ElementState::Value(DfdlValue::Decimal("123456".into()))
    );
    // Second occurrence (`item[1]`) starts after separator `b'4'` and decodes `[0x78, 0x90, 0x12]`:
    let InfosetNode::Element(el1) = &root_node.children[1];
    // Unwrap `inner` leaf `bcd_eop` inside `item[1]` and confirm full `"789012"` value:
    let InfosetNode::Element(inner1) = &el1.children[0];
    assert_eq!(
        inner1.state,
        ElementState::Value(DfdlValue::Decimal("789012".into()))
    );
}

/// Verifies `parse_binary_string` enforces `encodingErrorPolicy="error"` on invalid UTF-8 bytes
/// and computes UTF-16 `lengthUnits="characters"` accurately (`AUD-06`).
#[test]
fn test_aud06_binary_string_error_policy_and_utf16_chars() {
    // Part 1: Invalid UTF-8 under `encodingErrorPolicy="error"` must return `DFDLErrorKind::Parse`.
    let mut b = SchemaBuilder::new();
    let mut p_utf8 = ResolvedProperties::default();
    p_utf8.representation = Representation::Binary;
    p_utf8.encoding = dfdl_core::encoding::EncodingKind::Utf8;
    p_utf8.encoding_error_policy_error = true;
    p_utf8.length_kind = LengthKind::Explicit;
    p_utf8.length_units = dfdl_hir::ir::LengthUnits::Bytes;
    p_utf8.length = Some(2);
    let r_utf8 = b
        .add_term_with_props(
            QName::local("s"),
            TermKind::Element(CompiledElement {
                name: QName::local("s"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            p_utf8,
        )
        .unwrap();
    b.set_root(r_utf8);
    let sch_utf8 = b.build_semantic().unwrap();
    let mut rd = BitReader::new(
        SliceByteSource::new(&[0xFF, 0xFE]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err = ParserEngine::new(&sch_utf8, &mut rd)
        .parse_document()
        .expect_err("invalid UTF-8 under error policy must fail");
    assert_eq!(err.kind, DFDLErrorKind::Parse);

    // Part 2: UTF-16BE with `lengthUnits="characters"` and `length="2"` decodes 2 characters (4 bytes).
    let mut b2 = SchemaBuilder::new();
    let mut p_u16 = ResolvedProperties::default();
    p_u16.representation = Representation::Binary;
    p_u16.encoding = dfdl_core::encoding::EncodingKind::Utf16Be;
    p_u16.length_kind = LengthKind::Explicit;
    p_u16.length_units = dfdl_hir::ir::LengthUnits::Characters;
    p_u16.length = Some(2);
    let r_u16 = b2
        .add_term_with_props(
            QName::local("u"),
            TermKind::Element(CompiledElement {
                name: QName::local("u"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            p_u16,
        )
        .unwrap();
    b2.set_root(r_u16);
    let sch_u16 = b2.build_semantic().unwrap();
    let mut rd2 = BitReader::new(
        SliceByteSource::new(&[0x00, b'H', 0x00, b'i']),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc = ParserEngine::new(&sch_u16, &mut rd2)
        .parse_document()
        .unwrap();
    let root = doc.root.unwrap();
    assert_eq!(
        root.state,
        dfdl_core::infoset::ElementState::Value(DfdlValue::String("Hi".into()))
    );
}
