//! Core unit tests for DFDL unparsing of binary/text scalars, encodings, framing, and structural checks.
//!
//! # Architecture Role
//!
//! Submodule of `crate::tests` validating fundamental
//! `UnparserEngine` behaviors and internal element/framing/measure helpers
//! (`fill_byte_value`, `validate_text_number_rounding`, and
//! `measure_element_content_bits`) against minimal `SemanticSchema` fixtures.
//!
//! # Key Invariants
//!
//! - Test writers initialize `BitWriter` in `BitOrder::MostSignificantBitFirst`
//!   unless explicitly testing LSBF sub-byte packed encodings (`X-DFDL-5-BIT-PACKED-LSBF`).
//! - `BitWriter::flush` is always called before reading `VecByteSink` output so
//!   partial sub-byte accumulators are padded and emitted.
//! - Multi-byte numeric fields honor `ResolvedProperties::byte_order` while
//!   sub-byte fields (`<= 8` bits) preserve their single-byte value without swapping.
//! - Schema Definition Errors (SDE) and Processing Errors (PE) are asserted via
//!   exact diagnostic substrings returned in `DFDLError::message`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) — DFDL Infoset model and root/child structure
//! - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) — Unparsing overview and infoset-to-stream serialization
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) — Character encoding and `encodingErrorPolicy`
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) — Framing, alignment, and `fillByte` properties
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) — Simple types, text/binary numbers, justification, and truncation
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) — Choice dispatch and branch matching during unparse
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Bit-length measurement for calculated content
//!
//! # Coverage Summary
//!
//! - **Binary scalars**: `xs:float`/`xs:double` endianness, narrow `8`-bit vs `32`-bit
//!   `xs:int` little-endian width handling, `xs:decimal` minimum bit-width rules, and
//!   `binaryDecimalVirtualPoint` scaling.
//! - **Text encodings**: `X-DFDL-5-BIT-PACKED-LSBF`, `Octal` (`3`-bit), `Packed7Bit`,
//!   and `Ascii` `encodingErrorPolicy` (`replace` vs `error`).
//! - **Text framing & numbers**: `fillByte` definition SDE, string/number padding and
//!   justification (`Left`, `Right`, `Center`), truncation constraints, and
//!   `textNumberRoundingMode="roundUnnecessary"`.
//! - **Infoset & structure**: `xsi:nil` validation on non-nillable elements, simple
//!   elements rejecting child nodes, `xs:choice` unexpected branch errors, Clark-notation
//!   root/child QName mismatch diagnostics, and complex alignment bit measurement.

// Allow test-ergonomic unwraps, panics, indexing, and arithmetic inside assertions.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

// Import shared unparser test helpers (`unparse_binary_bytes`, `build_test_term_schema`, etc.).
use super::*;

/// Verifies IEEE 754 `xs:float` and `xs:double` serialization under big- and little-endian byte orders.
///
/// Confirms that `1.0_f32` (`0x3F80_0000`) and `1.0_f64` (`0x3FF0_0000_0000_0000`)
/// are emitted MSB-first under `ByteOrder::BigEndian` and byte-reversed under
/// `ByteOrder::LittleEndian`.
///
/// # Expected Output
///
/// - `Float(1.0)` big-endian: `[0x3F, 0x80, 0x00, 0x00]`
/// - `Float(1.0)` little-endian: `[0x00, 0x00, 0x80, 0x3F]`
/// - `Double(1.0)` little-endian: `[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xF0, 0x3F]`
///
/// # Normative References
///
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) — Binary floating-point representation and `byteOrder`
#[test]
fn test_unparse_binary_float_double_byte_order() {
    // Arrange: IEEE 754 single-precision 1.0 (exponent=127, fraction=0 -> 0x3F80_0000).
    let f = DfdlValue::Float(1.0);
    // Assert: big-endian emits sign+exponent byte `0x3F` at index 0.
    assert_eq!(
        unparse_binary_bytes(&f, ByteOrder::BigEndian),
        [0x3F, 0x80, 0, 0]
    );
    // Assert: little-endian emits LSB `0x00` at index 0 and MSB `0x3F` at index 3.
    assert_eq!(
        unparse_binary_bytes(&f, ByteOrder::LittleEndian),
        [0, 0, 0x80, 0x3F]
    );
    // Arrange: IEEE 754 double-precision 1.0 (exponent=1023, fraction=0 -> 0x3FF0_0000_0000_0000).
    let d = DfdlValue::Double(1.0);
    // Assert: little-endian reverses all 8 bytes so `0xF0` and `0x3F` sit at indices 6..=7.
    assert_eq!(
        unparse_binary_bytes(&d, ByteOrder::LittleEndian),
        [0, 0, 0, 0, 0, 0, 0xF0, 0x3F]
    );
}

/// Verifies that narrow (`8`-bit) little-endian `xs:int` fields are not padded or swapped as 32-bit words.
///
/// Compares explicit `8`-bit vs `32`-bit output for `DfdlValue::Int(1)` under
/// `ByteOrder::LittleEndian` to ensure bit-width slicing precedes byte ordering.
///
/// # Expected Output
///
/// - `8`-bit little-endian `Int(1)`: `[0x01]` (single byte, no word swap)
/// - `32`-bit little-endian `Int(1)`: `[0x01, 0x00, 0x00, 0x00]` (4-byte LSB-first)
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Explicit `length` in bits
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary integer representation and `byteOrder`
#[test]
fn test_unparse_int_little_endian_narrow_not_swapped() {
    // Arrange: signed integer value `1` tested at two explicit bit widths.
    let one = DfdlValue::Int(1);
    // Assert: 8-bit field emits a single byte `[0x01]` without 32-bit padding.
    assert_eq!(
        unparse_binary_bytes_len(&one, ByteOrder::LittleEndian, Some(8)),
        [1]
    );
    // Assert: 32-bit little-endian field emits LSB `[1, 0, 0, 0]`.
    assert_eq!(
        unparse_binary_bytes_len(&one, ByteOrder::LittleEndian, Some(32)),
        [1, 0, 0, 0]
    );
}

/// Verifies that numeric text values exceeding an explicit `length` error when truncation is disabled.
///
/// Constructs a text `xs:double` element with `lengthKind="explicit"`, `length=4`,
/// and `truncateSpecifiedLengthString=false`, then passes `DfdlValue::Double(0.555)`
/// (`5` characters) with `allow_truncate = true`. Numeric types must still reject
/// truncation with a `"cannot truncate"` error.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Fixed-length text value bounds
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Text number unparsing and overflow errors
#[test]
fn test_unparse_number_truncation_prohibited_error() {
    // Arrange: MSB-first / big-endian bit writer over an in-memory byte sink.
    let sink = VecByteSink::new();
    let mut writer = BitWriter::new(
        sink,
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    // Build a single-root `xs:double` schema with explicit 4-character text length.
    let mut builder = SchemaBuilder::new();
    let elem = dfdl_hir::ir::CompiledElement {
        // Root element QName `{}root`.
        name: dfdl_core::types::QName::local("root"),
        // Scalar `xs:double` type triggers numeric text formatting.
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Double),
        // Required single occurrence, non-nillable, no default.
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Explicit 4-unit text framing with string truncation disabled.
    let props = ResolvedProperties {
        // Text representation formats the double as decimal digits `"0.555"`.
        representation: Representation::Text,
        // Fixed 4-character length (`LengthKind::Explicit`, default `Characters` units).
        length_kind: LengthKind::Explicit,
        length: Some(4),
        // Disallow truncation at the schema-property level as well.
        truncate_specified_length_string: false,
        ..Default::default()
    };
    // Register root element and compile the semantic schema.
    let root_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(elem),
            props,
        )
        .unwrap();
    // Set `"root"` as the single schema entry point and lower to `SemanticSchema`.
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();
    // Act: attempt to unparse `"0.555"` (5 chars) into the 4-char field;
    // `allow_truncate = true` still refuses truncation for numeric values.
    let mut unparser = UnparserEngine::new(&schema, &mut writer);
    let val = DfdlValue::Double(0.555);
    // `simple_type = None` infers `Double` from `val`; `allow_truncate = true` is ignored for numbers.
    let res = unparser.unparse_text_value_for_type_with_trunc(
        &val,
        schema.semantic_term(root_id).unwrap(),
        None,
        true,
    );
    // Assert: unparsing fails with a `"cannot truncate"` diagnostic.
    assert!(res.is_err());
    let err = res.unwrap_err();
    assert!(err.message.as_str().contains("cannot truncate"));
}

/// Unparses a scalar `DfdlValue` as text using custom framing/encoding properties and `BitOrder`.
///
/// Builds a single-root `xs:string` `SemanticSchema` with `props`, runs
/// `UnparserEngine::unparse_text_value_for_type_with_trunc` (`simple_type = None`,
/// `allow_truncate = true`), flushes the writer, and returns either the emitted
/// byte vector or the unparse error message string.
///
/// # Arguments
///
/// - `val`: Scalar `DfdlValue` to serialize in text representation.
/// - `props`: Resolved DFDL properties (encoding, length, error policy, etc.).
/// - `order`: Target `BitOrder` passed to `BitWriter` (critical for sub-byte encodings).
///
/// # Returns
///
/// `Ok(Vec<u8>)` containing flushed bytes on success, or `Err(String)` with
/// `DFDLError::message` if text unparsing fails.
///
/// # Panics
///
/// Panics if fixture schema compilation or `BitWriter::flush` fails unexpectedly.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) — Unparsing overview
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) — Text encoding and bit-packed charsets
fn unparse_text_bytes(
    val: &DfdlValue,
    props: &ResolvedProperties,
    order: dfdl_core::io::traits::BitOrder,
) -> Result<Vec<u8>, String> {
    // Initialize an in-memory writer with the caller's bit order (big-endian byte order).
    let sink = VecByteSink::new();
    let mut writer = BitWriter::new(sink, order, dfdl_core::io::traits::ByteOrder::BigEndian);
    // Build a minimal single-root `xs:string` schema carrying `props`.
    let mut builder = SchemaBuilder::new();
    let elem = dfdl_hir::ir::CompiledElement {
        // Unqualified root element name `"root"`.
        name: dfdl_core::types::QName::local("root"),
        // `xs:string` simple type; `simple_type = None` lets `val` drive encoding directly.
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
        // Single required non-nillable scalar.
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Attach the caller's encoding/length/error-policy properties to `"root"`.
    let root_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(elem),
            props.clone(),
        )
        .unwrap();
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();
    // Scope `UnparserEngine` so the writer borrow ends before `flush()` and `into_sink()`.
    {
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser
            .unparse_text_value_for_type_with_trunc(
                val,
                schema.semantic_term(root_id).unwrap(),
                None,
                true,
            )
            .map_err(|e| alloc::string::String::from(e.message.as_str()))?;
    }
    // Flush any partial sub-byte bits before extracting the raw byte buffer.
    writer.flush().unwrap();
    Ok(writer.into_sink().into_vec())
}

/// Verifies bit-packing and length-budget enforcement for sub-byte text encodings.
///
/// Uses `X-DFDL-5-BIT-PACKED-LSBF` with `length=10` (`LengthUnits::Bits`) and
/// `BitOrder::LeastSignificantBitFirst`: `"XX"` encodes two 5-bit codes (`29`, `29`),
/// packing as `[0xBD, 0x03]` (`0b00_000011_101_11101` LSBF), whereas `"XXX"` (`15` bits)
/// exceeds the `10`-bit budget and fails because truncation is disabled.
///
/// # Bit Layout
///
/// - First `'X'` (code `29 = 0b11101`) occupies bits `0..5` of byte `0`.
/// - Second `'X'` (code `29 = 0b11101`) splits across bits `5..8` of byte `0` (`0b101`)
///   and bits `0..2` of byte `1` (`0b11`), yielding `[0xBD, 0x03]`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Bit-packed / sub-byte character encodings
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Explicit `length` in bits
#[test]
fn test_unparse_sub_byte_text_packs_codes() {
    // Arrange: look up the 5-bit LSBF packed charset (`char_bits = 5`, `unit_bits = 5`).
    let enc = dfdl_core::encoding::EncodingKind::parse_name("X-DFDL-5-BIT-PACKED-LSBF").unwrap();
    // Configure explicit 10-bit text framing (exact capacity for 2 five-bit characters).
    let props = ResolvedProperties {
        representation: Representation::Text,
        // Propagate both `char_bits` and `unit_bits` (5 bits each) from the encoding kind.
        encoding: enc,
        encoding_char_bits: enc.char_bits(),
        encoding_unit_bits: enc.unit_bits(),
        // Fixed 10-bit budget using bit units so sub-byte characters are counted directly.
        length_kind: LengthKind::Explicit,
        length: Some(10),
        length_units: dfdl_sir::types::LengthUnits::Bits,
        ..Default::default()
    };
    // LSBF bit order matches the `X-DFDL-5-BIT-PACKED-LSBF` encoding contract.
    let lsb = dfdl_core::io::traits::BitOrder::LeastSignificantBitFirst;
    // Act & Assert: `"XX"` (2 * 5 bits = 10 bits) packs into `[0xBD, 0x03]`.
    let out = unparse_text_bytes(&DfdlValue::String(String::from("XX")), &props, lsb).unwrap();
    assert_eq!(out, [0xBD, 0x03]);
    // Act & Assert: `"XXX"` requires 15 bits, exceeding the 10-bit budget when truncation is off.
    let err = unparse_text_bytes(&DfdlValue::String(String::from("XXX")), &props, lsb);
    // Verify `"cannot truncate"` diagnostic for oversized sub-byte string.
    assert!(err.unwrap_err().contains("cannot truncate"));
}

/// Verifies 3-bit-per-digit packing for the `Octal` text encoding under MSB-first bit order.
///
/// Encodes `"523"` into three 3-bit groups (`101`, `010`, `011`), totaling `9` bits
/// which flush with `7` trailing zero-padding bits into `[0xA9, 0x80]`.
///
/// # Bit Layout
///
/// - `'5'` -> `101`, `'2'` -> `010`, `'3'` -> `011`
/// - Byte `0`: `101_010_01` (`0xA9`)
/// - Byte `1`: `1_0000000` (`0x80`, 1 data bit + 7 zero-fill bits on flush)
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Sub-byte encoding bit packing
#[test]
fn test_unparse_octal_text_three_bits_per_digit() {
    // Arrange: `EncodingKind::Octal` encodes each ASCII octal digit into 3 bits.
    let enc = dfdl_core::encoding::EncodingKind::Octal;
    // Unlimited-length text framing; `char_bits` and `unit_bits` are both `3`.
    let props = ResolvedProperties {
        representation: Representation::Text,
        encoding: enc,
        encoding_char_bits: enc.char_bits(),
        encoding_unit_bits: enc.unit_bits(),
        ..Default::default()
    };
    // MSB-first stream bit order packs digits from bit 7 downward in each byte.
    let msb = dfdl_core::io::traits::BitOrder::MostSignificantBitFirst;
    // Act & Assert: `101 010 011` + 7 flush pad bits -> `[0xA9, 0x80]`.
    let out = unparse_text_bytes(&DfdlValue::String(String::from("523")), &props, msb).unwrap();
    assert_eq!(out, [0xA9, 0x80]);
}

/// Verifies `encodingErrorPolicy` (`replace` vs `error`) for sub-byte (`Packed7Bit`) encodings.
///
/// Unparses U+00A3 (`£`), which is unmappable in 7-bit ASCII: with
/// `encoding_error_policy_error = false` (`replace`), emits `'?'` (`0b0111_111`,
/// zero-padded on flush to `0b0111_1110`); with `encoding_error_policy_error = true`
/// (`error`), fails with `"UnmappableCharacterException"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — `encodingErrorPolicy` (`error` vs `replace`)
#[test]
fn test_unparse_sub_byte_encoding_error_policy() {
    // Arrange: 7-bit packed ASCII encoding (`char_bits = 7`, default policy `replace`).
    let enc = dfdl_core::encoding::EncodingKind::Packed7Bit;
    let mut props = ResolvedProperties {
        representation: Representation::Text,
        // Packed 7-bit ASCII uses 7-bit character and code-unit widths.
        encoding: enc,
        encoding_char_bits: enc.char_bits(),
        encoding_unit_bits: enc.unit_bits(),
        ..Default::default()
    };
    // MSB-first bit order aligns the 7-bit replacement character to the top bits of byte 0.
    let msb = dfdl_core::io::traits::BitOrder::MostSignificantBitFirst;
    // U+00A3 (`£`) lies outside the 7-bit 0x00..=0x7F range.
    let pound = DfdlValue::String(String::from("\u{A3}"));
    // Act & Assert (`replace`): `'?'` (`0x3F = 0b0111_111`) shifts left by 1 pad bit -> `0b0111_1110`.
    let out = unparse_text_bytes(&pound, &props, msb).unwrap();
    assert_eq!(out, [0b0111_1110]);
    // Act & Assert (`error`): enabling strict policy rejects U+00A3 with `UnmappableCharacterException`.
    props.encoding_error_policy_error = true;
    let err = unparse_text_bytes(&pound, &props, msb).unwrap_err();
    // Verify unmappable character error propagates from sub-byte encoder.
    assert!(err.contains("UnmappableCharacterException"));
}

/// Verifies `encodingErrorPolicy` (`replace` vs `error`) for byte-oriented (`Ascii`) encodings.
///
/// Unparses U+00A3 (`£`) in US-ASCII: emits `[b'?']` under `replace` policy and
/// fails with `"UnmappableCharacterException"` when `encoding_error_policy_error = true`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — `encodingErrorPolicy` (`error` vs `replace`)
#[test]
fn test_unparse_byte_encoding_error_policy() {
    // Arrange: 8-bit US-ASCII encoding with default `encoding_error_policy_error = false` (`replace`).
    let mut props = ResolvedProperties {
        representation: Representation::Text,
        encoding: dfdl_core::encoding::EncodingKind::Ascii,
        ..Default::default()
    };
    let msb = dfdl_core::io::traits::BitOrder::MostSignificantBitFirst;
    // U+00A3 (`£`) cannot be represented in 7-bit US-ASCII.
    let pound = DfdlValue::String(String::from("\u{A3}"));
    // Assert (`replace`): unmappable `'£'` substitutes single-byte ASCII `'?'` (`0x3F`).
    assert_eq!(unparse_text_bytes(&pound, &props, msb).unwrap(), [b'?']);
    // Assert (`error`): setting `encoding_error_policy_error` surfaces `UnmappableCharacterException`.
    props.encoding_error_policy_error = true;
    let err = unparse_text_bytes(&pound, &props, msb).unwrap_err();
    assert!(err.contains("UnmappableCharacterException"));
}

/// Verifies that supplying an `xsi:nil` attribute (`Some(true)` or `Some(false)`) on a non-nillable element fails.
///
/// Even when `nil_attribute` is `Some(false)` on a valued element, DFDL forbids
/// the nil property on elements declared with `nillable="false"` (`is_nillable = false`).
///
/// # Test Cases
///
/// 1. `ElementState::Nil` paired with `nil_attribute = Some(true)` on a non-nillable root.
/// 2. `ElementState::Value("val")` paired with `nil_attribute = Some(false)` on a non-nillable root.
///
/// # Normative References
///
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) — Infoset `[nilled]` item and `xsi:nil`
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nillable elements and nil representation
#[test]
fn test_unparse_nil_attribute_validation() {
    // Arrange: initialize an MSB-first / big-endian writer for document unparsing.
    let sink = VecByteSink::new();
    let mut writer = BitWriter::new(
        sink,
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    // Build a non-nillable simple `xs:string` root element.
    let mut builder = SchemaBuilder::new();
    let elem = dfdl_hir::ir::CompiledElement {
        // Unqualified root element `"root"`.
        name: dfdl_core::types::QName::local("root"),
        // Simple `xs:string` content.
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
        // Required single occurrence with `nillable="false"`.
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Register root term with default properties and compile semantic schema.
    let root_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(elem),
            ResolvedProperties::default(),
        )
        .unwrap();
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();

    // Case 1: `ElementState::Nil` with `nil_attribute = Some(true)` on non-nillable element.
    let mut unparser1 = UnparserEngine::new(&schema, &mut writer);
    let doc1 = dfdl_core::infoset::InfosetDocument::with_root(
        dfdl_core::infoset::tree::InfosetElement::simple(
            dfdl_core::types::QName::local("root"),
            dfdl_core::infoset::state::ElementState::Nil,
        )
        .with_nil_attribute(Some(true)),
    );
    // Assert: nil state on a `nillable="false"` element fails validation.
    let err1 = unparser1.unparse_document(&doc1).unwrap_err();
    assert!(err1
        .message
        .as_str()
        .contains("defines nil property but is not nillable"));

    // Case 2: Valued element with explicit `nil_attribute = Some(false)` on non-nillable element.
    let mut unparser2 = UnparserEngine::new(&schema, &mut writer);
    let doc2 = dfdl_core::infoset::InfosetDocument::with_root(
        dfdl_core::infoset::tree::InfosetElement::simple(
            dfdl_core::types::QName::local("root"),
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(
                alloc::string::String::from("val"),
            )),
        )
        .with_nil_attribute(Some(false)),
    );
    // Assert: even `xsi:nil="false"` is rejected when the schema element is not nillable.
    let err2 = unparser2.unparse_document(&doc2).unwrap_err();
    assert!(err2
        .message
        .as_str()
        .contains("defines nil property but is not nillable"));
}

/// Verifies structural infoset-vs-schema mismatch errors for simple elements and `xs:choice` groups.
///
/// Covers two invalid infoset shapes during `UnparserEngine::unparse_document`:
/// 1. Passing a complex `InfosetElement` (with a child element) for a schema element
///    of simple type reports `"Illegal content"` for a `"simple element"`.
/// 2. Passing an unrecognized child (`unexpected_branch`) inside a complex `xs:choice`
///    reports `"Found next element"` and lists the valid choice branches (`c1`, `c2`).
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) — Infoset conformance during unparsing
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) — `xs:choice` branch selection on unparse
#[test]
fn test_unparse_unexpected_child_and_simple_element_with_children() {
    // Case 1: Simple schema element given a complex infoset node containing a child.
    let sink1 = VecByteSink::new();
    let mut writer1 = BitWriter::new(
        sink1,
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    // Build simple `xs:string` root `simple_root`.
    let mut builder = SchemaBuilder::new();
    let simple_elem = dfdl_hir::ir::CompiledElement {
        // Simple-typed root element `simple_root`.
        name: dfdl_core::types::QName::local("simple_root"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
        // Single required non-nillable occurrence.
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Register `simple_root` and compile `schema1`.
    let root_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("simple_root"),
            TermKind::Element(simple_elem),
            ResolvedProperties::default(),
        )
        .unwrap();
    builder.set_root(root_id);
    let schema1 = builder.build_semantic().unwrap();

    // Construct a complex infoset root with an illegal `<child>` element.
    let mut unparser1 = UnparserEngine::new(&schema1, &mut writer1);
    let mut bad_simple_elem = dfdl_core::infoset::tree::InfosetElement::complex(
        dfdl_core::types::QName::local("simple_root"),
    );
    // Attach a child scalar element where only simple content is permitted.
    bad_simple_elem
        .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(
                dfdl_core::types::QName::local("child"),
                dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(1)),
            ),
        ))
        .unwrap();
    let doc1 = dfdl_core::infoset::InfosetDocument::with_root(bad_simple_elem);
    // Act: unparse invalid complex node against simple schema element.
    let err1 = unparser1.unparse_document(&doc1).unwrap_err();
    // Assert: simple element rejects child content with an `"Illegal content"` error.
    assert!(err1.message.as_str().contains("Illegal content"));
    assert!(err1.message.as_str().contains("simple element"));

    // Case 2: Complex `xs:choice` root with branches `c1` and `c2`, fed `unexpected_branch`.
    let sink2 = VecByteSink::new();
    let mut writer2 = BitWriter::new(
        sink2,
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    let mut builder2 = SchemaBuilder::new();
    // Define choice branch `c1` (`xs:string`).
    let c1_elem = dfdl_hir::ir::CompiledElement {
        // First branch QName `"c1"`.
        name: dfdl_core::types::QName::local("c1"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
        // Required single occurrence if branch `c1` is selected.
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Register branch `c1` term in `builder2`.
    let c1_id = builder2
        .add_term_with_props(
            dfdl_core::types::QName::local("c1"),
            TermKind::Element(c1_elem),
            ResolvedProperties::default(),
        )
        .unwrap();

    // Define choice branch `c2` (`xs:string`).
    let c2_elem = dfdl_hir::ir::CompiledElement {
        // Second branch QName `"c2"`.
        name: dfdl_core::types::QName::local("c2"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
        // Required single occurrence if branch `c2` is selected.
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Register branch `c2` term in `builder2`.
    let c2_id = builder2
        .add_term_with_props(
            dfdl_core::types::QName::local("c2"),
            TermKind::Element(c2_elem),
            ResolvedProperties::default(),
        )
        .unwrap();

    // Wrap `c1` and `c2` in a `TermKind::Choice` under `root_choice`.
    let choice_id = builder2
        .add_term_with_props(
            dfdl_core::types::QName::local("choice"),
            TermKind::Choice(dfdl_hir::ir::CompiledChoice {
                branches: alloc::vec![c1_id, c2_id],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();

    // Define the complex root element wrapping the choice model group.
    let choice_root_elem = dfdl_hir::ir::CompiledElement {
        // Root element QName `"root_choice"` backed by `choice_id`.
        name: dfdl_core::types::QName::local("root_choice"),
        type_ir: dfdl_hir::ir::CompiledType::Complex(choice_id),
        // Single required non-nillable root occurrence.
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Register `root_choice`, mark as root, and compile `schema2`.
    let choice_root_id = builder2
        .add_term_with_props(
            dfdl_core::types::QName::local("root_choice"),
            TermKind::Element(choice_root_elem),
            ResolvedProperties::default(),
        )
        .unwrap();
    builder2.set_root(choice_root_id);
    let schema2 = builder2.build_semantic().unwrap();

    // Act: supply `<unexpected_branch>` inside `<root_choice>`.
    let mut unparser2 = UnparserEngine::new(&schema2, &mut writer2);
    let mut bad_choice_elem = dfdl_core::infoset::tree::InfosetElement::complex(
        dfdl_core::types::QName::local("root_choice"),
    );
    // Add child element whose QName matches neither `c1` nor `c2`.
    bad_choice_elem
        .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(
                dfdl_core::types::QName::local("unexpected_branch"),
                dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(1)),
            ),
        ))
        .unwrap();
    let doc2 = dfdl_core::infoset::InfosetDocument::with_root(bad_choice_elem);
    // Act: unparse the mismatched choice child.
    let err2 = unparser2.unparse_document(&doc2).unwrap_err();
    // Assert: choice dispatch fails and names both expected branches `c1` and `c2`.
    assert!(err2.message.as_str().contains("Found next element"));
    assert!(err2.message.as_str().contains("expected one of"));
    assert!(err2.message.as_str().contains("c1"));
    assert!(err2.message.as_str().contains("c2"));
}
/// Verifies that `fill_byte_value` requires `fillByte` to be explicitly defined.
///
/// Returns the resolved byte when `fill_byte_defined` is `true`, and returns a
/// Schema Definition Error (`"Property fillByte is not defined"`) when `false`.
///
/// # Edge Cases
///
/// - Even if `ResolvedProperties::fill_byte` holds a byte value (`0x20`), clearing
///   `fill_byte_defined` must trigger an SDE rather than silently using `fill_byte`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — `fillByte` requirement for alignment/padding
#[test]
fn test_fill_byte_value_requires_definition() {
    // Arrange: `ResolvedProperties` defaults to `fill_byte_defined = true` with `fill_byte = 0x20`.
    let mut props = ResolvedProperties {
        fill_byte: 0x20,
        ..ResolvedProperties::default()
    };
    // Assert: defined `fill_byte` returns `0x20` (ASCII space).
    assert_eq!(fill_byte_value(&props).unwrap(), 0x20);
    // Act & Assert: clearing `fill_byte_defined` triggers an SDE diagnostic.
    props.fill_byte_defined = false;
    let err = fill_byte_value(&props).unwrap_err();
    assert!(err
        .message
        .as_str()
        .contains("Property fillByte is not defined"));
}

/// Verifies `xs:string` justification, left/right padding, and truncation rules.
///
/// Configures an explicit `5`-character string with `textPadKind="padChar"`,
/// `textStringPadCharacter="#"`, and `truncateSpecifiedLengthString="yes"`:
/// - Right justification truncates on the left (`"12345678" -> "45678"`) and
///   pads on the left (`"12" -> "###12"`).
/// - Center justification with `truncateSpecifiedLengthString="yes"` is rejected
///   when truncation would be required.
///
/// # Test Cases
///
/// 1. Right-justified oversized string `"12345678"` (`8` chars) keeps the trailing `5` chars.
/// 2. Right-justified short string `"12"` (`2` chars) prepends `3` `'#'` pad characters.
/// 3. Center-justified oversized string `"1234567"` errors rather than choosing a side to trim.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — `textStringJustification` and `textPadKind`
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) — `truncateSpecifiedLengthString` behavior
#[test]
fn test_unparse_string_justification_and_truncation() {
    // Arrange: explicit 5-char string field with `'#'` padding and truncation enabled.
    let mut props = ResolvedProperties {
        length_kind: dfdl_sir::types::LengthKind::Explicit,
        length: Some(5),
        truncate_specified_length_string: true,
        text_pad_kind: dfdl_sir::types::TextPadKind::PadChar,
        text_pad_char: String::from("#"),
        ..ResolvedProperties::default()
    };

    // Case 1: Right justification truncates excess leading characters (`"12345678"` -> `"45678"`).
    props.text_string_justification = dfdl_sir::types::TextJustification::Right;
    // Compile a single-root `xs:string` schema using right-justified properties.
    let (schema_r, root_r) = super::build_test_term_schema(
        props.clone(),
        dfdl_core::infoset::DfdlSimpleType::String,
        false,
    );
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser = UnparserEngine::new(&schema_r, &mut writer);
    // Unparse 8-char string into 5-char right-justified field.
    unparser
        .unparse_simple_value_for_term(
            schema_r.semantic_term(root_r).unwrap(),
            &DfdlValue::String(String::from("12345678")),
            None,
        )
        .unwrap();
    // Flush writer and assert left-truncated 5-char suffix `"45678"`.
    writer.flush().unwrap();
    assert_eq!(
        core::str::from_utf8(writer.into_sink().as_slice()).unwrap(),
        "45678"
    );

    // Case 2: Right justification pads short values on the left (`"12"` -> `"###12"`).
    let mut writer_pad = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser_pad = UnparserEngine::new(&schema_r, &mut writer_pad);
    // Unparse 2-char string `"12"`, expecting 3 leading `'#'` pad characters.
    unparser_pad
        .unparse_simple_value_for_term(
            schema_r.semantic_term(root_r).unwrap(),
            &DfdlValue::String(String::from("12")),
            None,
        )
        .unwrap();
    // Flush writer and assert left-padded result `"###12"`.
    writer_pad.flush().unwrap();
    assert_eq!(
        core::str::from_utf8(writer_pad.into_sink().as_slice()).unwrap(),
        "###12"
    );

    // Case 3: Center justification prohibits truncating oversized strings per DFDL §13.3.
    props.text_string_justification = dfdl_sir::types::TextJustification::Center;
    // Compile a fresh schema with `textStringJustification = Center`.
    let (schema_c, root_c) =
        super::build_test_term_schema(props, dfdl_core::infoset::DfdlSimpleType::String, false);
    let mut writer_ctr = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser_ctr = UnparserEngine::new(&schema_c, &mut writer_ctr);
    // Attempt to unparse 7-char string `"1234567"` into a center-justified 5-char field.
    let err = unparser_ctr
        .unparse_simple_value_for_term(
            schema_c.semantic_term(root_c).unwrap(),
            &DfdlValue::String(String::from("1234567")),
            None,
        )
        .unwrap_err();
    // Assert: diagnostic explicitly cites both `center` justification and truncation flag.
    assert!(err
        .message
        .as_str()
        .contains("textStringJustification is 'center'"));
    assert!(err
        .message
        .as_str()
        .contains("truncateSpecifiedLengthString is 'yes'"));
}

/// Verifies `textNumberJustification` (`Right`, `Left`, `Center`) with `textNumberPadCharacter`.
///
/// Unparses `DfdlValue::Int(20)` into a `4`-character explicit text field padded with
/// `'x'`, confirming `"xx20"` (right), `"20xx"` (left), and `"x20x"` (center).
///
/// # Test Cases
///
/// 1. `TextJustification::Right`: prepends all `2` pad characters (`"xx20"`).
/// 2. `TextJustification::Left`: appends all `2` pad characters (`"20xx"`).
/// 3. `TextJustification::Center`: places `1` pad character on each side (`"x20x"`).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — `textNumberJustification` and `textNumberPadCharacter`
#[test]
fn test_unparse_text_number_justification_and_padding() {
    // Arrange: 4-char explicit text field padded with `'x'` via `textNumberPadCharacter`.
    let mut base_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: dfdl_sir::types::LengthKind::Explicit,
        length: Some(4),
        text_pad_kind: dfdl_sir::types::TextPadKind::PadChar,
        ..ResolvedProperties::default()
    };
    // Set numeric pad character on `text_number_extras` (distinct from string `text_pad_char`).
    base_props
        .text_number_extras_mut()
        .text_number_pad_character = Some(String::from("x"));

    // Case 1: Right justification pads on the left (`"xx20"`).
    let mut props_right = base_props.clone();
    props_right.text_number_justification = dfdl_sir::types::TextJustification::Right;
    // Compile `xs:int` schema and writer for right-justified numeric padding.
    let (sch_r, rid_r) =
        super::build_test_term_schema(props_right, dfdl_core::infoset::DfdlSimpleType::Int, false);
    let mut writer_r = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser_r = UnparserEngine::new(&sch_r, &mut writer_r);
    // Unparse `20` and verify 2 leading `'x'` pad characters.
    unparser_r
        .unparse_simple_value_for_term(
            sch_r.semantic_term(rid_r).unwrap(),
            &DfdlValue::Int(20),
            None,
        )
        .unwrap();
    writer_r.flush().unwrap();
    assert_eq!(
        core::str::from_utf8(writer_r.into_sink().as_slice()).unwrap(),
        "xx20"
    );

    // Case 2: Left justification pads on the right (`"20xx"`).
    let mut props_left = base_props.clone();
    props_left.text_number_justification = dfdl_sir::types::TextJustification::Left;
    // Compile `xs:int` schema and writer for left-justified numeric padding.
    let (sch_l, rid_l) =
        super::build_test_term_schema(props_left, dfdl_core::infoset::DfdlSimpleType::Int, false);
    let mut writer_l = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser_l = UnparserEngine::new(&sch_l, &mut writer_l);
    // Unparse `20` and verify 2 trailing `'x'` pad characters.
    unparser_l
        .unparse_simple_value_for_term(
            sch_l.semantic_term(rid_l).unwrap(),
            &DfdlValue::Int(20),
            None,
        )
        .unwrap();
    writer_l.flush().unwrap();
    assert_eq!(
        core::str::from_utf8(writer_l.into_sink().as_slice()).unwrap(),
        "20xx"
    );

    // Case 3: Center justification splits the 2 pad characters evenly (`"x20x"`).
    let mut props_ctr = base_props;
    props_ctr.text_number_justification = dfdl_sir::types::TextJustification::Center;
    // Compile `xs:int` schema and writer for center-justified numeric padding.
    let (sch_c, rid_c) =
        super::build_test_term_schema(props_ctr, dfdl_core::infoset::DfdlSimpleType::Int, false);
    let mut writer_c = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser_c = UnparserEngine::new(&sch_c, &mut writer_c);
    // Unparse `20` and verify 1 leading and 1 trailing `'x'` pad character.
    unparser_c
        .unparse_simple_value_for_term(
            sch_c.semantic_term(rid_c).unwrap(),
            &DfdlValue::Int(20),
            None,
        )
        .unwrap();
    writer_c.flush().unwrap();
    assert_eq!(
        core::str::from_utf8(writer_c.into_sink().as_slice()).unwrap(),
        "x20x"
    );
}

/// Verifies that `measure_element_content_bits` accounts for inter-child bit alignment padding.
///
/// Builds a complex `payload` element wrapping a 3-member sequence:
/// - `sublength`: `4` bits, `alignment=1` bit (offset `0..4`)
/// - `subfield1`: `5` bits, `alignment=1` bit (offset `4..9`)
/// - `subfield2`: `4` bits, `alignment=8` bits (requires `7` alignment bits `9..16`, then `16..20`)
///
/// Asserts that `measure_element_content_bits` returns exactly `20` bits.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Bit/byte alignment and `fillByte` skipping
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Content length measurement for length expressions
#[test]
fn test_measure_element_content_bits_complex_alignment() {
    let mut builder = dfdl_hir::builder::SchemaBuilder::new();
    // Child 1 (`sublength`): 4-bit unsigned binary int, 1-bit aligned (ends at bit 4).
    let sublen_elem = dfdl_hir::ir::CompiledElement {
        // 4-bit unsigned binary integer field.
        name: dfdl_core::types::QName::local("sublength"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(
            dfdl_core::infoset::DfdlSimpleType::UnsignedInt,
        ),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Explicit 4-bit width with 1-bit alignment (no alignment padding before `sublength`).
    let mut p1 = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: dfdl_sir::types::LengthKind::Explicit,
        length: Some(4),
        length_units: dfdl_sir::types::LengthUnits::Bits,
        alignment: 1,
        alignment_units: dfdl_sir::types::AlignmentUnits::Bits,
        ..ResolvedProperties::default()
    };
    // Alignment skipping requires `fillByte` to be defined.
    p1.fill_byte_defined = true;
    let id1 = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("sublength"),
            TermKind::Element(sublen_elem),
            p1,
        )
        .unwrap();

    // Child 2 (`subfield1`): 5-bit unsigned binary int, 1-bit aligned (ends at bit 9).
    let sub1_elem = dfdl_hir::ir::CompiledElement {
        // 5-bit unsigned binary integer field.
        name: dfdl_core::types::QName::local("subfield1"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(
            dfdl_core::infoset::DfdlSimpleType::UnsignedInt,
        ),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Explicit 5-bit width with 1-bit alignment (starts immediately at bit 4).
    let mut p2 = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: dfdl_sir::types::LengthKind::Explicit,
        length: Some(5),
        length_units: dfdl_sir::types::LengthUnits::Bits,
        alignment: 1,
        alignment_units: dfdl_sir::types::AlignmentUnits::Bits,
        ..ResolvedProperties::default()
    };
    p2.fill_byte_defined = true;
    let id2 = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("subfield1"),
            TermKind::Element(sub1_elem),
            p2,
        )
        .unwrap();

    // Child 3 (`subfield2`): 4-bit unsigned binary int with 8-bit alignment (pads 7 bits from 9 to 16).
    let sub2_elem = dfdl_hir::ir::CompiledElement {
        // 4-bit unsigned binary integer field aligned to the next byte boundary.
        name: dfdl_core::types::QName::local("subfield2"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(
            dfdl_core::infoset::DfdlSimpleType::UnsignedInt,
        ),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Explicit 4-bit width aligned to an 8-bit (byte) boundary after bit 9 -> 7 gap bits.
    let mut p3 = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: dfdl_sir::types::LengthKind::Explicit,
        length: Some(4),
        length_units: dfdl_sir::types::LengthUnits::Bits,
        alignment: 8,
        alignment_units: dfdl_sir::types::AlignmentUnits::Bits,
        ..ResolvedProperties::default()
    };
    p3.fill_byte_defined = true;
    let id3 = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("subfield2"),
            TermKind::Element(sub2_elem),
            p3,
        )
        .unwrap();

    // Group the three bit-packed fields in a sequence under complex `payload`.
    let seq_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("seq"),
            TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
                members: alloc::vec![id1, id2, id3],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();

    // Define complex root element `payload` backed by `seq_id`.
    let payload_elem = dfdl_hir::ir::CompiledElement {
        // Complex element QName `"payload"` containing the 3-member bit-packed sequence.
        name: dfdl_core::types::QName::local("payload"),
        type_ir: dfdl_hir::ir::CompiledType::Complex(seq_id),
        // Required single occurrence, non-nillable, no default.
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Register `payload` as root and compile the semantic schema.
    let payload_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("payload"),
            TermKind::Element(payload_elem),
            ResolvedProperties::default(),
        )
        .unwrap();
    builder.set_root(payload_id);
    let schema = builder.build_semantic().unwrap();

    // Populate matching unsigned integer values (`5`, `21`, `10`) in the infoset tree.
    let mut payload_node = dfdl_core::infoset::tree::InfosetElement::complex(
        dfdl_core::types::QName::local("payload"),
    );
    // `5` fits in 4 bits (`0101`).
    payload_node
        .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(
                dfdl_core::types::QName::local("sublength"),
                dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedInt(5)),
            ),
        ))
        .unwrap();
    // `21` fits in 5 bits (`10101`).
    payload_node
        .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(
                dfdl_core::types::QName::local("subfield1"),
                dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedInt(21)),
            ),
        ))
        .unwrap();
    // `10` fits in 4 bits (`1010`), preceded by 7 alignment bits to reach byte offset 2 (bit 16).
    payload_node
        .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(
                dfdl_core::types::QName::local("subfield2"),
                dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedInt(10)),
            ),
        ))
        .unwrap();

    // Act: measure total content bit length starting at `InfosetPath::root()` with no dynamic overrides.
    let path = dfdl_core::types::InfosetPath::root();
    let bits = measure_element_content_bits(&schema, None, &payload_node, &path, None).unwrap();
    // Assert: 4 (sublength) + 5 (subfield1) + 7 (alignment to 8 bits) + 4 (subfield2) = 20 bits.
    assert_eq!(bits, 20);
}

/// Verifies `validate_text_number_rounding` when `textNumberRoundingMode="roundUnnecessary"`.
///
/// Against pattern `"##.##;"` (`2` fractional digits):
/// - `"0.125"` requires rounding and must fail (`"rounding is required"` / `"roundUnnecessary"`).
/// - `"0.12"` and `"0.1200"` (insignificant trailing zeros) succeed without rounding.
///
/// # Edge Cases
///
/// - Trailing fractional zeros (`"0.1200"`) beyond the pattern's `2` decimal places
///   do not alter the numeric value and therefore require no rounding.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — `textNumberPattern` and `textNumberRoundingMode`
#[test]
fn test_unparse_number_rounding_unnecessary() {
    // Arrange: pattern `"##.##;"` allowing 2 fractional digits, with explicit `roundUnnecessary`.
    let mut props = ResolvedProperties::default();
    // Two `#` fractional placeholders permit at most 2 non-zero decimal digits.
    props.text_number_extras_mut().text_number_pattern = Some(String::from("##.##;"));
    // Mark rounding mode as explicitly configured so validation enforces `RoundUnnecessary`.
    props.text_number_extras_mut().text_number_rounding_explicit = true;
    props.text_number_extras_mut().text_number_rounding_mode =
        dfdl_sir::types::TextNumberRoundingMode::RoundUnnecessary;
    // Act & Assert: non-zero 3rd fractional digit (`0.125`) requires rounding -> error.
    let err = validate_text_number_rounding(&DfdlValue::Decimal(String::from("0.125")), &props)
        .unwrap_err();
    assert!(err.message.as_str().contains("rounding is required"));
    assert!(err.message.as_str().contains("roundUnnecessary"));

    // Assert: exact 2-decimal value (`0.12`) passes without rounding.
    assert!(
        validate_text_number_rounding(&DfdlValue::Decimal(String::from("0.12")), &props).is_ok()
    );
    // Assert: trailing zero digits (`0.1200`) are insignificant and require no rounding.
    assert!(
        validate_text_number_rounding(&DfdlValue::Decimal(String::from("0.1200")), &props).is_ok()
    );
}

/// Verifies that `UnparserEngine::unparse_document` rejects a root element whose namespace mismatches the schema.
///
/// Compiles a schema expecting `{http://example.com}root` and supplies an unqualified
/// `{}root` infoset element, checking the Clark-notation error diagnostic.
///
/// # Expected Diagnostic
///
/// - Mentions both `"expected element start '{http://example.com}root'"` and
///   `"received '{}root'"` in Clark `{namespace}localName` notation.
///
/// # Normative References
///
/// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) — Infoset element names and namespaces
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) — Root element validation on unparse
#[test]
fn test_unparse_root_element_namespace_mismatch() {
    // Arrange: schema root qualified in `http://example.com`.
    let mut builder = dfdl_hir::builder::SchemaBuilder::new();
    let root_elem = dfdl_hir::ir::CompiledElement {
        // Expect namespace `http://example.com` and local name `"root"`.
        name: dfdl_core::types::QName::with_namespace("http://example.com", "root", None),
        // Simple `xs:string` scalar content.
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
        // Single required non-nillable root occurrence.
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Register root element and compile semantic schema.
    let root_id = builder
        .add_term_with_props(
            root_elem.name.clone(),
            TermKind::Element(root_elem),
            ResolvedProperties::default(),
        )
        .unwrap();
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();

    // Create an MSB-first / big-endian `UnparserEngine` targeting an empty sink.
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser = UnparserEngine::new(&schema, &mut writer);

    // Act: unparse an unqualified `{}root` element against the `{http://example.com}root` schema.
    let unqual_elem = dfdl_core::infoset::tree::InfosetElement::simple(
        dfdl_core::types::QName::local("root"),
        dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(String::from("ok"))),
    );
    // Wrap the unqualified element as the document root and attempt unparsing.
    let doc = dfdl_core::infoset::InfosetDocument::with_root(unqual_elem);
    let err = unparser.unparse_document(&doc).unwrap_err();
    // Assert: error reports both expected and received Clark-notation QNames.
    assert!(err
        .message
        .as_str()
        .contains("expected element start '{http://example.com}root'"));
    assert!(err.message.as_str().contains("received '{}root'"));
}

/// Verifies binary `xs:decimal` minimum bit-length validation, signedness policy, and virtual decimal scaling.
///
/// Covers three cases:
/// 1. Unsigned binary decimal (`decimalSigned="no"`) with `length=0` bits errors
///    (`minimum length is 1 bit(s)`).
/// 2. Signed binary decimal (`decimalSigned="yes"`) with `length=1` bit when
///    `disallow_signed_integer_length_1bit = true` errors (`minimum length is 2 bit(s)`).
/// 3. Unsigned `16`-bit binary decimal with `binaryDecimalVirtualPoint = 2` scales
///    `"12.34"` by `10^2` to `1234` (`[0x04, 0xD2]`).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary number bit-length bounds and `binaryDecimalVirtualPoint`
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — Binary decimal signedness (`decimalSigned`)
#[test]
fn test_unparse_binary_decimal_signedness_and_bounds() {
    // Case 1: Unsigned binary decimal requires at least 1 bit (`length=0` fails).
    let props_u = ResolvedProperties {
        representation: Representation::Binary,
        binary_number_rep: dfdl_sir::types::BinaryNumberRep::Binary,
        decimal_signed: false,
        length: Some(0),
        length_units: dfdl_sir::types::LengthUnits::Bits,
        ..ResolvedProperties::default()
    };
    // Compile unsigned decimal schema (`disallow_1bit_signed = false`) and attempt to unparse `"1"`.
    let (sch_u, rid_u) =
        super::build_test_term_schema(props_u, dfdl_core::infoset::DfdlSimpleType::Decimal, false);
    let mut writer1 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser1 = UnparserEngine::new(&sch_u, &mut writer1);
    // Act: try writing `"1"` into a 0-bit unsigned binary decimal field.
    let err1 = unparser1
        .unparse_simple_value_for_term(
            sch_u.semantic_term(rid_u).unwrap(),
            &DfdlValue::Decimal(String::from("1")),
            None,
        )
        .unwrap_err();
    // Assert: minimum 1-bit unsigned length error is raised.
    assert!(err1
        .message
        .as_str()
        .contains("unsigned binary number: minimum length is 1 bit(s), but 0 out of range"));

    // Case 2: Signed binary decimal rejects 1-bit width when 1-bit signed integers are disallowed.
    let props_s = ResolvedProperties {
        representation: Representation::Binary,
        binary_number_rep: dfdl_sir::types::BinaryNumberRep::Binary,
        decimal_signed: true,
        length: Some(1),
        length_units: dfdl_sir::types::LengthUnits::Bits,
        ..ResolvedProperties::default()
    };
    // Compile with `disallow_1bit_signed = true` (`Int` placeholder, unparsed as `Decimal`).
    let (schema_disallow, d_id) =
        super::build_test_term_schema(props_s, dfdl_core::infoset::DfdlSimpleType::Int, true);
    let mut writer2 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser2 = UnparserEngine::new(&schema_disallow, &mut writer2);
    // Act: try writing `"1"` into a 1-bit signed binary decimal field.
    let err2 = unparser2
        .unparse_simple_value_for_term(
            schema_disallow.semantic_term(d_id).unwrap(),
            &DfdlValue::Decimal(String::from("1")),
            None,
        )
        .unwrap_err();
    // Assert: minimum 2-bit signed length error is raised when 1-bit signed numbers are prohibited.
    assert!(err2
        .message
        .as_str()
        .contains("signed binary number: minimum length is 2 bit(s), but 1 out of range"));

    // Case 3: Virtual decimal point `+2` shifts `"12.34"` right by 2 digits to integer `1234`.
    let props_scale = ResolvedProperties {
        representation: Representation::Binary,
        binary_number_rep: dfdl_sir::types::BinaryNumberRep::Binary,
        decimal_signed: false,
        length: Some(16),
        length_units: dfdl_sir::types::LengthUnits::Bits,
        binary_decimal_virtual_point: 2,
        ..ResolvedProperties::default()
    };
    // Compile 16-bit unsigned decimal schema and unparse `"12.34"`.
    let (sch_sc, rid_sc) = super::build_test_term_schema(
        props_scale,
        dfdl_core::infoset::DfdlSimpleType::Decimal,
        false,
    );
    let mut writer3 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser3 = UnparserEngine::new(&sch_sc, &mut writer3);
    // Act: unparse `"12.34"` (scaled to `1234 = 0x04D2`) and flush the 16-bit writer.
    unparser3
        .unparse_simple_value_for_term(
            sch_sc.semantic_term(rid_sc).unwrap(),
            &DfdlValue::Decimal(String::from("12.34")),
            None,
        )
        .unwrap();
    writer3.flush().unwrap();
    // Assert: big-endian 16-bit output matches `[0x04, 0xD2]`.
    assert_eq!(writer3.into_sink().into_vec().as_slice(), &[0x04, 0xD2]);
}

/// Verifies Clark-notation diagnostics when trailing unexpected child elements appear after a sequence.
///
/// Defines `{http://example.com}root` containing a single-member sequence of
/// `{http://example.com}expected_child`, then unparses an infoset with `expected_child`
/// followed by an extra unqualified `{}extra` child. Confirms the engine expects
/// element end for `'{http://example.com}root'` and reports `'{}extra'`.
///
/// # Normative References
///
/// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) — Element QName and namespace matching
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) — Sequence group termination during unparsing
#[test]
fn test_unparser_unexpected_child_element_clark_notation() {
    // Local imports for infoset nodes and sequence IR construction.
    use dfdl_core::infoset::state::ElementState;
    use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
    use dfdl_hir::ir::CompiledSequence;

    // Arrange: schema with `{http://example.com}root` -> sequence -> `{http://example.com}expected_child` (4 chars).
    let mut builder = SchemaBuilder::new();
    let child_elem = dfdl_hir::ir::CompiledElement {
        // Namespaced child element `{http://example.com}expected_child`.
        name: dfdl_core::types::QName::with_namespace("http://example.com", "expected_child", None),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
        // Required single occurrence.
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Explicit 4-character text framing matching `"data"`.
    let child_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: dfdl_sir::types::LengthUnits::Characters,
        ..Default::default()
    };
    // Register the namespaced child element with its explicit 4-character properties.
    let child_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::with_namespace("http://example.com", "expected_child", None),
            TermKind::Element(child_elem),
            child_props,
        )
        .unwrap();

    // Wrap `expected_child` in a 1-member sequence.
    let seq_id = builder
        .add_term(
            dfdl_core::types::QName::local("sequence"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![child_id],
            }),
        )
        .unwrap();

    // Define complex root `{http://example.com}root` whose content is `seq_id`.
    let root_elem = dfdl_hir::ir::CompiledElement {
        // Root element QName `{http://example.com}root`.
        name: dfdl_core::types::QName::with_namespace("http://example.com", "root", None),
        // Complex content model pointing to `seq_id`.
        type_ir: dfdl_hir::ir::CompiledType::Complex(seq_id),
        // Required single occurrence, non-nillable.
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Register `{http://example.com}root`, mark as root, and compile semantic schema.
    let root_id = builder
        .add_term(
            dfdl_core::types::QName::with_namespace("http://example.com", "root", None),
            TermKind::Element(root_elem),
        )
        .unwrap();
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();

    // Build infoset containing the valid `expected_child` followed by an extra `{}extra` child.
    let mut root_infoset = InfosetElement::complex(dfdl_core::types::QName::with_namespace(
        "http://example.com",
        "root",
        None,
    ));
    // First child matches `{http://example.com}expected_child` cleanly.
    let expected_child = InfosetElement::simple(
        dfdl_core::types::QName::with_namespace("http://example.com", "expected_child", None),
        ElementState::Value(DfdlValue::String(alloc::string::String::from("data"))),
    );
    // Second child `{}extra` is unexpected after the 1-member sequence completes.
    let unexpected_child = InfosetElement::simple(
        dfdl_core::types::QName::local("extra"),
        ElementState::Value(DfdlValue::String(alloc::string::String::from("boom"))),
    );
    // Append both children in order and wrap in an `InfosetDocument`.
    root_infoset
        .children
        .push(InfosetNode::Element(expected_child));
    root_infoset
        .children
        .push(InfosetNode::Element(unexpected_child));
    let doc = InfosetDocument::with_root(root_infoset);

    // Initialize MSB-first / big-endian writer and unparser engine.
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser = UnparserEngine::new(&schema, &mut writer);

    // Act: unparse document; sequence finishes after `expected_child` and sees `{}extra`.
    let err = unparser.unparse_document(&doc).unwrap_err();
    let err_msg = err.message.as_str();
    // Assert: error reports both expected end of `{http://example.com}root` and received `{}extra`.
    assert!(
        err_msg.contains("expected element end for '{http://example.com}root'"),
        "msg: {}",
        err_msg
    );
    assert!(
        err_msg.contains("received element start '{}extra'"),
        "msg: {}",
        err_msg
    );
}

/// Verifies `InfosetArena` -> `InfosetArenaSource` -> `UnparserEngine::unparse_from_source`
/// matches `unparse_document` byte-for-byte.
#[test]
fn test_unparse_from_arena_source_matches_unparse_document() {
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_core::types::QName;
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};

    let mut sb = SchemaBuilder::new();
    let a = sb
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                name: QName::local("a"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                byte_order: ByteOrder::BigEndian,
                ..Default::default()
            },
        )
        .unwrap();
    let b = sb
        .add_term_with_props(
            QName::local("b"),
            TermKind::Element(CompiledElement {
                name: QName::local("b"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                byte_order: ByteOrder::BigEndian,
                ..Default::default()
            },
        )
        .unwrap();
    let seq = sb
        .add_term(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![a, b],
            }),
        )
        .unwrap();
    let root = sb
        .add_term(
            QName::local("pkt"),
            TermKind::Element(CompiledElement {
                name: QName::local("pkt"),
                type_ir: CompiledType::Complex(seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb.set_root(root);
    let schema = sb.build_semantic().unwrap();

    let mut root_elem = InfosetElement::complex(QName::local("pkt"));
    root_elem
        .children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::Value(DfdlValue::UnsignedShort(0x1234)),
        )));
    root_elem
        .children
        .push(InfosetNode::Element(InfosetElement::simple(
            QName::local("b"),
            ElementState::Value(DfdlValue::UnsignedInt(0xDEADBEEF)),
        )));
    let doc = InfosetDocument::with_root(root_elem);
    let arena = dfdl_core::infoset::InfosetArena::from_document(&doc).unwrap();
    let mut src = dfdl_core::infoset::InfosetArenaSource::from_arena(&arena);

    let mut w_doc = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&schema, &mut w_doc)
        .unparse_document(&doc)
        .unwrap();

    let mut w_src = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&schema, &mut w_src)
        .unparse_from_source(&mut src)
        .unwrap();

    let bytes = w_src.into_sink().into_vec();
    assert_eq!(bytes, w_doc.into_sink().into_vec());
    assert_eq!(bytes.as_slice(), &[0x12, 0x34, 0xDE, 0xAD, 0xBE, 0xEF]);
}
