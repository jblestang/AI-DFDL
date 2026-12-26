//! Unit and regression tests for `UnparserEngine` scalar codecs, validation,
//! calendar formatting, layer sub-engines, suspensions, and infoset paths.
//!
//! # Architecture Role
//!
//! This module resides under `crates/dfdl-core/src/kernel/unparser/tests/` and
//! exercises `pub(crate)` unparser helpers alongside end-to-end
//! `UnparserEngine::unparse_document` and `ParserEngine::parse_document`
//! round-trips. Unlike external integration suites, these tests directly target
//! internal unparser entry points (`validate_unparse_value`,
//! `unparse_binary_value_with_plan`, `unparse_text_value_for_type_with_trunc`,
//! and `try_current_infoset_path_key`) as well as multi-wave regression cases
//! (PU-18, PU-34, PU-36, PU-47).
//!
//! # Key Invariants Tested
//!
//! - **Value validation**: `decimalSigned="no"` rejects negative `xs:decimal`
//!   values only for `TextNumberRep::Zoned` and binary representations (not
//!   `xs:int` or standard text `xs:decimal`); non-base-10 `textStandardBase`
//!   rejects negative integers; signed and unsigned integer bounds are enforced
//!   across `Long` through `UnsignedByte`.
//! - **Scalar encoding & padding**: Binary string inputs dispatch across hex
//!   nibbles, 32-bit decimal integers, and raw ASCII bytes; delimited text
//!   strings pad via `xs:minLength` (not `textOutputMinLength`) under `Right`,
//!   `Center`, and `Left` + `TextTrimKind::Head` justification rules.
//! - **Binary & calendar checks**: `lengthKind="pattern"` is a schema
//!   definition error (`DFDLErrorKind::SchemaDefinition`) for binary numbers
//!   and binary calendars; static invalid lengths raise SDE while dynamic
//!   expression lengths raise `DFDLErrorKind::Unparse`; `calendarTimeZone`
//!   validation applies to `Bcd` and `Ibm4690Packed`; proleptic ISO-8601 /
//!   XSD 1.1 year rules (`0000`, `-0004` leap; `-0001`, `-0002`, `-0000`
//!   invalid) hold consistently under `Strict` and `Lax` check policies;
//!   `BCD` `HHmmss`/`hhmmss` fast paths match general calendar formatting.
//! - **Suspensions, layers & framing**: Measurement contexts forward
//!   `unparsed_start_bits`, `sequence_depth`, `measuring_length`, and
//!   `suppress_stop_value_side_effects` across layers (`stlOk1`,
//!   `twoByteSwap`); `dfdl:valueLength` and `dfdl:contentLength` account for
//!   empty `escapeBlock="always"` frames and `%ES;` nilled complex elements;
//!   dynamic postfix separators suspend cleanly alongside hidden parsed arrays;
//!   `encodingErrorPolicy="error"` rejects unencodable `nilValue` literals;
//!   `Packed8BitLsbf` bit-order switches at non-byte boundaries raise SDE while
//!   `Packed8BitReverse` byte-aligned prefixes round-trip.
//!
//! # Test Function Inventory
//!
//! ```text
//! Test Function                                              | Scope / Wave
//! -----------------------------------------------------------+-----------------------------
//! test_unparser_validation_and_scalar_edge_cases             | Validation & scalar codecs
//! test_wave_pu34_binary_and_calendar_unparse                 | PU-34 binary & calendar
//! test_wave_pu47_domain6_unparser                            | PU-47 domain 6 suspensions
//! test_unparse_document_layers_and_nils                      | Layers & literal nil values
//! test_wave_pu36_domain1_unparser                            | PU-36 prefixes & stlOk1
//! test_wave_pu18_domain1_unparser                            | PU-18 flow, MTA & nil error
//! test_unparse_binary_bcd_time_precompiled_and_fallback_patterns | Precompiled vs fallback BCD
//! test_try_current_infoset_path_key_parity                   | Infoset path key formatting
//! test_bcd_hhmmss_parse_and_unparse_fast_path_parity         | BCD HHmmss/hhmmss fast path
//! ```
//!
//! # Execution Model & Assumptions
//!
//! - All bit-stream tests default to `BitOrder::MostSignificantBitFirst` and
//!   `ByteOrder::BigEndian` unless a term or layer explicitly overrides
//!   `byte_order` or `encoding` (e.g., `Packed8BitLsbf`, `Packed8BitReverse`).
//! - Most tests construct schemas via `SchemaBuilder`, which compiles HIR terms
//!   into `SemanticSchema` (SIR); `test_wave_pu34_binary_and_calendar_unparse`
//!   also invokes `SemanticLowerer::lower_for_test` directly to bypass
//!   compile-time HIR rejections and exercise unparser-level SDE guards.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Simple Types & Value Validation)
//! - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (`dfdl:outputValueCalc` & `dfdl:setVariable`)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment, Bit Order & Byte Order)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`lengthKind` Variants)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Encoding & `encodingErrorPolicy`)
//! - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Nils, `nilKind`, `nilValue`, `%ES;`)
//! - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164) (Text String Padding, Trimming & Escape Schemes)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Numbers & `textStandardBase`)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers, `BCD` & `Packed`)
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Patterns, Time Zones & Check Policy)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence Separators & Suppression Policy)
//! - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choices)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (`dfdl:contentLength` & `dfdl:valueLength`)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)

// Test-only lint suppressions: unit tests intentionally use `.unwrap()`,
// `.expect()`, field reassignment on `ResolvedProperties::default()`, slice
// indexing on verified output buffers, and unchecked test arithmetic.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::*;
#[allow(unused_imports)]
use alloc::boxed::Box;

/// Verifies `validate_unparse_value`, `unparse_binary_value_with_plan`, and
/// `unparse_text_value_for_type_with_trunc` scalar edge cases.
///
/// # Scenarios Covered
///
/// 1. **`decimalSigned="no"` rules**: Negative `xs:int` values ignore
///    `decimalSigned`; standard text `xs:decimal` permits negative signs,
///    whereas `TextNumberRep::Zoned` and `BinaryNumberRep::Packed` reject
///    negative `xs:decimal` values when `decimal_signed` is `false`.
/// 2. **Non-decimal `textStandardBase`**: Base-16 text numbers reject
///    negative values (`-5`) while accepting non-negative values (`15`).
/// 3. **Integer range validation**: Checks signed (`Long`, `Short`, `Byte`)
///    and unsigned (`UnsignedLong`, `UnsignedInt`, `UnsignedShort`,
///    `UnsignedByte`) overflow and negative-value rejection from string
///    infoset representations alongside valid typed values.
/// 4. **Binary string unparsing**: Exercises hex-nibble decoding (`"ABCD"`),
///    32-bit decimal-string integer encoding (`"305419896"`), and raw ASCII
///    byte passthrough (`"xyz"`).
/// 5. **Delimited string padding**: Uses `xs:minLength="5"` (because
///    `textOutputMinLength` does not apply to `xs:string`) with `#` pad
///    characters across `Right`, `Center`, and `Left` + `TextTrimKind::Head`.
///
/// # Type Bounds & Encoding Matrix
///
/// ```text
/// Type            | Rejected Inputs               | Accepted Input | Target Range
/// ----------------+-------------------------------+----------------+-------------------------
/// xs:long         | "9999999999999999999999999999"| Long(42)       | [i64::MIN, i64::MAX]
/// xs:short        | "999999"                      | Short(42)      | [i16::MIN, i16::MAX]
/// xs:byte         | "999"                         | Byte(42)       | [i8::MIN, i8::MAX]
/// xs:unsignedLong | "-1", 28-digit overflow       | UnsignedLong   | [0, u64::MAX]
/// xs:unsignedInt  | "-1", 28-digit overflow       | UnsignedInt    | [0, u32::MAX]
/// xs:unsignedShort| "-1", "999999"                | UnsignedShort  | [0, u16::MAX]
/// xs:unsignedByte | "-1", "999"                   | UnsignedByte   | [0, u8::MAX]
/// ```
///
/// # Padding & Justification Rules
///
/// - `Right` with `minLength=5`, `padChar="#"`, `"hi"` -> `"###hi"`
/// - `Center` with `minLength=5`, `padChar="#"`, `"hi"` -> `"##hi#"`
/// - `Left` + `textTrimKind="head"` sets `pad_head = true` -> `"###hi"`
///
/// # Function Contracts Under Test
///
/// - `validate_unparse_value(val, simple_type, props, explicit_length_bytes)`
///   receives `None` here to isolate representation/type checks from explicit
///   fixed-length overflow diagnostics.
/// - `unparse_binary_value_with_plan(None, val, term, None)` bypasses
///   precompiled `PhysicalCodecPlan` fast paths so `DfdlValue::String`
///   branching (hex pairs, integer strings, raw bytes) is covered directly.
/// - `unparse_text_value_for_type_with_trunc(val, term, None, true)` allows
///   truncation while testing minimum-length padding expansion.
///
/// # Pass/Fail Expectations
///
/// - Unsigned decimal constraints reject negative inputs only when encoded
///   in `Zoned` text or `Packed` binary representations.
/// - Base-16 text integers forbid negative signs (`-5`), while positive
///   values format as hexadecimal digits.
/// - Type range checks enforce signed (`i8`, `i16`, `i64`) and unsigned
///   (`u8`, `u16`, `u32`, `u64`) minima and maxima before encoding.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Simple Types)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`textOutputMinLength` vs `xs:minLength`)
/// - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164) (String Justification & Padding)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardBase` & `TextNumberRep::Zoned`)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`decimalSigned` & `BinaryNumberRep::Packed`)
#[test]
fn test_unparser_validation_and_scalar_edge_cases() {
    use dfdl_core::infoset::DfdlSimpleType;
    // Baseline default properties: Text representation, base 10, decimal_signed=true.
    // Used for integer range and default string/text validation assertions below.
    let default_props = ResolvedProperties::default();

    // 1. validate_unparse_value negative when decimalSigned is no (xs:decimal only; xs:int ignores decimalSigned)
    // Construct properties with `decimal_signed = false` starting from standard text defaults.
    let mut props_unsigned = ResolvedProperties {
        // Disallow negative packed/zoned decimal signs while leaving standard text unconstrained.
        decimal_signed: false,
        ..Default::default()
    };
    // `xs:int` never consults `decimalSigned`, so `-5` remains valid.
    // Pass `None` for explicit byte-length context since validation is representation-only.
    // Confirms `decimal_signed = false` does not reject negative `xs:int` values.
    assert!(validate_unparse_value(
        &DfdlValue::Int(-5),
        &DfdlSimpleType::Int,
        &props_unsigned,
        None
    )
    .is_ok());
    // Standard text `xs:decimal` permits a leading `-` sign even when `decimal_signed` is `false`.
    // Default `text_number_rep` is `Standard`, where `decimalSigned` does not restrict `-`.
    // Negative `xs:decimal` string `"-5"` remains valid under `TextNumberRep::Standard`.
    assert!(validate_unparse_value(
        &DfdlValue::Decimal("-5".into()),
        &DfdlSimpleType::Decimal,
        &props_unsigned,
        None
    )
    .is_ok());
    // Zoned text decimals encode sign in the trailing/leading overpunch nibble and reject negative values when unsigned.
    // Switching to `Zoned` makes `decimal_signed = false` reject `-5`.
    // Mutate `text_number_rep` to `Zoned` while keeping `decimal_signed = false`.
    props_unsigned.text_number_rep = dfdl_sir::types::TextNumberRep::Zoned;
    // Overpunch representation cannot encode negative `-5` when `decimalSigned="no"`.
    assert!(validate_unparse_value(
        &DfdlValue::Decimal("-5".into()),
        &DfdlSimpleType::Decimal,
        &props_unsigned,
        None
    )
    .is_err());
    // Packed binary decimals similarly require `decimalSigned="yes"` for negative values.
    // Switching to `Binary` + `Packed` likewise rejects negative `xs:decimal` when unsigned.
    // Mutate representation to `Binary` + `Packed` while keeping `decimal_signed = false`.
    props_unsigned.representation = dfdl_sir::types::Representation::Binary;
    // Binary packed decimal sign nibble requires signed mode (`0x0C`/`0x0D` vs `0x0F`).
    props_unsigned.binary_number_rep = dfdl_sir::types::BinaryNumberRep::Packed;
    // Unsigned packed decimal (`0x0F` sign nibble) rejects negative `"-5"`.
    assert!(validate_unparse_value(
        &DfdlValue::Decimal("-5".into()),
        &DfdlSimpleType::Decimal,
        &props_unsigned,
        None
    )
    .is_err());

    // 2. validate_unparse_value negative when textStandardBase != 10 (lines 3405-3417)
    // DFDL §13.6 restricts non-base-10 text integers (radices 2, 8, 16) to non-negative values.
    let props_base16 = ResolvedProperties {
        // Standard text representation using hexadecimal (`base 16`).
        representation: dfdl_sir::types::Representation::Text,
        // Hexadecimal text integers prohibit unary minus signs.
        text_standard_base: 16,
        ..Default::default()
    };
    // Negative integer `-5` in base 16 must fail validation prior to formatting.
    // Hexadecimal output has no minus sign representation in DFDL text numbers.
    assert!(validate_unparse_value(
        &DfdlValue::Int(-5),
        &DfdlSimpleType::Int,
        &props_base16,
        None
    )
    .is_err());
    // Non-negative integer `15` (`"F"`) succeeds in base 16.
    // Positive values up to type bounds serialize cleanly in base 16.
    assert!(validate_unparse_value(
        &DfdlValue::Int(15),
        &DfdlSimpleType::Int,
        &props_base16,
        None
    )
    .is_ok());

    // 3. validate_unparse_value integer type bounds checks (lines 3441-3580)
    // Long: 28-digit string overflows signed 64-bit `i64::MAX`, while `42` is valid.
    let val_huge = DfdlValue::String("9999999999999999999999999999".into());
    // Expect error because `9999999999999999999999999999` cannot parse as `i64`.
    assert!(
        validate_unparse_value(&val_huge, &DfdlSimpleType::Long, &default_props, None).is_err()
    );
    // Typed `DfdlValue::Long(42)` satisfies 64-bit signed integer bounds.
    assert!(validate_unparse_value(
        &DfdlValue::Long(42),
        &DfdlSimpleType::Long,
        &default_props,
        None
    )
    .is_ok());

    // Short: `"999999"` exceeds `i16::MAX` (32767), while `42` fits.
    let val_bad_short = DfdlValue::String("999999".into());
    // Expect out-of-range rejection for 16-bit signed integer.
    assert!(
        validate_unparse_value(&val_bad_short, &DfdlSimpleType::Short, &default_props, None)
            .is_err()
    );
    // Typed `DfdlValue::Short(42)` is within `[-32768, 32767]`.
    assert!(validate_unparse_value(
        &DfdlValue::Short(42),
        &DfdlSimpleType::Short,
        &default_props,
        None
    )
    .is_ok());

    // Byte: `"999"` exceeds `i8::MAX` (127), while `42` fits.
    let val_bad_byte = DfdlValue::String("999".into());
    // Expect out-of-range rejection for 8-bit signed integer.
    assert!(
        validate_unparse_value(&val_bad_byte, &DfdlSimpleType::Byte, &default_props, None).is_err()
    );
    // Typed `DfdlValue::Byte(42)` is within `[-128, 127]`.
    assert!(validate_unparse_value(
        &DfdlValue::Byte(42),
        &DfdlSimpleType::Byte,
        &default_props,
        None
    )
    .is_ok());

    // UnsignedLong: rejects negative `"-1"` and >64-bit overflow `val_huge`.
    let val_neg = DfdlValue::String("-1".into());
    // Negative string is rejected for `xs:unsignedLong` (`>= 0`).
    assert!(validate_unparse_value(
        &val_neg,
        &DfdlSimpleType::UnsignedLong,
        &default_props,
        None
    )
    .is_err());
    // Value exceeding `u64::MAX` is rejected for `xs:unsignedLong`.
    assert!(validate_unparse_value(
        &val_huge,
        &DfdlSimpleType::UnsignedLong,
        &default_props,
        None
    )
    .is_err());
    // Typed `DfdlValue::UnsignedLong(42)` is valid.
    assert!(validate_unparse_value(
        &DfdlValue::UnsignedLong(42),
        &DfdlSimpleType::UnsignedLong,
        &default_props,
        None
    )
    .is_ok());

    // UnsignedInt: rejects negative `"-1"` and >32-bit overflow `val_huge`.
    // Negative string is rejected for `xs:unsignedInt`.
    assert!(
        validate_unparse_value(&val_neg, &DfdlSimpleType::UnsignedInt, &default_props, None)
            .is_err()
    );
    // Value exceeding `u32::MAX` is rejected for `xs:unsignedInt`.
    assert!(validate_unparse_value(
        &val_huge,
        &DfdlSimpleType::UnsignedInt,
        &default_props,
        None
    )
    .is_err());
    // Typed `DfdlValue::UnsignedInt(42)` is valid.
    assert!(validate_unparse_value(
        &DfdlValue::UnsignedInt(42),
        &DfdlSimpleType::UnsignedInt,
        &default_props,
        None
    )
    .is_ok());

    // UnsignedShort: rejects negative `"-1"` and `"999999"` (> `u16::MAX` 65535).
    // Negative string is rejected for `xs:unsignedShort`.
    assert!(validate_unparse_value(
        &val_neg,
        &DfdlSimpleType::UnsignedShort,
        &default_props,
        None
    )
    .is_err());
    // Value `999999` exceeding `65535` is rejected for `xs:unsignedShort`.
    assert!(validate_unparse_value(
        &val_bad_short,
        &DfdlSimpleType::UnsignedShort,
        &default_props,
        None
    )
    .is_err());
    // Typed `DfdlValue::UnsignedShort(42)` is valid.
    assert!(validate_unparse_value(
        &DfdlValue::UnsignedShort(42),
        &DfdlSimpleType::UnsignedShort,
        &default_props,
        None
    )
    .is_ok());

    // UnsignedByte: rejects negative `"-1"` and `"999"` (> `u8::MAX` 255).
    // Negative string is rejected for `xs:unsignedByte`.
    assert!(validate_unparse_value(
        &val_neg,
        &DfdlSimpleType::UnsignedByte,
        &default_props,
        None
    )
    .is_err());
    // Value `999` exceeding `255` is rejected for `xs:unsignedByte`.
    assert!(validate_unparse_value(
        &val_bad_byte,
        &DfdlSimpleType::UnsignedByte,
        &default_props,
        None
    )
    .is_err());
    // Typed `DfdlValue::UnsignedByte(42)` is valid.
    assert!(validate_unparse_value(
        &DfdlValue::UnsignedByte(42),
        &DfdlSimpleType::UnsignedByte,
        &default_props,
        None
    )
    .is_ok());

    // 4. unparse_binary_value String branches (hex, integer, raw) (lines 2638-2679)
    // Hex string unparsing: even-length hex digits `"ABCD"` decode directly to `[0xAB, 0xCD]`.
    // Open MSBF/BigEndian writer over an in-memory `VecByteSink`.
    let mut w_hex = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    {
        // Configure binary representation without fixed integer bit-length so hex-pair path triggers.
        let mut hex_props = default_props.clone();
        // Switch from default `Text` representation to `Binary`.
        hex_props.representation = Representation::Binary;
        // Build single-term `SemanticSchema` for `xs:string` with binary representation.
        let (sch_hex, rid_hex) =
            crate::tests::build_test_term_schema(hex_props, DfdlSimpleType::String, false);
        // Bind `UnparserEngine` to the in-memory `VecByteSink` writer.
        let mut u_hex = UnparserEngine::new(&sch_hex, &mut w_hex);
        // Invoke `unparse_binary_value_with_plan` directly without a precomputed `PhysicalCodecPlan`.
        u_hex
            .unparse_binary_value_with_plan(
                None,
                &DfdlValue::String("ABCD".into()),
                sch_hex.semantic_term(rid_hex).unwrap(),
                None,
            )
            .unwrap();
    }
    // Verify exact two-byte decoded hex sequence.
    assert_eq!(w_hex.into_sink().into_vec(), alloc::vec![0xAB, 0xCD]);

    // Integer string binary unparsing: `"305419896"` (`0x12345678`) with 32-bit length writes big-endian 4 bytes.
    // Open MSBF/BigEndian writer for 32-bit integer serialization.
    let mut w_int = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    {
        // Explicit 32-bit length triggers decimal-string-to-integer parsing in binary mode.
        let mut int_props = default_props.clone();
        // Binary representation causes integer parsing when `length` is a fixed bit width.
        int_props.representation = Representation::Binary;
        // 32 bits (`LengthUnits::Bits`) formats `"305419896"` (`0x12345678`) as a 4-byte integer.
        int_props.length = Some(32);
        // Express explicit length in bits (`32` bits = 4 bytes) to hit the fixed-width integer branch.
        int_props.length_units = dfdl_sir::types::LengthUnits::Bits;
        // Build single-term `SemanticSchema` and emit `305419896` as 32-bit big-endian integer.
        let (sch_int, rid_int) =
            crate::tests::build_test_term_schema(int_props, DfdlSimpleType::String, false);
        // Bind fresh unparser instance over `w_int`.
        let mut u_int = UnparserEngine::new(&sch_int, &mut w_int);
        // Call `unparse_binary_value_with_plan` directly with no precomputed codec plan.
        u_int
            .unparse_binary_value_with_plan(
                None,
                &DfdlValue::String("305419896".into()),
                sch_int.semantic_term(rid_int).unwrap(),
                None,
            )
            .unwrap();
    }
    // Verify big-endian 32-bit encoding of `0x12345678`.
    assert_eq!(
        w_int.into_sink().into_vec(),
        alloc::vec![0x12, 0x34, 0x56, 0x78]
    );

    // Raw string binary unparsing: non-hex, non-integer `"xyz"` falls back to raw UTF-8/ASCII bytes.
    // Open MSBF/BigEndian writer for raw byte fallback.
    let mut w_raw = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    {
        // Default binary properties without numeric length send `"xyz"` through the raw-bytes branch.
        let mut raw_props = default_props.clone();
        // Keep `Representation::Binary` without a fixed integer width.
        raw_props.representation = Representation::Binary;
        // Build single-term `SemanticSchema` and emit `"xyz"` verbatim.
        let (sch_raw, rid_raw) =
            crate::tests::build_test_term_schema(raw_props, DfdlSimpleType::String, false);
        // Construct unparser engine targeting `w_raw`.
        let mut u_raw = UnparserEngine::new(&sch_raw, &mut w_raw);
        // `"xyz"` contains non-hex characters and is not numeric, so raw UTF-8 bytes are written.
        u_raw
            .unparse_binary_value_with_plan(
                None,
                &DfdlValue::String("xyz".into()),
                sch_raw.semantic_term(rid_raw).unwrap(),
                None,
            )
            .unwrap();
    }
    // Verify verbatim byte output `b"xyz"`.
    assert_eq!(w_raw.into_sink().into_vec(), b"xyz");

    // 5. Delimited string padding with xs:minLength facet (textOutputMinLength is numeric/bool/cal only)
    // Configure `Right` justification with `#` padding to width 5 via `facets.min_length`.
    let props_pad_r = ResolvedProperties {
        // Text representation is required for character-level padding.
        representation: dfdl_sir::types::Representation::Text,
        // Delimited length kind consults `xs:minLength` rather than fixed `length`.
        length_kind: dfdl_sir::types::LengthKind::Delimited,
        // Enable character padding using `'#'`.
        text_pad_kind: dfdl_sir::types::TextPadKind::PadChar,
        text_pad_char: "#".into(),
        // `min_length` drives delimited string padding width (DFDL §13.2.1).
        facets: dfdl_sir::common::SimpleTypeFacets {
            // Pad `"hi"` (length 2) up to 5 characters.
            min_length: Some(5),
            ..Default::default()
        },
        // Right-justify so pad characters precede `"hi"`.
        text_string_justification: dfdl_sir::types::TextJustification::Right,
        ..Default::default()
    };
    // Right justification pads on the left (`"###hi"`).
    let mut w_pr = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    {
        // Build delimited string term and unparse `"hi"` with `allow_truncate = true`.
        let (sch_pr, rid_pr) = crate::tests::build_test_term_schema(
            props_pad_r.clone(),
            DfdlSimpleType::String,
            false,
        );
        let mut u_pr = UnparserEngine::new(&sch_pr, &mut w_pr);
        // `simple_type: None` uses the term's compiled `DfdlSimpleType::String`.
        u_pr.unparse_text_value_for_type_with_trunc(
            &DfdlValue::String("hi".into()),
            sch_pr.semantic_term(rid_pr).unwrap(),
            None,
            true,
        )
        .unwrap();
    }
    // Expect 3 leading `#` pad bytes followed by `"hi"`.
    assert_eq!(w_pr.into_sink().into_vec(), b"###hi");

    // Center justification splits 3 pad chars as 2 leading and 1 trailing (`"##hi#"`).
    let mut props_pad_c = props_pad_r.clone();
    // Override justification from `Right` to `Center`.
    props_pad_c.text_string_justification = dfdl_sir::types::TextJustification::Center;
    let mut w_pc = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    {
        // Build centered-padding schema and unparse `"hi"`.
        let (sch_pc, rid_pc) =
            crate::tests::build_test_term_schema(props_pad_c, DfdlSimpleType::String, false);
        let mut u_pc = UnparserEngine::new(&sch_pc, &mut w_pc);
        // Odd pad count (3) places `ceil(3/2) = 2` on the left and `1` on the right.
        u_pc.unparse_text_value_for_type_with_trunc(
            &DfdlValue::String("hi".into()),
            sch_pc.semantic_term(rid_pc).unwrap(),
            None,
            true,
        )
        .unwrap();
    }
    // Expect 2 leading `#` and 1 trailing `#`.
    assert_eq!(w_pc.into_sink().into_vec(), b"##hi#");

    // Left justification combined with `TextTrimKind::Head` sets `pad_head = true`, placing `#` at head (`"###hi"`).
    let mut props_pad_l = props_pad_r.clone();
    // Override justification to `Left` and trim kind to `Head`.
    props_pad_l.text_string_justification = dfdl_sir::types::TextJustification::Left;
    props_pad_l.text_trim_kind = dfdl_sir::types::TextTrimKind::Head;
    let mut w_pl = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    {
        // Build left-justified + head-trim schema and unparse `"hi"`.
        let (sch_pl, rid_pl) =
            crate::tests::build_test_term_schema(props_pad_l, DfdlSimpleType::String, false);
        let mut u_pl = UnparserEngine::new(&sch_pl, &mut w_pl);
        // `pad_head == true` inserts padding at the head instead of tail.
        u_pl.unparse_text_value_for_type_with_trunc(
            &DfdlValue::String("hi".into()),
            sch_pl.semantic_term(rid_pl).unwrap(),
            None,
            true,
        )
        .unwrap();
    }
    // Expect head padding `"###hi"` due to `pad_head` override.
    assert_eq!(w_pl.into_sink().into_vec(), b"###hi");
}

/// Regression tests from wave PU-47 (Domain 6) covering measurement contexts,
/// dynamic postfix separator suspensions, proleptic calendar validation, and
/// `dfdl:valueLength` / `dfdl:contentLength` edge cases.
///
/// # Scenarios Covered
///
/// 1. **Measurement & `outputValueCalc` with UTF-8 multi-byte characters**:
///    - `outerLen` evaluates `dfdl:contentLength(../body, 'bytes')`, triggering
///      measurement of `body`, whose children are `innerHdrLen`
///      (`dfdl:contentLength(../../hdr, 'bytes')`, referencing an ancestor sibling
///      outside `body`) and `tag` (`outputValueCalc="{ $utf8Tag }"` with 2-char
///      explicit UTF-8 length where `$utf8Tag` is set later by `tail` to
///      `"€€"`, 6 UTF-8 bytes).
///    - Confirms `unparsed_start_bits` forwarding into measurement, `outputValueCalc`
///      suspension resolution after `setVariable`, and exact output bytes
///      (`out[4] == 7`, `out[5] == 4`, `&out[6..12] == "€€"`).
/// 2. **Dynamic postfix separator suspension + hidden parsed array**:
///    - `iseq` carries `separator="{ sep }"` (`SeparatorPosition::Postfix`,
///      `SeparatorSuppressionPolicy::Never`) around a hidden `xs:string` array
///      `h` (`minOccurs=2`, `default_value="Z"`, `occursCountKind="parsed"`).
///    - `sep` appears after `iseq` and uses `outputValueCalc="{ ';' }"`.
///    - Verifies suspension emits `"Z;Z;;"` (two hidden default occurrences
///      postfixed by `;`, followed by `sep` itself).
/// 3. **Proleptic ISO-8601 / XSD 1.1 year numbering (`validate_unparse_value`)**:
///    - Both `CalendarCheckPolicy::Strict` and `CalendarCheckPolicy::Lax` accept
///      year `0000` (1 BCE, leap) and `-0004-02-29` (5 BCE, leap) while rejecting
///      `-0001-02-29`, `-0002-02-29` (non-leap), and negative zero `-0000-01-01`.
/// 4. **`dfdl:valueLength` on empty escape block & `%ES;` nilled complex**:
///    - Empty `xs:string` with `escapeKind="escapeBlock"`,
///      `generateEscapeBlock="always"`, `[` / `]` delimiters yields
///      `valueLength == 2`.
///    - Explicit 5-byte nilled complex element with `nilValue="%ES;"` yields
///      `valueLength == 0` and `contentLength == 5`.
///
/// # Wire Layout & Suspension Flow (Scenario 1)
///
/// ```text
/// Offset   | Element     | Size | Source / Suspension Rule
/// ---------+-------------+------+---------------------------------------------------
/// [0..4]   | hdr         | 4 B  | Infoset value 7 (`00 00 00 07`)
/// [4]      | outerLen    | 1 B  | OVC `dfdl:contentLength(../body, 'bytes')` -> 7
/// [5]      | innerHdrLen | 1 B  | OVC `dfdl:contentLength(../../hdr, 'bytes')` -> 4
/// [6..12]  | tag         | 6 B  | OVC `{ $utf8Tag }` (2 UTF-8 chars: "€€")
/// [12]     | tail        | 1 B  | Infoset value 9; `setVariable utf8Tag := '€€'`
/// ```
///
/// # Proleptic Calendar Year Matrix (Scenario 3)
///
/// ```text
/// Input Date    | Strict | Lax   | Rationale (XSD 1.1 / Proleptic ISO-8601)
/// --------------+--------+-------+-----------------------------------------
/// "0000-01-01"  | Ok     | Ok    | Astronomical year 0 (1 BCE) is valid
/// "-0004-02-29" | Ok     | Ok    | Year -4 is divisible by 4 (leap year)
/// "-0001-02-29" | Err    | --    | Non-leap year rejects Feb 29
/// "-0000-01-01" | --     | Err   | Negative zero lexical year is invalid
/// "-0002-02-29" | Err    | --    | Non-leap year rejects Feb 29
/// ```
///
/// # Suspension & Measurement Trace
///
/// ```text
/// Step | Action
/// -----+----------------------------------------------------------------------
/// 1    | `hdr` writes 4 bytes and records its start/content length (`4`).
/// 2    | `outerLen` suspends on `dfdl:contentLength(../body, 'bytes')`.
/// 3    | `body` enters `innerHdrLen` (suspends on `../../hdr`) and `tag`
///      | (suspends on `$utf8Tag`).
/// 4    | `tail` writes 1 byte and executes `setVariable utf8Tag := '€€'`.
/// 5    | Suspension replay resolves `tag` -> "€€" (6 B), `innerHdrLen` -> 4,
///      | and `outerLen` -> 1 + 6 = 7.
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (`dfdl:outputValueCalc` & `dfdl:setVariable`)
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Nils & `%ES;`)
/// - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164) (`escapeBlock` & `generateEscapeBlock`)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`calendarCheckPolicy` & Calendar Rules)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Separators & `Postfix` Suppression)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups / Elements)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (`dfdl:contentLength` & `dfdl:valueLength`)
#[test]
fn test_wave_pu47_domain6_unparser() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_core::types::QName;
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};
    use dfdl_sir::types::{
        CalendarCheckPolicy, DfdlProp, DfdlPropExpr, EscapeKind, GenerateEscapeBlock, LengthKind,
        LengthUnits, NilKind, OccursCountKind, Representation, SeparatorPosition,
        SeparatorSuppressionPolicy, TextPadKind, Utf16Width,
    };

    // 1. P1-26 & P1-27 & P1-31 & P1-33 & P2-16: measurement context, unparsed_start_bits forwarding,
    // implicit/hexBinary contentLength, valueLength empty escapeBlock & nil complex, placeholder.
    // Build a root sequence `[hdr, outerLen, body(innerHdrLen, tag), tail]` exercising cross-sibling
    // `dfdl:contentLength` measurements and late-bound `setVariable` -> `outputValueCalc` resolution.
    let mut sb = SchemaBuilder::new();
    // Parse `$utf8Tag` variable reference for `tag`'s `outputValueCalc` expression.
    let utf8_tag_expr = dfdl_core::expr::parse_expr("$utf8Tag").unwrap();
    // `tag`: 2-character UTF-8 text element whose value is computed from `$utf8Tag` (set later by `tail`).
    let utf8_ovc_tag = sb
        .add_term_with_props(
            QName::local("tag"),
            TermKind::Element(CompiledElement {
                name: QName::local("tag"),
                // Simple string whose content length in bytes depends on `$utf8Tag`'s multi-byte chars.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Required scalar child inside `body` (`[1, 1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Configure 2-character explicit UTF-8 text framing with `outputValueCalc="{ $utf8Tag }"`.
            ResolvedProperties {
                // Text representation with UTF-8 multi-byte character encoding.
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                // Explicit 2-character length: `"€€"` is 2 chars but 6 bytes on the wire.
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Characters,
                length: Some(2),
                length_prop: Some(DfdlProp::Constant(2)),
                // Expression suspends `tag` until `tail` binds `utf8Tag` to `'€€'`.
                output_value_calc_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: "{ $utf8Tag }".into(),
                    ast: utf8_tag_expr,
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    // Declare `utf8Tag` variable without an initial default so `tag` suspends until `tail` sets it.
    sb.define_variable(QName::local("utf8Tag"), DfdlSimpleType::String, None);
    // `hdr`: 4-byte binary integer written first; its content length (4) is queried from inside `body`.
    let hdr_el = sb
        .add_term_with_props(
            QName::local("hdr"),
            TermKind::Element(CompiledElement {
                name: QName::local("hdr"),
                // 32-bit signed integer preceding `outerLen` and `body`.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required scalar (`[1, 1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // 4-byte explicit binary `xs:int` occupies bytes `[0..4]` of output.
            ResolvedProperties {
                // Binary 32-bit signed integer.
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                // Fixed 4-byte width verified by `dfdl:contentLength(../../hdr, 'bytes')`.
                length: Some(4),
                length_prop: Some(DfdlProp::Constant(4)),
                ..Default::default()
            },
        )
        .unwrap();
    // `outerLen`: 1-byte binary integer suspended on `dfdl:contentLength(../body, 'bytes')`.
    // Because `tag` inside `body` is 2 UTF-8 chars (`"€€"` = 6 bytes) plus 1-byte `innerHdrLen`, total is 7.
    let body_clen_expr =
        dfdl_core::expr::parse_expr("dfdl:contentLength(../body, 'bytes')").unwrap();
    let outer_len = sb
        .add_term_with_props(
            QName::local("outerLen"),
            TermKind::Element(CompiledElement {
                name: QName::local("outerLen"),
                // 8-bit integer storing measured byte length of `../body`.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required scalar (`[1, 1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // 1-byte explicit binary `xs:int` at byte `out[4]`, computed via OVC measurement of `../body`.
            ResolvedProperties {
                // 1-byte binary integer holding measured byte length of `../body`.
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                // 1-byte width holds `body`'s length (`7`).
                length: Some(1),
                length_prop: Some(DfdlProp::Constant(1)),
                // Forward-references `../body` which itself contains an OVC expression.
                output_value_calc_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: "{ dfdl:contentLength(../body, 'bytes') }".into(),
                    ast: body_clen_expr,
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    // `innerHdrLen`: 1-byte binary integer inside `body` referencing ancestor sibling `../../hdr`.
    // Requires `unparsed_start_bits` forwarding into measurement sub-contexts so `hdr` resolves to 4 bytes.
    let hdr_len_ref =
        dfdl_core::expr::parse_expr("dfdl:contentLength(../../hdr, 'bytes')").unwrap();
    let inner_hdr_len = sb
        .add_term_with_props(
            QName::local("innerHdrLen"),
            TermKind::Element(CompiledElement {
                name: QName::local("innerHdrLen"),
                // 8-bit integer storing measured byte length of `../../hdr`.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required scalar (`[1, 1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // 1-byte explicit binary `xs:int` at byte `out[5]`.
            ResolvedProperties {
                // 1-byte binary integer holding measured byte length of `../../hdr`.
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                // 1-byte width holds `hdr`'s length (`4`).
                length: Some(1),
                length_prop: Some(DfdlProp::Constant(1)),
                // Queries `../../hdr` content length (4) even during speculative measurement of `body`.
                output_value_calc_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: "{ dfdl:contentLength(../../hdr, 'bytes') }".into(),
                    ast: hdr_len_ref,
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    // Assemble `body`'s inner sequence `[innerHdrLen, tag]`.
    let body_seq = sb
        .add_term(
            QName::local("bseq"),
            TermKind::Sequence(CompiledSequence {
                // Ordered children of `body`: `innerHdrLen` (1 B) followed by `tag` (6 B).
                members: alloc::vec![inner_hdr_len, utf8_ovc_tag],
            }),
        )
        .unwrap();
    // `body`: implicit-length complex element whose byte length equals the sum of its measured children (1 + 6 = 7).
    let body_el = sb
        .add_term_with_props(
            QName::local("body"),
            TermKind::Element(CompiledElement {
                name: QName::local("body"),
                // Complex element delegates serialization to `bseq` (`[innerHdrLen, tag]`).
                type_ir: CompiledType::Complex(body_seq),
                // Required scalar (`[1, 1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // `LengthKind::Implicit` delegates content length to the serialized span of `bseq`.
            ResolvedProperties {
                length_kind: LengthKind::Implicit,
                ..Default::default()
            },
        )
        .unwrap();
    // `tail`: 1-byte binary integer that triggers `dfdl:setVariable` assigning `'€€'` to `utf8Tag`.
    let tail_el = sb
        .add_term_with_props(
            QName::local("tail"),
            TermKind::Element(CompiledElement {
                name: QName::local("tail"),
                // 8-bit integer at the end of `rseq` whose `setVariable` unblocks `tag`.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required scalar (`[1, 1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // 1-byte explicit binary `xs:int` at the end of `rseq` carrying `setVariable` annotation.
            ResolvedProperties {
                // Binary 8-bit integer for `tail`.
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                // 1-byte width occupies `out[12]`.
                length: Some(1),
                length_prop: Some(DfdlProp::Constant(1)),
                // Two Euro signs `'€€'` require 6 UTF-8 bytes (3 bytes each) when `tag` unparses.
                set_variables_compiled: alloc::vec![(
                    QName::local("utf8Tag"),
                    Some(dfdl_core::expr::parse_expr("'€€'").unwrap()),
                    "{ '€€' }".into(),
                )],
                ..Default::default()
            },
        )
        .unwrap();
    // Root sequence `[hdr, outerLen, body, tail]` and complex root element.
    let root_seq = sb
        .add_term(
            QName::local("rseq"),
            TermKind::Sequence(CompiledSequence {
                // Ordered children of the root complex type.
                members: alloc::vec![hdr_el, outer_len, body_el, tail_el],
            }),
        )
        .unwrap();
    // Define non-nillable scalar-occurrence complex root wrapping `rseq`.
    let root_el = sb
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                // Complex root type wraps `rseq`.
                type_ir: CompiledType::Complex(root_seq),
                // Required singleton root element (`[1, 1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Compile HIR schema into SIR for unparser execution.
    sb.set_root(root_el);
    let sch = sb.build_semantic().unwrap();
    // Arrange infoset: `hdr=7`, `body(innerHdrLen=NoValue, tag=NoValue)` for OVC, `tail=9`.
    let mut r_el = InfosetElement::complex(QName::local("root"));
    // Add `hdr = 7` (4-byte big-endian `0x00000007`).
    r_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("hdr"),
        ElementState::Value(DfdlValue::Int(7)),
    )))
    .unwrap();
    // Construct `body` complex node with `NoValue` placeholders for its two OVC children.
    let mut b_inst = InfosetElement::complex(QName::local("body"));
    // `innerHdrLen` starts as `NoValue` so `outputValueCalc` computes `4`.
    b_inst
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("innerHdrLen"),
            // `NoValue` signals `UnparserEngine` to evaluate `outputValueCalc`.
            ElementState::NoValue,
        )))
        .unwrap();
    // `tag` starts as `NoValue` so `outputValueCalc` emits `"€€"` once `utf8Tag` is set.
    b_inst
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("tag"),
            // `NoValue` signals `UnparserEngine` to suspend until `$utf8Tag` is populated.
            ElementState::NoValue,
        )))
        .unwrap();
    // Attach `body` instance to `root`.
    r_el.try_add_child(InfosetNode::Element(b_inst)).unwrap();
    // Add `tail = 9` whose `setVariable` executes before suspended `tag` and `outerLen` resolve.
    r_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("tail"),
        // Concrete `9` provides the byte value while triggering `setVariable utf8Tag = '€€'`.
        ElementState::Value(DfdlValue::Int(9)),
    )))
    .unwrap();
    // Wrap `root` in an `InfosetDocument`.
    let doc = InfosetDocument::with_root(r_el);
    // Act: unparse the full document with MSBF/BigEndian framing.
    let mut bw = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Drive full suspension-resolving unparse pass over `doc`.
    UnparserEngine::new(&sch, &mut bw)
        .unparse_document(&doc)
        .unwrap();
    let out = bw.into_sink().into_vec();
    // Assert: `out[4]` (`outerLen`) = 7 bytes; `out[5]` (`innerHdrLen`) = 4 bytes; `out[6..12]` = 6-byte UTF-8 `"€€"`.
    // `outerLen` must reflect 1 (`innerHdrLen`) + 6 (`"€€"` UTF-8 bytes) = 7.
    assert_eq!(out[4], 7);
    // `innerHdrLen` must reflect 4-byte `hdr` via `unparsed_start_bits` inside measurement.
    assert_eq!(out[5], 4);
    // UTF-8 encoding of two Euro signs (`0xE2 0x82 0xAC` repeated twice).
    assert_eq!(&out[6..12], "€€".as_bytes());

    // P1-28 & P2-18: Dynamic Postfix separator suspension + hidden parsed array minOccurs=2.
    let mut sb_p = SchemaBuilder::new();
    // Hidden parsed array `h`: absent from infoset, so unparser materializes `minOccurs = 2` default `"Z"` items.
    let hidden_arr = sb_p
        .add_term_with_props(
            QName::local("h"),
            TermKind::Element(CompiledElement {
                // Local element name `"h"` inside hidden group `iseq`.
                name: QName::local("h"),
                // Delimited text string repeated per `minOccurs`.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Two required occurrences synthesized from `default_value` because `is_hidden` is true.
                min_occurs: 2,
                // Unbounded (`None`) parsed array relies on `min_occurs` when unparsing a hidden group.
                max_occurs: None,
                is_nillable: false,
                // Each synthesized hidden item unparses as `"Z"`.
                default_value: Some(DfdlValue::String("Z".into())),
            }),
            // Hidden delimited text array (`occursCountKind="parsed"`, `is_hidden=true`).
            ResolvedProperties {
                // Delimited text string occurrences inside `iseq`.
                representation: Representation::Text,
                // Bounded by dynamic postfix separator `";"` on `iseq`.
                length_kind: LengthKind::Delimited,
                // Parsed occurrence count materializes `minOccurs` items when infoset provides none.
                occurs_count_kind: OccursCountKind::Parsed,
                // Hidden group members are omitted from the XML infoset and reconstructed on unparse.
                is_hidden: true,
                ..Default::default()
            },
        )
        .unwrap();
    // Sibling `sep` evaluated later via `outputValueCalc="{ ';' }"` that supplies the dynamic separator.
    let sep_el = sb_p
        .add_term_with_props(
            QName::local("sep"),
            TermKind::Element(CompiledElement {
                // Local sibling element `"sep"` providing separator value at runtime.
                name: QName::local("sep"),
                // String scalar holding separator literal `";"`.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Required scalar element following `iseq` in `oseq`.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Delimited text scalar whose OVC expression evaluates to `";"`.
            ResolvedProperties {
                // Text representation for delimiter character output.
                representation: Representation::Text,
                // Delimited text scalar emitted verbatim after `iseq`.
                length_kind: LengthKind::Delimited,
                // Literal string expression `';'` resolves `sep` after `iseq` suspends.
                output_value_calc_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: "{ ';' }".into(),
                    ast: dfdl_core::expr::parse_expr("';'").unwrap(),
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    // Inner sequence `iseq`: suspends on `{ sep }` postfix separator with suppression policy `Never`.
    let inner_seq = sb_p
        .add_term_with_props(
            QName::local("iseq"),
            TermKind::Sequence(CompiledSequence {
                // Contains only the hidden array `h`.
                members: alloc::vec![hidden_arr],
            }),
            // Postfix separator `{ sep }` emits a trailing separator after each occurrence, never suppressed.
            ResolvedProperties {
                // Dynamic XPath expression referencing sibling `sep` outside `iseq`.
                separator_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: "{ sep }".into(),
                    ast: dfdl_core::expr::parse_expr("sep").unwrap(),
                }))),
                // `Postfix` places separator after every item (`Z;` + `Z;`), never suppressed.
                separator_position: SeparatorPosition::Postfix,
                separator_suppression_policy: SeparatorSuppressionPolicy::Never,
                ..Default::default()
            },
        )
        .unwrap();
    // Outer sequence `[iseq, sep]` inside complex `root`.
    let outer_seq = sb_p
        .add_term(
            QName::local("oseq"),
            TermKind::Sequence(CompiledSequence {
                // `iseq` precedes `sep_el`, forcing a forward-reference separator suspension.
                members: alloc::vec![inner_seq, sep_el],
            }),
        )
        .unwrap();
    // Root element wrapping `oseq`.
    let root_p = sb_p
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(outer_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Finalize schema and create MSBF/BigEndian writer.
    sb_p.set_root(root_p);
    let sch_p = sb_p.build_semantic().unwrap();
    let mut bw_p = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Unparse empty complex root: hidden array emits `"Z;Z;"`, followed by `sep` emitting `";"`.
    UnparserEngine::new(&sch_p, &mut bw_p)
        .unparse_document(&InfosetDocument::with_root(InfosetElement::complex(
            QName::local("root"),
        )))
        .unwrap();
    // Confirm combined output `"Z;Z;;"`.
    assert_eq!(bw_p.into_sink().into_vec(), b"Z;Z;;");

    // P2-15 / P0-6: Unparse date validation follows proleptic ISO-8601 / XSD 1.1 year numbering
    // consistently in both Strict and Lax (0000 and -0004 are leap; -0001, -0002, and -0000 are rejected).
    let mut strict_cal = ResolvedProperties::default();
    // Enable `CalendarCheckPolicy::Strict` for standard calendar validation.
    strict_cal.calendar_mut().calendar_check_policy = CalendarCheckPolicy::Strict;
    let mut lax_cal = ResolvedProperties::default();
    // Enable `CalendarCheckPolicy::Lax` to confirm proleptic year rules remain consistent.
    lax_cal.calendar_mut().calendar_check_policy = CalendarCheckPolicy::Lax;
    // Year `0000` (proleptic 1 BCE) is valid under both `Strict` and `Lax`.
    // Validate `0000-01-01` under `Strict` (length context `None`).
    assert!(validate_unparse_value(
        &DfdlValue::Date("0000-01-01".into()),
        &DfdlSimpleType::Date,
        &strict_cal,
        None
    )
    .is_ok());
    // Same proleptic year `0000` check under `CalendarCheckPolicy::Lax`.
    // Validate `0000-01-01` under `Lax` (length context `None`).
    assert!(validate_unparse_value(
        &DfdlValue::Date("0000-01-01".into()),
        &DfdlSimpleType::Date,
        &lax_cal,
        None
    )
    .is_ok());
    // Year `-0004` is divisible by 4 in astronomical/proleptic ISO-8601 numbering, so Feb 29 is valid.
    // Validate `-0004-02-29` leap day under `Strict`.
    assert!(validate_unparse_value(
        &DfdlValue::Date("-0004-02-29".into()),
        &DfdlSimpleType::Date,
        &strict_cal,
        None
    )
    .is_ok());
    // Year `-0001` is non-leap, so Feb 29 is rejected.
    // Expect rejection for `-0001-02-29` (not a leap year in proleptic ISO-8601).
    assert!(validate_unparse_value(
        &DfdlValue::Date("-0001-02-29".into()),
        &DfdlSimpleType::Date,
        &strict_cal,
        None
    )
    .is_err());
    // Lexical `-0000` is disallowed in XSD 1.1 date representation even under `Lax`.
    // Expect rejection for `-0000-01-01` regardless of check policy.
    assert!(validate_unparse_value(
        &DfdlValue::Date("-0000-01-01".into()),
        &DfdlSimpleType::Date,
        &lax_cal,
        None
    )
    .is_err());
    // Year `-0002` is non-leap, so Feb 29 is rejected.
    // Expect rejection for `-0002-02-29` under `Strict`.
    assert!(validate_unparse_value(
        &DfdlValue::Date("-0002-02-29".into()),
        &DfdlSimpleType::Date,
        &strict_cal,
        None
    )
    .is_err());

    // P2-16: valueLength on Empty escapeBlock="always" string = 2 & nilled explicit complex = 0 (for %ES;).
    let mut sb_vl = SchemaBuilder::new();
    // Element `e`: delimited string wrapped unconditionally in `[` and `]` escape block markers.
    let mut esc_props = ResolvedProperties {
        // Text representation with delimited length so escape-block markers contribute to `valueLength`.
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        ..Default::default()
    };
    // Attach `escapeBlock` scheme that always emits `[` ... `]` even for an empty string.
    esc_props.escape_scheme = Some(Box::new(dfdl_sir::common::CompiledEscapeScheme {
        // Block escaping surrounds the value with start/end delimiters rather than single-char escapes.
        escape_kind: EscapeKind::EscapeBlock,
        // `Always` forces `[` and `]` emission even when element content is empty.
        generate_escape_block: GenerateEscapeBlock::Always,
        // Opening and closing escape block tokens (1 byte each in ASCII/UTF-8).
        escape_block_start: Some("[".into()),
        escape_block_end: Some("]".into()),
        ..Default::default()
    }));
    // Register delimited string element `e`.
    let esc_el = sb_vl
        .add_term_with_props(
            QName::local("e"),
            TermKind::Element(CompiledElement {
                name: QName::local("e"),
                // Delimited `xs:string` element wrapped by `[` and `]` escape block markers.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Required scalar (`[1, 1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            esc_props,
        )
        .unwrap();
    // Inner child `x` of nillable complex element `nc` (never populated when `nc` is nilled).
    let nil_child = sb_vl
        .add_term(
            QName::local("x"),
            TermKind::Element(CompiledElement {
                name: QName::local("x"),
                // Placeholder child inside `nc`'s complex type (skipped when `nc` is `ElementState::Nil`).
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Complex content sequence `nseq` for `nc`.
    let nil_seq = sb_vl
        .add_term(
            QName::local("nseq"),
            TermKind::Sequence(CompiledSequence {
                // Single placeholder child inside `nc`'s complex type.
                members: alloc::vec![nil_child],
            }),
        )
        .unwrap();
    // Nillable explicit 5-byte complex element `nc` whose literal nil value is `%ES;` (empty string, space-filled).
    let nil_cx = sb_vl
        .add_term_with_props(
            QName::local("nc"),
            TermKind::Element(CompiledElement {
                name: QName::local("nc"),
                // Complex content type used only when `nc` is non-nil.
                type_ir: CompiledType::Complex(nil_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                // Must be nillable to accept `ElementState::Nil` in infoset.
                is_nillable: true,
                default_value: None,
            }),
            // Explicit 5-byte text field padded with ASCII space `0x20` around `%ES;` nil literal.
            ResolvedProperties {
                // Text framing with 5-byte explicit length and space fill byte.
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                // Total framed content length is 5 bytes.
                length: Some(5),
                length_prop: Some(DfdlProp::Constant(5)),
                // `%ES;` literal nil has 0 value bytes; remaining 5 bytes are `fill_byte` (`0x20`).
                nil_kind: NilKind::LiteralValue,
                nil_value_prop: Some("%ES;".into()),
                fill_byte: 0x20,
                ..Default::default()
            },
        )
        .unwrap();
    // Assemble `[e, nc]` sequence under `root`.
    let vl_seq = sb_vl
        .add_term(
            QName::local("vseq"),
            TermKind::Sequence(CompiledSequence {
                // Sequence containing the escape-blocked `e` and nilled complex `nc`.
                members: alloc::vec![esc_el, nil_cx],
            }),
        )
        .unwrap();
    // Register root complex element and compile semantic schema.
    let vl_root = sb_vl
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Local root element name `"root"` containing `vseq`.
                name: QName::local("root"),
                // Complex root type wrapping `vseq`.
                type_ir: CompiledType::Complex(vl_seq),
                // Required singleton complex root (`[1, 1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Compile semantic schema for `dfdl:valueLength` / `dfdl:contentLength` evaluation.
    sb_vl.set_root(vl_root);
    let sch_vl = sb_vl.build_semantic().unwrap();
    // Build infoset with `e = Empty` and `nc = Nil`.
    let mut vl_r = InfosetElement::complex(QName::local("root"));
    // `e` is `ElementState::Empty` (empty string `""`), yet escape block emits `"[]"`.
    vl_r.try_add_child(InfosetNode::Element(InfosetElement::simple(
        // Local child `"e"` exercises `generateEscapeBlock="always"` on empty string content.
        QName::local("e"),
        // Empty logical value still emits block start/end delimiters `"[]"`.
        ElementState::Empty,
    )))
    .unwrap();
    // `nc` is `ElementState::Nil` matching `nilValue="%ES;"`.
    vl_r.try_add_child(InfosetNode::Element(InfosetElement::simple(
        // Local child `"nc"` exercises `%ES;` nilled length computation.
        QName::local("nc"),
        // Logical nil produces 0-byte `valueLength` despite 5-byte fixed `contentLength`.
        ElementState::Nil,
    )))
    .unwrap();
    let vl_doc = InfosetDocument::with_root(vl_r);
    // Evaluate `dfdl:valueLength` and `dfdl:contentLength` in `/root` expression context.
    let root_path = dfdl_core::types::InfosetPath::parse("/root");
    // Construct expression context anchored at `/root` with schema metadata attached.
    let mut vl_ctx = dfdl_expression::ExprContext::new(Some(&vl_doc), &root_path, &[])
        .with_content_length_measurer(&crate::UNPARSER_CONTENT_MEASURER);
    // Attach semantic schema so length functions inspect escape scheme and nil properties.
    vl_ctx.schema = Some(&sch_vl);
    // Empty string with `generateEscapeBlock="always"` emits `"[]"` -> `valueLength == 2` bytes.
    // Parse and evaluate `dfdl:valueLength(e, 'bytes')` against `vl_doc`.
    assert_eq!(
        dfdl_expression::eval_expr(
            &dfdl_core::expr::parse_expr("dfdl:valueLength(e, 'bytes')").unwrap(),
            &mut vl_ctx
        )
        .unwrap(),
        // Escaped empty block `"[]"` measures 2 bytes.
        DfdlValue::Long(2)
    );
    // Nilled complex element with `nilValue="%ES;"` has unpadded nil value length `0`.
    // Parse and evaluate `dfdl:valueLength(nc, 'bytes')` against `vl_doc`.
    assert_eq!(
        dfdl_expression::eval_expr(
            &dfdl_core::expr::parse_expr("dfdl:valueLength(nc, 'bytes')").unwrap(),
            &mut vl_ctx
        )
        .unwrap(),
        // `%ES;` empty-string nil indicator has 0-byte `valueLength`.
        DfdlValue::Long(0)
    );
    // Explicit 5-byte framing gives `nc` a total content length of `5` bytes (including fill bytes).
    // Parse and evaluate `dfdl:contentLength(nc, 'bytes')` against `vl_doc`.
    assert_eq!(
        dfdl_expression::eval_expr(
            &dfdl_core::expr::parse_expr("dfdl:contentLength(nc, 'bytes')").unwrap(),
            &mut vl_ctx
        )
        .unwrap(),
        // Fixed 5-byte container framing sets total `contentLength` to `5`.
        DfdlValue::Long(5)
    );
    // Retain imported enum variants referenced only for test-file import hygiene.
    let _ = (TextPadKind::None, Utf16Width::Fixed);
}

/// Verifies document-level layer transformation (`twoByteSwap`) and
/// `NilKind::LiteralValue` serialization during full `unparse_document`.
///
/// # Scenarios Covered
///
/// 1. **Two-byte swap layer (`twoByteSwap`)**: Wraps a 4-byte explicit text
///    element `body` inside a layered sequence and verifies `"ABCD"` is
///    pair-swapped on output to `"BADC"`.
/// 2. **Literal nil value (`nilKind="literalValue"`)**: Unparses a nillable
///    delimited `xs:string` element in `ElementState::Nil` with
///    `nilValue="NIL"` and `nil_attribute = Some(true)`, asserting `"NIL"`.
///
/// # Transform & Output Summary
///
/// ```text
/// Case | Schema Configuration                        | Infoset Input        | Output
/// -----+---------------------------------------------+----------------------+-------
/// 1    | seq(layer="twoByteSwap") -> body(4B text)   | body = "ABCD"        | "BADC"
/// 2    | item(nillable, nilValue="NIL", Delimited)   | item = Nil (attr=1)  | "NIL"
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Nillable Elements & `nilKind="literalValue"`)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (`twoByteSwap` Layer Transform)
#[test]
fn test_unparse_document_layers_and_nils() {
    // Register test layer implementations (`twoByteSwap`, `stlOk1`, etc.).
    dfdl_layers::init();
    // 1. TwoByteSwap layer
    // Build `root -> seq(layer="twoByteSwap") -> body(4-byte text)`.
    let mut b1 = dfdl_hir::builder::SchemaBuilder::new();
    // `body`: required non-nillable `xs:string` scalar.
    let el = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("body"),
        // Simple string payload transformed by enclosing `twoByteSwap` sequence.
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
        // Exactly one occurrence (`[1, 1]`), non-nillable, no default.
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Explicit 4-byte text framing for `"ABCD"`.
    let p_el = ResolvedProperties {
        // Text representation over ASCII bytes.
        representation: Representation::Text,
        // Explicit 4-byte span ensures two 2-byte words are passed to `twoByteSwap`.
        length_kind: dfdl_sir::types::LengthKind::Explicit,
        length: Some(4),
        ..Default::default()
    };
    // Register `body` element term in `b1`.
    let id_el = b1
        .add_term_with_props(el.name.clone(), TermKind::Element(el), p_el)
        .unwrap();
    // Sequence `seq` wrapping `body` as the layer's inner content.
    let seq = dfdl_hir::ir::CompiledSequence {
        members: alloc::vec![id_el],
    };
    // Attach the `twoByteSwap` layer transform on the sequence framing properties.
    let mut p_seq = ResolvedProperties::default();
    p_seq.ext_mut().layer = Some("twoByteSwap".into());
    let id_seq = b1
        .add_term_with_props(
            dfdl_core::types::QName::local("seq"),
            TermKind::Sequence(seq),
            p_seq,
        )
        .unwrap();
    // Complex `root` containing `seq`.
    let root = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("root"),
        // Complex type wraps the layered sequence `seq`.
        type_ir: dfdl_hir::ir::CompiledType::Complex(id_seq),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Compile `schema1` with `root` as entry point.
    let root_id = b1
        .add_term_with_props(
            root.name.clone(),
            TermKind::Element(root),
            ResolvedProperties::default(),
        )
        .unwrap();
    b1.set_root(root_id);
    let schema1 = b1.build_semantic().unwrap();

    // Populate `body = "ABCD"` inside `root`.
    let mut root_elem =
        dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
    // Attach simple child `body` with string value `"ABCD"`.
    root_elem
        .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(
                dfdl_core::types::QName::local("body"),
                dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("ABCD".into())),
            ),
        ))
        .unwrap();
    let doc1 = dfdl_core::infoset::InfosetDocument::with_root(root_elem);

    // Unparse, flush, and assert byte pairs are swapped (`"ABCD"` -> `"BADC"`).
    // Create MSBF/BigEndian writer over an in-memory `VecByteSink`.
    let mut writer1 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser1 = UnparserEngine::new(&schema1, &mut writer1);
    // Layer transforms on sequences flush swapped bytes to the underlying sink.
    unparser1.unparse_document(&doc1).unwrap();
    writer1.flush().unwrap();
    // Decode UTF-8 output and confirm pair-wise byte swap.
    assert_eq!(
        core::str::from_utf8(writer1.into_sink().as_slice()).unwrap(),
        "BADC"
    );

    // 2. Nillable element with literalValue
    // Build a single nillable delimited string element with `nilValue="NIL"`.
    let mut b2 = dfdl_hir::builder::SchemaBuilder::new();
    // `is_nillable: true` permits `ElementState::Nil` in the infoset.
    let nil_el = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("item"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
        // Required scalar element whose infoset state may be `Nil`.
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: true,
        default_value: None,
    };
    // Delimited text representation using `NilKind::LiteralValue`.
    let mut p_nil = ResolvedProperties {
        representation: Representation::Text,
        length_kind: dfdl_sir::types::LengthKind::Delimited,
        // Match and emit literal nil strings rather than logical-value nil indicators.
        nil_kind: dfdl_sir::types::NilKind::LiteralValue,
        ..Default::default()
    };
    // Emit `"NIL"` whenever `item` is nilled.
    p_nil.nil_value_prop = Some("NIL".into());
    // Register root nillable element and compile `schema2`.
    let id_nil = b2
        .add_term_with_props(nil_el.name.clone(), TermKind::Element(nil_el), p_nil)
        .unwrap();
    b2.set_root(id_nil);
    let schema2 = b2.build_semantic().unwrap();

    // Mark `item` as `ElementState::Nil` with `nil_attribute = Some(true)`.
    let mut nil_item = dfdl_core::infoset::tree::InfosetElement::simple(
        dfdl_core::types::QName::local("item"),
        dfdl_core::infoset::state::ElementState::Nil,
    );
    // Explicitly set `xsi:nil="true"` metadata flag on the infoset node.
    nil_item.nil_attribute = Some(true);
    let doc2 = dfdl_core::infoset::InfosetDocument::with_root(nil_item);

    // Unparse and assert literal nil sentinel `"NIL"` is emitted.
    let mut writer2 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser2 = UnparserEngine::new(&schema2, &mut writer2);
    // Unparse nilled document and verify exact `"NIL"` representation.
    unparser2.unparse_document(&doc2).unwrap();
    writer2.flush().unwrap();
    assert_eq!(
        core::str::from_utf8(writer2.into_sink().as_slice()).unwrap(),
        "NIL"
    );
}

/// Regression tests from wave PU-18 (Domain 1) covering sequence/choice control
/// flow, manual alignment errors, and nil-value encoding error policies.
///
/// # Scenarios Covered
///
/// 1. **P0-3a — Layered sequence inside parent sequence**: A `twoByteSwap`
///    layered inner sequence `lseq` containing `a` (`"AB"`) precedes sibling `z`
///    (`"Z"`); verifies `lseq` continues to `z` instead of returning early,
///    producing `b"BAZ"`.
/// 2. **P0-3b — Zero-branch `xs:choice` in sequence**: An empty `CompiledChoice`
///    (`branches: []`) followed by `z` (`"Z"`) does not skip `z`, producing
///    `b"Z"`.
/// 3. **P1-3 — Manual MTA on delimiter unparsing**: A 1-bit `hdr` with
///    `alignmentKind="manual"` leaves the writer at bit offset 1; subsequent
///    text element `txt` with initiator `"["` and `alignmentKind="manual"`
///    returns `DFDLErrorKind::Unparse` rather than silently corrupting bits.
/// 4. **P1-4 — `encodingErrorPolicy="error"` on `nilValue`**: Unparsing a
///    nilled ASCII element with `nilValue="€"` (unencodable in 7-bit ASCII)
///    fails with `DFDLErrorKind::Unparse`.
///
/// # Control Flow & Error Matrix
///
/// ```text
/// Case   | Model Group / Framing                         | Expected Outcome
/// -------+-----------------------------------------------+----------------------
/// P0-3a  | pseq -> [lseq(twoByteSwap: a="AB"), z="Z"]    | b"BAZ"
/// P0-3b  | pseq -> [empty_choice(branches=[]), z="Z"]    | b"Z"
/// P1-3   | hdr(1b, manual) -> txt(initiator="[", manual) | Err(Unparse)
/// P1-4   | root(ASCII, encErrPolicy=error, nilVal="€")   | Err(Unparse)
/// ```
///
/// # Local Helper Functions
///
/// - `add_child`: Appends a child `InfosetElement` to a complex parent element.
/// - `make_elem`: Registers a `CompiledElement` in `SchemaBuilder` with a local
///   `QName` and returns its `NodeId`.
/// - `run_unparse`: Executes `UnparserEngine::unparse_document` and flushes
///   output bits into a `Vec<u8>`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment & `alignmentKind="manual"`)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`encodingErrorPolicy="error"`)
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Literal Nil Values)
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Model Groups)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
#[test]
fn test_wave_pu18_domain1_unparser() {
    use dfdl_core::infoset::{DfdlSimpleType, InfosetNode};
    use dfdl_core::types::QName;
    use dfdl_hir::ir::{CompiledChoice, CompiledElement, CompiledSequence, CompiledType};
    use dfdl_sir::types::NodeId;
    use dfdl_sir::types::{
        AlignmentKind, DfdlProp, LengthKind, LengthUnits, NilKind, Representation,
    };

    /// Appends `child` to `parent`'s infoset child list, panicking on structural rejection.
    ///
    /// # Arguments
    ///
    /// - `parent`: Complex `InfosetElement` receiving the child node.
    /// - `child`: Child `InfosetElement` to wrap in `InfosetNode::Element`.
    fn add_child(parent: &mut InfosetElement, child: InfosetElement) {
        // Panic immediately if infoset construction violates child invariants.
        parent.try_add_child(InfosetNode::Element(child)).unwrap();
    }

    /// Registers an element term with `SchemaBuilder` using a local `QName` and
    /// `default_value: None`, returning its allocated `NodeId`.
    ///
    /// # Arguments
    ///
    /// - `b`: Target `SchemaBuilder`.
    /// - `name`: Local element name.
    /// - `type_ir`: Simple or complex `CompiledType`.
    /// - `min_occurs`: Minimum occurrence count.
    /// - `max_occurs`: Optional bounded maximum occurrence count (`None` = unbounded).
    /// - `is_nillable`: Whether the element accepts `ElementState::Nil`.
    /// - `props`: Fully resolved DFDL properties for the element.
    ///
    /// # Returns
    ///
    /// The `NodeId` assigned by `SchemaBuilder`.
    fn make_elem(
        b: &mut SchemaBuilder,
        name: &str,
        type_ir: CompiledType,
        min_occurs: usize,
        max_occurs: Option<usize>,
        is_nillable: bool,
        props: ResolvedProperties,
    ) -> NodeId {
        // Forward compiled element descriptor and resolved properties into `SchemaBuilder`.
        b.add_term_with_props(
            QName::local(name),
            TermKind::Element(CompiledElement {
                name: QName::local(name),
                type_ir,
                min_occurs,
                max_occurs,
                is_nillable,
                default_value: None,
            }),
            props,
        )
        .unwrap()
    }

    /// Unparses `doc` against `schema` into a big-endian MSBF byte vector.
    ///
    /// # Arguments
    ///
    /// - `schema`: Compiled `SemanticSchema`.
    /// - `doc`: Source `InfosetDocument`.
    ///
    /// # Returns
    ///
    /// Flushed wire bytes on success.
    ///
    /// # Errors
    ///
    /// Propagates any `DFDLError` produced during unparsing or bit flushing.
    fn run_unparse(
        schema: &dfdl_sir::semantic::SemanticSchema,
        doc: &InfosetDocument,
    ) -> DFDLResult<Vec<u8>> {
        // Instantiate MSBF/BigEndian writer over an in-memory sink.
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Unparse document and flush any buffered partial byte before extracting bytes.
        UnparserEngine::new(schema, &mut w).unparse_document(doc)?;
        w.flush()?;
        Ok(w.into_sink().into_vec())
    }

    // P0-3a: Layered sequence inside parent sequence continues to subsequent sibling instead of returning early.
    {
        // Build `pseq -> [lseq(layer="twoByteSwap") -> a("AB"), z("Z")]`.
        let mut b = SchemaBuilder::new();
        // `a`: 2-byte ASCII scalar inside `lseq` (`"AB"` -> `"BA"` after byte swap).
        let a = make_elem(
            &mut b,
            "a",
            CompiledType::Simple(DfdlSimpleType::String),
            // Required scalar child (`min=1, max=1, nillable=false`).
            1,
            Some(1),
            false,
            // 2-byte explicit ASCII text scalar inside `twoByteSwap`.
            ResolvedProperties {
                // Text representation with ASCII encoding.
                representation: Representation::Text,
                encoding: dfdl_core::encoding::EncodingKind::Ascii,
                // Fixed 2-byte length so `twoByteSwap` swaps `'A'` and `'B'`.
                length_kind: LengthKind::Explicit,
                length_prop: Some(DfdlProp::Constant(2)),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        );
        // Configure `twoByteSwap` layer on `lseq` with little-endian byte order.
        let mut layer_props = ResolvedProperties {
            byte_order: ByteOrder::LittleEndian,
            ..Default::default()
        };
        // Attach the 2-byte pair-swap layer transform to `lseq`.
        layer_props.ext_mut().layer = Some("twoByteSwap".into());
        // Register layered sequence `lseq` wrapping `a`.
        let lseq = b
            .add_term_with_props(
                QName::local("lseq"),
                TermKind::Sequence(CompiledSequence {
                    // Single member `a` inside the layered sequence.
                    members: alloc::vec![a],
                }),
                layer_props,
            )
            .unwrap();
        // Sibling `z` outside the layered inner sequence must still be visited after `lseq` finishes.
        let z = make_elem(
            &mut b,
            "z",
            CompiledType::Simple(DfdlSimpleType::String),
            // Required scalar child following `lseq` in `pseq`.
            1,
            Some(1),
            false,
            // 1-byte explicit ASCII scalar emitted after `lseq` completes.
            ResolvedProperties {
                // Explicit 1-byte ASCII scalar.
                representation: Representation::Text,
                encoding: dfdl_core::encoding::EncodingKind::Ascii,
                length_kind: LengthKind::Explicit,
                // Fixed 1-byte ASCII character `'Z'`.
                length_prop: Some(DfdlProp::Constant(1)),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        );
        // Parent sequence `pseq` containing `[lseq, z]`.
        let pseq = b
            .add_term_with_props(
                QName::local("pseq"),
                TermKind::Sequence(CompiledSequence {
                    // `lseq` is nested before `z`; exiting `lseq` must resume `pseq` at `z`.
                    members: alloc::vec![lseq, z],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Complex `root` wrapping `pseq`.
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Complex(pseq),
            // Single non-nillable root instance (`[1, 1]`).
            1,
            Some(1),
            false,
            ResolvedProperties::default(),
        );
        // Finalize schema and compile semantic IR.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Populate `a = "AB"` and `z = "Z"` and verify `"BAZ"` output.
        let mut r = InfosetElement::complex(QName::local("root"));
        // Add `a` before `z` matching declaration order in `pseq`.
        add_child(
            &mut r,
            InfosetElement::simple(
                QName::local("a"),
                ElementState::Value(DfdlValue::String("AB".into())),
            ),
        );
        // Add sibling `z` after `a` in `root`.
        add_child(
            &mut r,
            InfosetElement::simple(
                QName::local("z"),
                ElementState::Value(DfdlValue::String("Z".into())),
            ),
        );
        // Unparse `root` and verify `twoByteSwap` did not cut short `pseq`.
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        // `"AB"` swapped to `"BA"` plus trailing `"Z"` = `"BAZ"`.
        assert_eq!(&out, b"BAZ");
    }

    // P0-3b: Zero-branch Choice in a sequence does not skip following siblings or trailing framing.
    {
        // Build `pseq -> [empty_choice(branches=[]), z("Z")]`.
        let mut b = SchemaBuilder::new();
        // Degenerate choice with zero branches; unparser must advance cleanly to `z`.
        let ch = b
            .add_term_with_props(
                QName::local("empty_choice"),
                TermKind::Choice(CompiledChoice {
                    // Empty branch list exercises early-exit guard on choice groups.
                    branches: alloc::vec![],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Following 1-byte ASCII sibling `z`.
        let z = make_elem(
            &mut b,
            "z",
            CompiledType::Simple(DfdlSimpleType::String),
            // Required scalar child (`[1, 1]`), non-nillable.
            1,
            Some(1),
            false,
            // 1-byte explicit ASCII scalar following `empty_choice`.
            ResolvedProperties {
                // Explicit 1-byte ASCII scalar.
                representation: Representation::Text,
                encoding: dfdl_core::encoding::EncodingKind::Ascii,
                length_kind: LengthKind::Explicit,
                length_prop: Some(DfdlProp::Constant(1)),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        );
        // Sequence `[empty_choice, z]` under `root`.
        let pseq = b
            .add_term_with_props(
                QName::local("pseq"),
                TermKind::Sequence(CompiledSequence {
                    // `empty_choice` precedes `z` in sequence order.
                    members: alloc::vec![ch, z],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Complex `root` wrapping `pseq`.
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Complex(pseq),
            1,
            Some(1),
            false,
            ResolvedProperties::default(),
        );
        // Compile semantic schema for P0-3b.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Assert `z = "Z"` is emitted cleanly after the zero-branch choice.
        let mut r = InfosetElement::complex(QName::local("root"));
        // Only `z` has an infoset element because `empty_choice` has no branches.
        add_child(
            &mut r,
            InfosetElement::simple(
                QName::local("z"),
                ElementState::Value(DfdlValue::String("Z".into())),
            ),
        );
        // Unparse and assert trailing sibling `"Z"` is preserved.
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        // Confirms zero-branch choice did not abort `pseq` early.
        assert_eq!(&out, b"Z");
    }

    // P1-3: Manual MTA on delimiter unparsing at bit offset 1 returns Unparse error.
    {
        // Build `[hdr (1-bit, manual alignment), txt (delimited ASCII with initiator "[", manual alignment)]`.
        let mut b = SchemaBuilder::new();
        // 1-bit header forces writer bit offset to 1 (unaligned).
        let hdr = make_elem(
            &mut b,
            "hdr",
            CompiledType::Simple(DfdlSimpleType::UnsignedByte),
            // Required 1-bit binary scalar (`[1, 1]`).
            1,
            Some(1),
            false,
            // 1-bit explicit binary header leaving bit position at offset 1.
            ResolvedProperties {
                // Binary 1-bit field misaligns cursor from byte boundaries.
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                // Emits 1 bit, misaligning the writer from byte boundaries.
                length_prop: Some(DfdlProp::Constant(1)),
                length_units: LengthUnits::Bits,
                alignment_kind: AlignmentKind::Manual,
                ..Default::default()
            },
        );
        // Delimiter initiator `"["` requires byte alignment; `AlignmentKind::Manual` forbids auto-aligning.
        let txt = make_elem(
            &mut b,
            "txt",
            CompiledType::Simple(DfdlSimpleType::String),
            // Required delimited text scalar (`[1, 1]`).
            1,
            Some(1),
            false,
            // Delimited ASCII string whose initiator `"["` triggers mandatory text alignment check.
            ResolvedProperties {
                // Text representation enforces character encoding alignment rules.
                representation: Representation::Text,
                // ASCII has an 8-bit Mandatory Text Alignment (MTA) requirement.
                encoding: dfdl_core::encoding::EncodingKind::Ascii,
                // Delimited text framing includes literal `"["` initiator.
                length_kind: LengthKind::Delimited,
                // Delimiter initiator requires mandatory text alignment (8-bit boundary).
                initiator_prop: Some(DfdlProp::Constant("[".into())),
                // Manual alignment prohibits implicit skip bits before `"["`.
                alignment_kind: AlignmentKind::Manual,
                ..Default::default()
            },
        );
        // Sequence `[hdr, txt]` inside complex `root`.
        let pseq = b
            .add_term_with_props(
                QName::local("pseq"),
                TermKind::Sequence(CompiledSequence {
                    // `hdr` puts writer at bit 1 before `txt` attempts delimiter framing.
                    members: alloc::vec![hdr, txt],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Complex `root` wrapping `pseq`.
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Complex(pseq),
            // Required singleton root complex element (`[1, 1]`).
            1,
            Some(1),
            false,
            ResolvedProperties::default(),
        );
        // Compile semantic schema for P1-3.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Unparse `hdr=1, txt="A"` and assert `DFDLErrorKind::Unparse` is raised at bit offset 1.
        let mut r = InfosetElement::complex(QName::local("root"));
        // Populate `hdr = 1` (writes single `1` bit).
        add_child(
            &mut r,
            InfosetElement::simple(
                QName::local("hdr"),
                ElementState::Value(DfdlValue::UnsignedByte(1)),
            ),
        );
        // Populate `txt = "A"`, whose `"["` initiator triggers MTA check failure.
        add_child(
            &mut r,
            InfosetElement::simple(
                QName::local("txt"),
                ElementState::Value(DfdlValue::String("A".into())),
            ),
        );
        // Expect `DFDLErrorKind::Unparse` on manual MTA violation before initiator `"["`.
        let err = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap_err();
        // Manual alignment forbids emitting alignment fill bits, so `DFDLErrorKind::Unparse` fires.
        assert_eq!(err.kind, DFDLErrorKind::Unparse);
    }

    // P1-4: unparse_nil_payload honors encodingErrorPolicy="error" on unencodable nilValue.
    {
        // Configure ASCII element with `encoding_error_policy_error = true` and non-ASCII `nilValue = "€"`.
        let mut b = SchemaBuilder::new();
        // Set `encodingErrorPolicy="error"` and non-encodable `nilValue="€"` under ASCII encoding.
        let nil_props = ResolvedProperties {
            // Text representation encodes `nilValue` bytes using `encoding`.
            representation: Representation::Text,
            // 7-bit ASCII cannot represent U+20AC (`'€'`).
            encoding: dfdl_core::encoding::EncodingKind::Ascii,
            // Require hard error on unmappable characters rather than replacement.
            encoding_error_policy_error: true,
            // Explicit 1-character width matching `"€"`.
            length_kind: LengthKind::Explicit,
            // Exactly 1 character for literal nil value `"€"`.
            length_prop: Some(DfdlProp::Constant(1)),
            // Character length units apply after character encoding fails on `'€'`.
            length_units: LengthUnits::Characters,
            // Literal nil sentinel `"€"` cannot encode into 7-bit ASCII.
            nil_kind: NilKind::LiteralValue,
            // Euro sign U+20AC triggers `Unparse` error in 7-bit ASCII encoder.
            nil_value_prop: Some(DfdlProp::Constant("€".into())),
            ..Default::default()
        };
        // Register nillable `root` element with `nil_props`.
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Simple(DfdlSimpleType::String),
            // Required scalar (`min=1, max=1`), nillable (`true`).
            1,
            Some(1),
            true,
            nil_props,
        );
        // Set `root` as schema entry point and build semantic schema.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Unparse nilled `root` and assert `DFDLErrorKind::Unparse` on unmappable `'€'`.
        let r = InfosetElement::simple(QName::local("root"), ElementState::Nil);
        // Drive `run_unparse` to hit `unparse_nil_payload` encoding failure path.
        let err = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap_err();
        // Unmappable character under `encodingErrorPolicy="error"` must surface as `Unparse`.
        assert_eq!(err.kind, DFDLErrorKind::Unparse);
    }
}

/// Verifies binary BCD `xs:time` unparsing across precompiled `CompiledCalendarPattern`
/// plans and uncompiled string-pattern fallback paths.
///
/// # Scenarios Covered
///
/// 1. Precompiled valid BCD `xs:time` pattern `"hhmmss"` encodes `"01:02:03"`
///    as `[0x01, 0x02, 0x03]`.
/// 2. Uncompiled fallback pattern `"hhmmss"` matches `[0x01, 0x02, 0x03]`.
/// 3. Precompiled pattern `"yyyyHH"` (date symbol `'y'` on `xs:time`) raises
///    `DFDLErrorKind::SchemaDefinition`.
/// 4. Precompiled pattern `"hh-mm-ss"` (non-digit `'-'` literal in BCD)
///    raises `DFDLErrorKind::SchemaDefinition`.
/// 5. Fallback invalid pattern `"yyyy-MM-dd"` on `xs:time` raises
///    `DFDLErrorKind::SchemaDefinition`.
///
/// # Pattern Parity Matrix
///
/// ```text
/// Pattern       | Precompiled | Input Time | Outcome
/// --------------+-------------+------------+----------------------------------
/// "hhmmss"      | Some(...)   | "01:02:03" | Ok([0x01, 0x02, 0x03])
/// "hhmmss"      | None        | "01:02:03" | Ok([0x01, 0x02, 0x03])
/// "yyyyHH"      | Some(...)   | "01:02:03" | Err(SchemaDefinition) ('y' invalid)
/// "hh-mm-ss"    | Some(...)   | "01:02:03" | Err(SchemaDefinition) ('-' invalid)
/// "yyyy-MM-dd"  | None        | "01:02:03" | Err(SchemaDefinition)
/// ```
///
/// # Validation Invariants
///
/// - BCD patterns require `xs:time`-compatible digit fields (`H`/`h`/`m`/`s`)
///   and disallow literal non-digit tokens or date components such as `'y'`.
/// - Both precompiled (`Some(CompiledCalendarPattern)`) and uncompiled
///   (`None`) paths must enforce identical `SchemaDefinition` diagnostics.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`binaryCalendarRep="bcd"` & `calendarPattern`)
#[test]
fn test_unparse_binary_bcd_time_precompiled_and_fallback_patterns() {
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement,
    };
    use dfdl_core::io::bitstream::BitWriter;
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{CompiledElement, CompiledType, ResolvedProperties, TermKind};
    use dfdl_sir::common::CompiledCalendarPattern;
    use dfdl_sir::types::{BinaryCalendarRep, DfdlProp, LengthKind, LengthUnits, Representation};

    // Helper closure: builds a 3-byte explicit binary BCD `xs:time` schema with optional precompiled pattern.
    let make_bcd_time_schema = |pat: &str, precompiled: Option<CompiledCalendarPattern>| {
        // Explicit 3-byte binary container (6 BCD nibbles = HH/hh + mm + ss).
        let mut b = SchemaBuilder::new();
        let mut props = ResolvedProperties {
            // Binary calendar encoding using BCD nibbles.
            representation: Representation::Binary,
            // Fixed width avoids delimited framing and measures 6 BCD nibbles directly.
            length_kind: LengthKind::Explicit,
            // 3 bytes hold 6 BCD digits (`hh`, `mm`, `ss`).
            length: Some(3),
            // Express the explicit 3-unit container size in bytes.
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        // Populate explicit calendar pattern and optional precompiled `CompiledCalendarPattern`.
        let cal = props.calendar_mut();
        // Mark `calendarPatternKind="explicit"` so `pat` is used instead of implicit ISO format.
        cal.calendar_pattern_kind_explicit = true;
        // Raw string pattern retained as fallback if `compiled_calendar_pattern` is `None`.
        cal.calendar_pattern_prop = Some(DfdlProp::Constant(String::from(pat)));
        // Inject precompiled pattern (`Some`) or omit (`None`) to test fallback compilation.
        cal.compiled_calendar_pattern = precompiled;
        // BCD representation rejects non-digit pattern literals during unparse.
        cal.binary_calendar_rep = BinaryCalendarRep::Bcd;
        // Register root `xs:time` element `t`.
        let elem = CompiledElement {
            name: QName::local("t"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Time),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Add `t` as root element and lower to `SemanticSchema`.
        let root = b
            .add_term_with_props(QName::local("t"), TermKind::Element(elem), props)
            .unwrap();
        b.set_root(root);
        b.build_semantic().unwrap()
    };

    // Helper closure: unparses `doc` into big-endian MSBF bytes.
    let unparse_bytes = |sch: &dfdl_sir::semantic::SemanticSchema, doc: &InfosetDocument| {
        // Write into an in-memory sink and flush to collect exact emitted bytes.
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Execute `UnparserEngine::unparse_document` and flush buffered bits.
        let mut unparser = UnparserEngine::new(sch, &mut writer);
        unparser.unparse_document(doc)?;
        writer.flush()?;
        Ok::<_, dfdl_core::error::DFDLError>(writer.into_sink().into_vec())
    };

    // 1. Precompiled valid BCD xs:time pattern ("hhmmss")
    // Precompile `"hhmmss"` and verify `01:02:03` unparses to `[0x01, 0x02, 0x03]`.
    let compiled_ok = dfdl_kernel::shared::calendar::compile_calendar_pattern("hhmmss", None).unwrap();
    let sch_pre = make_bcd_time_schema("hhmmss", Some(compiled_ok));
    // Construct shared `xs:time` infoset document `"01:02:03"`.
    let doc_ok = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("t"),
        ElementState::Value(DfdlValue::Time("01:02:03".into())),
    ));
    // Expect packed BCD digits `[0x01, 0x02, 0x03]`.
    assert_eq!(
        unparse_bytes(&sch_pre, &doc_ok).unwrap(),
        alloc::vec![0x01, 0x02, 0x03]
    );

    // 2. Fallback (no precompiled pattern) valid BCD xs:time pattern ("hhmmss")
    // Omit `compiled_calendar_pattern` to exercise runtime pattern parsing parity.
    let sch_fb = make_bcd_time_schema("hhmmss", None);
    // Uncompiled fallback must emit identical `[0x01, 0x02, 0x03]` BCD bytes.
    assert_eq!(
        unparse_bytes(&sch_fb, &doc_ok).unwrap(),
        alloc::vec![0x01, 0x02, 0x03]
    );

    // 3. Precompiled pattern invalid for xs:time ("yyyyHH" contains date symbol 'y') -> SchemaDefinition error
    // `xs:time` forbids year symbol `'y'` even when precompiled pattern succeeded syntactically.
    let compiled_bad_type = dfdl_kernel::shared::calendar::compile_calendar_pattern("yyyyHH", None).unwrap();
    // Attach the compiled date+time pattern to an `xs:time` element.
    let sch_bad_pre = make_bcd_time_schema("yyyyHH", Some(compiled_bad_type));
    // Unparsing must reject date-field symbol `'y'` on `xs:time` with `SchemaDefinition`.
    let err_pre = unparse_bytes(&sch_bad_pre, &doc_ok).unwrap_err();
    assert_eq!(err_pre.kind, DFDLErrorKind::SchemaDefinition);

    // 4. Precompiled pattern with non-digit literal token ("hh-mm-ss") -> SchemaDefinition error
    // BCD calendars cannot encode ASCII separator characters such as `'-'`.
    let compiled_lit = dfdl_kernel::shared::calendar::compile_calendar_pattern("hh-mm-ss", None).unwrap();
    // Attach the compiled literal-containing pattern to the BCD `xs:time` schema.
    let sch_lit_pre = make_bcd_time_schema("hh-mm-ss", Some(compiled_lit));
    // Non-digit literal tokens inside BCD patterns must raise `SchemaDefinition`.
    let err_lit = unparse_bytes(&sch_lit_pre, &doc_ok).unwrap_err();
    assert_eq!(err_lit.kind, DFDLErrorKind::SchemaDefinition);

    // 5. Fallback invalid pattern -> SchemaDefinition error
    // Runtime uncompiled pattern `"yyyy-MM-dd"` must also reject on `xs:time` with SDE.
    let sch_bad_fb = make_bcd_time_schema("yyyy-MM-dd", None);
    // Confirm fallback path raises the same `SchemaDefinition` error kind.
    let err_fb = unparse_bytes(&sch_bad_fb, &doc_ok).unwrap_err();
    assert_eq!(err_fb.kind, DFDLErrorKind::SchemaDefinition);
}

/// Verifies string-formatting parity between `try_current_infoset_path_key`
/// and `Display` formatting of `try_current_infoset_path` across empty,
/// namespaced, indexed, and non-empty `base_path` configurations.
///
/// # Scenarios Covered
///
/// 1. Empty `base_path` and empty `path_stack` -> `"/"`.
/// 2. Multi-step `path_stack` mixing unprefixed (`root`), Clark-namespaced and
///    indexed (`{urn:demo}item[3]`), and local indexed (`leaf[1]`) steps.
/// 3. Non-empty `base_path` prefixes, both absolute (`"/envelope[1]"`) and
///    relative with parent traversal (`"rel/..[2]"`).
///
/// # Key Construction Invariants
///
/// - `try_current_infoset_path_key` builds the canonical path string directly
///   for `unparsed_start_bits` and `ovc_values` map lookups without allocating
///   intermediate `InfosetPath` segments.
/// - Its output must remain byte-for-byte identical to `Display` formatting
///   of `try_current_infoset_path()` for all stack and `base_path` combinations.
#[test]
fn test_try_current_infoset_path_key_parity() {
    use alloc::borrow::Cow;
    use dfdl_core::io::{
        bitstream::BitWriter,
        sink::VecByteSink,
        traits::{BitOrder, ByteOrder},
    };
    use dfdl_core::types::{InfosetPath, QName};
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{CompiledElement, CompiledType, ResolvedProperties, TermKind};

    // Build minimal single-element schema to instantiate `UnparserEngine`.
    let mut b = SchemaBuilder::new();
    // Single scalar `xs:int` element `r` serves as the dummy schema root.
    let r = b
        .add_term_with_props(
            QName::local("r"),
            TermKind::Element(CompiledElement {
                name: QName::local("r"),
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                // Required singleton scalar root.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Lower schema and instantiate `UnparserEngine` with an unused sink writer.
    b.set_root(r);
    let sch = b.build_semantic().unwrap();
    // Create MSBF/BigEndian writer required by `UnparserEngine::new`.
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Construct engine instance with empty `base_path` and `path_stack`.
    let mut engine = UnparserEngine::new(&sch, &mut writer);

    // 1. Empty root path -> "/"
    // When both `base_path` and `path_stack` are empty, both methods yield `"/"`.
    assert_eq!(
        engine.try_current_infoset_path_key().unwrap(),
        alloc::format!("{}", engine.try_current_infoset_path().unwrap())
    );

    // 2. Unprefixed, Clark-namespaced, and indexed path steps
    // Push 3 synthetic frames onto `path_stack` and verify zero-alloc key matches `Display`.
    // Frame 0: unprefixed, unindexed root step `"root"`.
    engine.path_stack.push(("root", None, None));
    // Push a Clark-namespaced array step `{urn:demo}item[3]`.
    engine
        .path_stack
        .push(("item", Some(Cow::Borrowed("urn:demo")), Some(3)));
    // Push an indexed local child step `leaf[1]`.
    engine.path_stack.push(("leaf", None, Some(1)));
    // Compare zero-alloc key against `Display` of `InfosetPath`.
    assert_eq!(
        engine.try_current_infoset_path_key().unwrap(),
        alloc::format!("{}", engine.try_current_infoset_path().unwrap())
    );

    // 3. Non-empty base_path (relative & absolute)
    // Verify concatenation with both an absolute `base_path` and a relative `base_path`.
    engine.base_path = InfosetPath::parse("/envelope[1]");
    // Absolute `base_path` prefixes the stack as `/envelope[1]/root/{urn:demo}item[3]/leaf[1]`.
    assert_eq!(
        engine.try_current_infoset_path_key().unwrap(),
        alloc::format!("{}", engine.try_current_infoset_path().unwrap())
    );
    // Relative `base_path` with `..[2]` exercises non-standard step normalization parity.
    engine.base_path = InfosetPath::parse("rel/..[2]");
    // Verify `try_current_infoset_path_key` preserves exact parity with `Display`.
    assert_eq!(
        engine.try_current_infoset_path_key().unwrap(),
        alloc::format!("{}", engine.try_current_infoset_path().unwrap())
    );
}
