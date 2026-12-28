#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

//! Framing, representation, layer, and simple-type unparser unit tests.
//!
//! # Architecture Role
//!
//! This module sits under `kernel::unparser::tests::framing_and_types` and exercises
//! core serialization behaviors of `UnparserEngine`, `BitWriter`, `decode_unparse_delimiter`,
//! `fill_byte_value`, `write_fill_padding`, and `unparse_binary_bytes_len` against
//! synthetically constructed `SchemaBuilder` / `CompiledSchema` graphs.
//!
//! # Coverage & Key Invariants
//!
//! - **Escape schemes & delimiters**: Validates `EscapeKind::EscapeCharacter` and
//!   `EscapeKind::EscapeBlock` escaping against active delimiters, DFDL string literal
//!   entity substitution (`%NL;`, `%CR;`, `%LF;`, `%WSP*;`, `%#x..;`, `%%`, `%,`), and
//!   zero-allocation `Cow::Borrowed` fast paths for literal delimiter strings.
//! - **Framing, alignment & bit/byte order**: Enforces byte-boundary preconditions for
//!   `BitOrder` switches (`LeastSignificantBitFirst` vs. `MostSignificantBitFirst`),
//!   power-of-two byte alignment validation, non-power-of-two bit alignment support,
//!   `leadingSkip` bit/byte advancement, `fillByte` character encoding and sub-byte
//!   padding, and end-of-document zero-padding via `BitWriter::flush`.
//! - **Hidden groups & occurrence tracking**: Verifies that `is_hidden` terms with
//!   `outputValueCalc` synthesize values without consuming sibling infoset elements,
//!   and that scalar children inheriting `OccursCountKind::Parsed` preserve the enclosing
//!   array's `dfdl:occursIndex()` value.
//! - **Simple types & numeric/binary formats**: Tests IEEE 754 `Float` / `Double` bit
//!   widths and endianness, `BinaryNumberRep::Bcd` sign restrictions, `Boolean`
//!   independence from inherited `Ibm4690Packed`, wide 128-bit `Decimal` two's-complement
//!   encoding, `BinarySeconds` epoch calendar unparsing, signed 8-bit integer bounds,
//!   and `xs:hexBinary` facet validation and explicit/delimited fill padding.
//! - **DFDL layers & engine error boundaries**: Exercises `twoByteSwap` whole-word
//!   enforcement, `stlBombOutLayer` (`PE` / `RSDE`), `boundaryMark`, `gzip`, and
//!   `base64_mime` layers, missing root/child `NodeId` graph errors, and `minOccurs` /
//!   `maxOccurs` enforcement.
//!
//! # Schema Construction Helpers Used
//!
//! Tests in this module assemble schemas using three complementary patterns:
//! - `SchemaBuilder::build_semantic()` for full HIR-to-semantic lowering and property
//!   validation (including Table 14 alignments and encoding compatibility checks).
//! - `SchemaBuilder::build()` when inspecting raw HIR `ResolvedProperties` before
//!   semantic lowering.
//! - `wrap_term_root` and `CompiledSchema::new_for_test` +
//!   `SemanticLowerer::lower_for_test` when testing sequence framing or synthetic
//!   missing-`NodeId` lookup paths.
//!
//! # Test Inventory
//!
//! - `test_escape_scheme_unparsing`: `EscapeCharacter` vs. `EscapeBlock` delimiter escaping.
//! - `test_unparse_lsbf_little_endian_float`: 32-bit LSBF/LittleEndian IEEE 754 float.
//! - `test_hidden_group_unparse_preserves_infoset_elements`: hidden `outputValueCalc` cursor safety.
//! - `test_decode_unparse_delimiter_all_entities`: `%NL;`, control, `%WSP*;`, and `%#...;` entities.
//! - `test_resolve_delimiter_string_cow_zero_allocation`: zero-copy `Cow::Borrowed` fast path.
//! - `test_fill_byte_value_and_padding_logic`: `fill_byte_value` and MSBF/LSBF bit padding.
//! - `test_unparse_bcd_and_ibm4690_error_branches`: BCD sign check and Boolean `Ibm4690Packed` isolation.
//! - `test_unparse_hex_binary_facet_validation_errors`: odd-length and invalid hex digit errors.
//! - `test_unparse_document_empty_and_mismatch_errors`: empty/mismatched root, external vars, warnings.
//! - `test_unparser_framing_and_occurrence_errors`: bitOrder, min/maxOccurs, leadingSkip, missing NodeId, `twoByteSwap`.
//! - `test_unparser_layers_extended`: `stlBombOutLayer`, `boundaryMark`, `gzip`, `base64_mime`, `twoByteSwap`.
//! - `test_write_fill_padding_low_bits_msbf_and_lsbf`: sub-byte `fill_byte` bit slicing.
//! - `test_wide_decimal_and_binary_calendar_unparse`: 128-bit decimals and `BinarySeconds` epoch dates.
//! - `test_scalar_child_preserves_enclosing_array_occurs_index`: `dfdl:occursIndex()` preservation.
//! - `test_p2_binary_float_double_invalid_width_unparse_sde`: non-IEEE-754 float/double width SDEs.
//! - `test_wave_pu1_unparse_msbf_fill_endian_signed_bounds_and_validation`: Table 14, EOF flush, bounds, hexBinary, fillByte.
//!
//! # Key Error Categories Tested
//!
//! - **Schema Definition Errors (SDE)**: Missing `fillByte`, non-power-of-2 byte
//!   alignment, bit-unaligned text encoding, LSBF + `bigEndian`, invalid `float`/`double`
//!   explicit bit widths, undeclared external variables, and `stlBombOutLayer` (`RSDE`).
//! - **Unparse / Processing Errors**: Negative `bcd` integers, odd/non-hex `xs:hexBinary`
//!   strings, missing or mismatched root elements, `minOccurs`/`maxOccurs` violations,
//!   mid-byte `bitOrder` changes, odd-byte `twoByteSwap` whole-word failures, signed
//!   8-bit overflow (`128`), and `stlBombOutLayer` (`PE`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — String literal entities
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment, skip, and fill bytes
//! - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) — Byte order and bit order
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Escape schemes
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Binary numeric representations
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) — Binary calendar representations
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) — Hidden groups
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Array occurrence bounds
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — Layer transform extensions

use super::*;
use alloc::vec;
use dfdl_core::infoset::DfdlSimpleType;
use dfdl_hir::ir::CompiledSchema;

/// Verifies escape scheme unparsing for both `EscapeKind::EscapeCharacter` and
/// `EscapeKind::EscapeBlock` modes when active delimiters are in scope.
///
/// # Test Setup
///
/// Constructs a minimal single-element `xs:string` schema, initializes an
/// `UnparserEngine`, and pushes `","` into `active_delimiters` so delimiter-sensitive
/// escaping is triggered on `apply_escape_scheme`.
///
/// # Assertions
///
/// - **EscapeCharacter** (`escapeCharacter = "/"`, `escapeEscapeCharacter = "/"`):
///   - `"plain"` passes through unchanged.
///   - `"a,b"` escapes the active comma delimiter to `"a/,b"`.
///   - `"a/b"` escapes the literal escape character to `"a//b"`.
///   - `"a/,b"` escapes both the escape character and the comma to `"a///,b"`.
/// - **EscapeBlock** (`escapeBlockStart = "'"`, `escapeBlockEnd = "'"`,
///   `escapeEscapeCharacter = "#"` with `GenerateEscapeBlock::WhenNeeded`):
///   - `"plain"` omits enclosing block quotes.
///   - `"a,b"` wraps the value in single quotes (`"'a,b'"`) due to the comma delimiter.
///   - `"a'b"` and `"'a'b"` wrap in block quotes and escape inner end-block quotes
///     using `#` (`"'a#'b'"`, `"'#'a#'b'"`).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Escape scheme properties and unparsing rules
///
/// # Edge Cases & Implementation Notes
///
/// - `escape_escape_character` is exercised in both modes to confirm self-escaping
///   (`"/"` -> `"//"`) and block-end escaping (`"'"` -> `"#'"`).
/// - `extra_escaped_characters` is left empty so only delimiters in
///   `active_delimiters` and escape-scheme tokens trigger escaping.
/// - Direct `apply_escape_scheme` calls bypass full framing and test the pure
///   string-escaping state machine with `active_delimiters` pre-populated.
#[test]
fn test_escape_scheme_unparsing() {
    use dfdl_sir::common::CompiledEscapeScheme;
    use dfdl_sir::types::{EscapeKind, GenerateEscapeBlock};

    // Arrange: build a single-element string schema and seed active delimiter ",".
    let mut builder = SchemaBuilder::new();
    // Define a minimal mandatory scalar xs:string root element (`minOccurs=1`, `maxOccurs=1`).
    let root_elem = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("root"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Register the root element in the HIR builder and lower to semantic schema IR.
    let root_id = builder
        .add_term(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(root_elem),
        )
        .unwrap();
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();
    // Initialize an MSBF big-endian BitWriter backed by an in-memory VecByteSink.
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser = UnparserEngine::new(&schema, &mut writer);
    // Push an active delimiter entry representing ",".
    unparser
        .active_delimiters
        .push(crate::ActiveDelimiter::Resolved {
            text: alloc::string::String::from(","),
            ignore_case: false,
            is_dynamic: false,
        });

    // Act & Assert 1: EscapeCharacter scheme with '/' as both escapeCharacter and escapeEscapeCharacter.
    // In this mode, '/' escapes delimiters and also escapes literal '/' occurrences.
    let char_scheme = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeCharacter,
        escape_character: Some(alloc::string::String::from("/")),
        escape_escape_character: Some(alloc::string::String::from("/")),
        escape_block_start: None,
        escape_block_end: None,
        extra_escaped_characters: alloc::vec![],
        generate_escape_block: GenerateEscapeBlock::WhenNeeded,
        ..Default::default()
    };

    // Plain text requires no escaping; delimiter and escape characters must each be prefixed by '/'.
    assert_eq!(
        unparser
            .apply_escape_scheme_with_delims("plain", &char_scheme, true, None)
            .unwrap(),
        "plain"
    );
    // Comma is an active delimiter in scope, so it becomes "/,".
    assert_eq!(
        unparser
            .apply_escape_scheme_with_delims("a,b", &char_scheme, true, None)
            .unwrap(),
        "a/,b"
    );
    // Literal escapeCharacter '/' must be escaped by escapeEscapeCharacter '/' -> "//".
    assert_eq!(
        unparser
            .apply_escape_scheme_with_delims("a/b", &char_scheme, true, None)
            .unwrap(),
        "a//b"
    );
    // Both '/' and ',' are escaped independently -> "a///,b".
    assert_eq!(
        unparser
            .apply_escape_scheme_with_delims("a/,b", &char_scheme, true, None)
            .unwrap(),
        "a///,b"
    );

    // Act & Assert 2: EscapeBlock scheme with '\'' block delimiters and '#' as escapeEscapeCharacter.
    // `WhenNeeded` wraps the value in start/end block quotes only when a delimiter or blockEnd appears.
    let block_scheme = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeBlock,
        escape_character: None,
        escape_escape_character: Some(alloc::string::String::from("#")),
        escape_block_start: Some(alloc::string::String::from("'")),
        escape_block_end: Some(alloc::string::String::from("'")),
        extra_escaped_characters: alloc::vec![],
        generate_escape_block: GenerateEscapeBlock::WhenNeeded,
        ..Default::default()
    };

    // Unescaped plain data does not trigger block quoting under WhenNeeded.
    assert_eq!(
        unparser
            .apply_escape_scheme_with_delims("plain", &block_scheme, true, None)
            .unwrap(),
        "plain"
    );
    // Presence of active delimiter ',' triggers wrapping with '\'' ... '\'' without altering ','.
    assert_eq!(
        unparser
            .apply_escape_scheme_with_delims("a,b", &block_scheme, true, None)
            .unwrap(),
        "'a,b'"
    );
    // Embedded block-end '\'' triggers block quoting and is escaped with '#' -> "'a#'b'".
    assert_eq!(
        unparser
            .apply_escape_scheme_with_delims("a'b", &block_scheme, true, None)
            .unwrap(),
        "'a#'b'"
    );
    // Leading and interior block-end quotes inside the payload are both escaped by '#'.
    assert_eq!(
        unparser
            .apply_escape_scheme_with_delims("'a'b", &block_scheme, true, None)
            .unwrap(),
        "'#'a#'b'"
    );
}

/// Verifies IEEE 754 single-precision (`xs:float`) binary unparsing under
/// `ByteOrder::LittleEndian` and `BitOrder::LeastSignificantBitFirst`.
///
/// # Preconditions
///
/// - Element `f` has `Simple(DfdlSimpleType::Float)`, `Representation::Binary`, and
///   `LengthKind::Implicit` (32 bits / 4 bytes).
/// - Both the schema properties and the `BitWriter` are configured for LSBF and
///   little-endian byte order so no bit/byte order transition error occurs.
///
/// # Assertions
///
/// Confirms that `1.25_f32` (IEEE 754 bit pattern `0x3FA0_0000`) serializes in
/// little-endian byte order as `[0x00, 0x00, 0xA0, 0x3F]`.
///
/// # Bit/Byte Layout
///
/// `1.25_f32` = `0x3FA0_0000` (sign `0`, biased exponent `0x7F`, fraction `0x200000`).
/// Under `ByteOrder::LittleEndian`, bytes are reversed into `[0x00, 0x00, 0xA0, 0x3F]`
/// while `BitOrder::LeastSignificantBitFirst` writes each byte with LSB-first bit
/// significance on byte-aligned boundaries.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) — Byte order and bit order
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary float representation
#[test]
fn test_unparse_lsbf_little_endian_float() {
    // Arrange: build a binary xs:float root element with LSBF + LittleEndian properties.
    let mut builder = SchemaBuilder::new();
    // Implicit-length binary xs:float occupies 32 bits (4 bytes).
    let elem = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("f"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Float),
        // Required single element occurrence.
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Explicit LSBF + LittleEndian avoids byte-order/bit-order mismatch SDE.
    let props = ResolvedProperties {
        byte_order: ByteOrder::LittleEndian,
        bit_order: BitOrder::LeastSignificantBitFirst,
        representation: dfdl_sir::types::Representation::Binary,
        length_kind: dfdl_sir::types::LengthKind::Implicit,
        ..Default::default()
    };
    // Attach properties to `f` and lower to semantic schema graph.
    let root_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("f"),
            TermKind::Element(elem),
            props,
        )
        .unwrap();
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();

    // Initialize BitWriter matching the schema's LSBF and LittleEndian framing.
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::LeastSignificantBitFirst,
        ByteOrder::LittleEndian,
    );
    let mut unparser = UnparserEngine::new(&schema, &mut writer);

    // Act: unparse 1.25f32 (IEEE 754 bits 0x3fa00000 => LE bytes [0x00, 0x00, 0xa0, 0x3f]) and flush.
    let elem_info = InfosetElement::simple(
        dfdl_core::types::QName::local("f"),
        ElementState::Value(DfdlValue::Float(1.25)),
    );
    unparser
        .unparse_element(root_id, InfosetNodeRef::Tree(&elem_info))
        .unwrap();
    // Flush ensures any buffered byte state is committed to the VecByteSink.
    writer.flush().unwrap();

    // Assert: exact 4-byte little-endian IEEE 754 float output.
    assert_eq!(
        writer.into_sink().into_vec(),
        alloc::vec![0x00, 0x00, 0xa0, 0x3f]
    );
}

/// Verifies that unparsing a hidden element (`is_hidden = true`) with
/// `outputValueCalc` synthesizes its output without consuming the following
/// non-hidden sibling's infoset element, even when both share the same QName `a`.
///
/// # Test Setup
///
/// Builds a sequence under `root` containing two `xs:int` elements both named `a`:
/// 1. A hidden element with `output_value_calc_prop = Some("1")`.
/// 2. A regular (non-hidden) element.
///
/// The input infoset contains only a single child `<a>10</a>`.
///
/// # Invariants Verified
///
/// - Hidden terms do not advance the parent infoset child cursor during unparsing.
/// - `output_value_calc_prop` evaluates `"1"` directly into the output stream even
///   though no corresponding node exists in `root_info.children`.
///
/// # Assertions
///
/// Unparsing `root` produces `"110"` in text representation: `"1"` synthesized by
/// the hidden element followed by `"10"` consumed from the infoset child.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) — Hidden groups
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:outputValueCalc`
#[test]
fn test_hidden_group_unparse_preserves_infoset_elements() {
    let mut builder = SchemaBuilder::new();
    // Arrange 1: hidden <a> element with OVC "1" (does not appear in the infoset).
    let hidden_props = ResolvedProperties {
        is_hidden: true,
        // OVC supplies the constant integer 1 when unparsing the hidden element.
        output_value_calc_prop: Some("1".into()),
        ..Default::default()
    };
    // Hidden element declaration uses xs:int with default text representation.
    let hidden_elem = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("a"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    let hidden_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("a"),
            TermKind::Element(hidden_elem),
            hidden_props,
        )
        .unwrap();

    // Arrange 2: regular <a> element sharing the same local name.
    // Uses default text representation so integer 10 serializes as ASCII "10".
    let regular_elem = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("a"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    let regular_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("a"),
            TermKind::Element(regular_elem),
            ResolvedProperties::default(),
        )
        .unwrap();

    // Arrange 3: wrap both members in a sequence and complex root element.
    // Order matters: hidden `a` precedes regular `a`, testing cursor preservation.
    let seq = dfdl_hir::ir::CompiledSequence {
        members: alloc::vec![hidden_id, regular_id],
    };
    let seq_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("seq"),
            TermKind::Sequence(seq),
            ResolvedProperties::default(),
        )
        .unwrap();

    // Complex root element referencing `seq_id`.
    let root_elem = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("root"),
        type_ir: dfdl_hir::ir::CompiledType::Complex(seq_id),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    let root_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(root_elem),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Set `root` as entry point and build the lowered semantic schema.
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();

    // Construct standard MSBF/BigEndian writer for UTF-8 text integer output.
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser = UnparserEngine::new(&schema, &mut writer);

    // Infoset has ONLY ONE child <a> with value 10 (corresponding to the regular element).
    let mut root_info = InfosetElement::complex(dfdl_core::types::QName::local("root"));
    root_info
        .children
        .push(InfosetNode::Element(InfosetElement::simple(
            dfdl_core::types::QName::local("a"),
            ElementState::Value(DfdlValue::Int(10)),
        )));

    // Act: unparse root; hidden <a> must synthesize "1" while leaving the single infoset <a> for regular_id.
    unparser
        .unparse_element(root_id, InfosetNodeRef::Tree(&root_info))
        .unwrap();
    // Flush writer before inspecting underlying bytes.
    writer.flush().unwrap();

    // Assert: concatenated UTF-8 text is "1" + "10" == "110".
    let bytes = writer.into_sink().into_vec();
    let text = core::str::from_utf8(&bytes).unwrap();
    assert_eq!(text, "110");
}

/// Verifies DFDL character entity substitution during unparsing in
/// `decode_unparse_delimiter`.
///
/// # Scenarios Covered
///
/// - Escaped literal percent and comma tokens (`%%`, `%,`).
/// - `%NL;` expansion using the caller-supplied `outputNewLine` string (`"\r\n"`).
/// - Fixed control entities: `%CR;`, `%LF;`, `%NEL;`, `%LS;`, `%FF;`, `%VT;`, `%SP;`,
///   `%HT;`, `%NUL;`, and `%ES;` (empty string).
/// - Whitespace class entities: `%WSP;` (single space), `%WSP+;` (single space), and
///   `%WSP*;` (empty string on unparse).
/// - Numeric character references in hex (`%#x41;`), raw byte (`%#r42;`), and decimal
///   (`%#d67;`, `%#68;`) forms.
/// - Pass-through preservation of unrecognized `%#INVALID;` sequences.
///
/// # Unparse Semantics
///
/// Unlike parsing (where `%WSP*;` and `%WSP+;` match arbitrary-length whitespace runs),
/// DFDL unparsing emits canonical minimal representations: `""` for `%WSP*;`, `" "`
/// for `%WSP;` / `%WSP+;`, `""` for `%ES;`, and the configured `outputNewLine` for `%NL;`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL String Literals and Entities
#[test]
fn test_decode_unparse_delimiter_all_entities() {
    // Escaped percent (`%%`); `%,` is not a valid DFDL entity per DFDL §6.3.1 so it stays literal.
    assert_eq!(decode_unparse_delimiter("%% %,", "\n"), "% %,");

    // `%NL;` expands to the configured `outputNewLine` (CRLF here).
    assert_eq!(
        decode_unparse_delimiter("header%NL;body", "\r\n"),
        "header\r\nbody"
    );

    // Standard single-character control entities plus `%ES;` (empty string).
    // Order: CR, LF, NEL (U+0085), LS (U+2028), FF, VT, SP, HT, NUL, ES.
    let input = "%CR;%LF;%NEL;%LS;%FF;%VT;%SP;%HT;%NUL;%ES;";
    let expected = "\r\n\u{0085}\u{2028}\x0C\x0B \t\0";
    assert_eq!(decode_unparse_delimiter(input, "\n"), expected);

    // Whitespace class entities: `%WSP;` and `%WSP+;` emit `" "`, whereas `%WSP*;` emits `""`.
    assert_eq!(decode_unparse_delimiter("%WSP;%WSP+;%WSP*;", "\n"), "  ");

    // Numeric character references: hex (`%#x41;`='A'), raw hex byte (`%#r42;`='B'), decimal (`%#68;`='D').
    // `%#d67;` is invalid per DFDL §6.3.1 so it remains literal.
    let char_refs = "%#x41;%#r42;%#d67;%#68;";
    assert_eq!(decode_unparse_delimiter(char_refs, "\n"), "AB%#d67;D");

    // Unrecognized `%#...;` forms remain intact as literal text.
    assert_eq!(decode_unparse_delimiter("%#INVALID;", "\n"), "%#INVALID;");
}

/// Verifies that resolving a constant, entity-free delimiter string returns
/// `Cow::Borrowed` without allocating a new `String`.
///
/// # Preconditions
///
/// - A `CompiledTerm` with `separator_prop = Some(",")` and no DFDL expressions or `%`
///   entities.
///
/// # Performance Invariant
///
/// Because most delimiters in fixed/CSV schemas are plain literals without `{...}`
/// expressions or `%` entities, `resolve_delimiter_string` avoids heap allocation by
/// borrowing the slice directly.
///
/// # Assertions
///
/// `UnparserEngine::resolve_delimiter_string` yields `Cow::Borrowed(",")`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — String literal entity syntax
#[test]
fn test_resolve_delimiter_string_cow_zero_allocation() {
    use alloc::borrow::Cow;
    // Arrange: build a minimal schema term carrying a plain comma separator.
    // Pass `false` for `is_nillable` and `DfdlSimpleType::String` via the shared test helper.
    let (schema, root_id) = crate::tests::build_test_term_schema(
        ResolvedProperties {
            separator_prop: Some(",".into()),
            ..Default::default()
        },
        dfdl_core::infoset::DfdlSimpleType::String,
        false,
    );
    // Set up an unparser over an empty sink; no bytes are written by delimiter resolution.
    let sink = VecByteSink::new();
    let mut writer = BitWriter::new(
        sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine = UnparserEngine::new(&schema, &mut writer);

    // Act: resolve the literal delimiter string against the semantic root term.
    let term = schema.semantic_term(root_id).unwrap();
    // Since "," contains neither `{...}` DFDL expressions nor `%` entities, no allocation is needed.
    let res = engine.resolve_delimiter_string(",", term).unwrap();

    // Assert: zero-copy `Cow::Borrowed` is returned with exact content ",".
    // Confirming `Cow::Borrowed` guarantees no heap `String` was allocated on the hot path.
    assert!(matches!(res, Cow::Borrowed(_)));
    assert_eq!(res.as_ref(), ",");
}

/// Verifies `fill_byte_value` validation and `write_fill_padding` bit-level emission
/// across zero-length, whole-byte, and sub-byte MSBF/LSBF boundaries.
///
/// # Bit-Level Padding Rules
///
/// When `write_fill_padding` emits `n` bits (`n < 8`) to close an alignment gap, it
/// extracts the low `n` bits of `fill_byte` (`fill_byte & ((1 << n) - 1)`), placing
/// them into the next `n` bits according to the active `BitOrder` (`MSBF` vs. `LSBF`).
///
/// # Assertions
///
/// - `fill_byte_value` returns an error when `fill_byte_defined` is `false`, and
///   returns `0xAA` when `fill_byte_defined` is `true`.
/// - `write_fill_padding` with `0` bits writes nothing.
/// - `write_fill_padding` with `16` bits writes two `0x5A` bytes.
/// - `write_fill_padding` with `3` bits extracts the low 3 bits of `fill_byte`:
///   - In `MostSignificantBitFirst`, `0b1000_0101 & 0b111 = 0b101` occupies the MSBF
///     high 3 bits (`0b1010_0000` after 5 trailing zero bits).
///   - In `LeastSignificantBitFirst`, `0b0000_0101 & 0b111 = 0b101` occupies the LSBF
///     low 3 bits (`0b0000_0101` after 5 trailing zero bits).
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — `dfdl:fillByte` alignment and padding
/// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) — Bit order semantics
#[test]
fn test_fill_byte_value_and_padding_logic() {
    // 1. Undefined fillByte must fail with a SchemaDefinition error when padding is requested.
    let props_undefined = ResolvedProperties {
        fill_byte_defined: false,
        ..Default::default()
    };
    // Calling `fill_byte_value` without a defined fillByte returns an error.
    assert!(fill_byte_value(&props_undefined).is_err());

    // 2. Defined fillByte yields the configured byte value verbatim.
    let props_defined = ResolvedProperties {
        fill_byte_defined: true,
        fill_byte: 0xAA,
        ..Default::default()
    };
    // Extraction returns `0xAA` directly without masking or re-encoding.
    assert_eq!(fill_byte_value(&props_defined).unwrap(), 0xAA);

    // 3. Zero-bit padding is a strict no-op on the bitstream.
    let mut writer1 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert!(write_fill_padding(&mut writer1, 0xFF, 0).is_ok());
    // Flushing after 0 bits leaves the underlying sink completely empty.
    writer1.flush().unwrap();
    assert!(writer1.into_sink().into_vec().is_empty());

    // 4. Full 2-byte (16-bit) padding repeats the fill byte twice.
    let mut writer2 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert!(write_fill_padding(&mut writer2, 0x5A, 16).is_ok());
    // Flush commits both repeated `0x5A` bytes to `VecByteSink`.
    writer2.flush().unwrap();
    assert_eq!(writer2.into_sink().into_vec(), alloc::vec![0x5A, 0x5A]);

    // 5. Sub-byte padding (3 bits) with MSBF: low 3 bits of 0b1000_0101 (= 0b101) fill MSBF top 3 bits => 0b1010_0000.
    let mut writer3 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert!(write_fill_padding(&mut writer3, 0b1000_0101, 3).is_ok());
    // Pad the remaining 5 bits to flush a complete byte.
    writer3.write_bits(0, 5).unwrap();
    // Verify MSBF placed `0b101` in bits 7..5 (MSB-side).
    writer3.flush().unwrap();
    assert_eq!(writer3.into_sink().into_vec(), alloc::vec![0b1010_0000]);

    // 6. Sub-byte padding (3 bits) with LSBF: low 3 bits (0x05 & 0b111 = 5) land in LSBF bits 0..3.
    let mut writer4 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::LeastSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert!(write_fill_padding(&mut writer4, 0b0000_0101, 3).is_ok());
    // Write 5 zero bits to complete the byte without changing bits 0..3.
    writer4.write_bits(0, 5).unwrap();
    // Verify LSBF placed `0b101` in bits 2..0 (LSB-side).
    writer4.flush().unwrap();
    assert_eq!(writer4.into_sink().into_vec(), alloc::vec![0b0000_0101]);
}

/// Verifies `BinaryNumberRep::Bcd` sign rejection on negative integers and
/// `xs:boolean` independence from inherited `BinaryNumberRep::Ibm4690Packed`.
///
/// # Rationale
///
/// - Unsigned `bcd` has no sign nibble, so negative values cannot be represented.
/// - `xs:boolean` is governed by `binaryBooleanTrueRep`/`binaryBooleanFalseRep` and
///   must ignore `binaryNumberRep` inherited from enclosing schema defaults.
///
/// # Assertions
///
/// - Unparsing `DfdlValue::Int(-42)` with `BinaryNumberRep::Bcd` returns an unparse
///   error mentioning `"bcd only positive, cannot be negative"`.
/// - Unparsing `DfdlValue::Boolean(true)` with `binary_boolean_true_rep = Value(1)`
///   ignores inherited `BinaryNumberRep::Ibm4690Packed` and emits 4 big-endian bytes
///   `[0, 0, 0, 1]`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Binary number representations (`bcd`, `ibm4690Packed`)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) — Binary boolean representation
#[test]
fn test_unparse_bcd_and_ibm4690_error_branches() {
    // Arrange 1: binary xs:int element configured with unsigned BCD representation.
    let mut builder = SchemaBuilder::new();
    // Define scalar `xs:int` element `val`.
    let elem = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("val"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Implicit binary length for xs:int is 32 bits; BCD enforces non-negative input values.
    let bcd_props = ResolvedProperties {
        representation: Representation::Binary,
        binary_number_rep: dfdl_sir::types::BinaryNumberRep::Bcd,
        length_kind: dfdl_sir::types::LengthKind::Implicit,
        ..Default::default()
    };
    // Register BCD element and compile semantic schema.
    let root_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("val"),
            TermKind::Element(elem),
            bcd_props,
        )
        .unwrap();
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();

    // Prepare MSBF BigEndian writer and unparser engine.
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser = UnparserEngine::new(&schema, &mut writer);

    // Act & Assert 1: BCD cannot encode negative values and must return an unparse error.
    let neg_info = InfosetElement::simple(
        dfdl_core::types::QName::local("val"),
        ElementState::Value(DfdlValue::Int(-42)),
    );
    let err = unparser
        .unparse_element(root_id, InfosetNodeRef::Tree(&neg_info))
        .unwrap_err();
    assert!(err
        .message
        .as_str()
        .contains("bcd only positive, cannot be negative"));

    // Arrange 2: Boolean ignores inherited binaryNumberRep="ibm4690Packed" and unparses as binary boolean.
    let mut builder2 = SchemaBuilder::new();
    // Define scalar `xs:boolean` element `ibm`.
    let elem2 = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("ibm"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Boolean),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Attach Ibm4690Packed on a Boolean element to simulate inherited format defaults.
    let mut ibm_props = ResolvedProperties {
        representation: Representation::Binary,
        binary_number_rep: dfdl_sir::types::BinaryNumberRep::Ibm4690Packed,
        length_kind: dfdl_sir::types::LengthKind::Implicit,
        ..Default::default()
    };
    // Set binaryBooleanTrueRep to 1 (default implicit boolean length is 32 bits / 4 bytes).
    ibm_props.boolean_mut().binary_boolean_true_rep = dfdl_sir::types::BinaryBooleanRep::Value(1);
    let root_id2 = builder2
        .add_term_with_props(
            dfdl_core::types::QName::local("ibm"),
            TermKind::Element(elem2),
            ibm_props,
        )
        .unwrap();
    // Compile semantic schema for boolean element.
    builder2.set_root(root_id2);
    let schema2 = builder2.build_semantic().unwrap();

    let mut writer2 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser2 = UnparserEngine::new(&schema2, &mut writer2);

    // Act & Assert 2: boolean true unparses to big-endian 32-bit integer 1.
    let bool_info = InfosetElement::simple(
        dfdl_core::types::QName::local("ibm"),
        ElementState::Value(DfdlValue::Boolean(true)),
    );
    assert!(unparser2
        .unparse_element(root_id2, InfosetNodeRef::Tree(&bool_info))
        .is_ok());
    // Flush writer and assert exact 4-byte big-endian `1`.
    writer2.flush().unwrap();
    assert_eq!(writer2.into_sink().into_vec(), [0, 0, 0, 1]);
}

/// Verifies `xs:hexBinary` lexical validation errors when unparsing string-valued
/// infoset payloads with odd character counts or non-hexadecimal digits.
///
/// # Assertions
///
/// - Odd-length string `"ABC"` fails with `"even number of characters required"`.
/// - Even-length string `"ABZZ"` with non-hex digits fails with `"invalid hex digits"`.
///
/// # Failure Modes
///
/// Ensures invalid hex strings supplied via `DfdlValue::String` (e.g., XML infoset
/// ingestion) are diagnosed before writing partial or corrupted bytes to `BitWriter`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Opaque / `xs:hexBinary` representation
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `xs:hexBinary` lexical space
#[test]
fn test_unparse_hex_binary_facet_validation_errors() {
    // Arrange: delimited text xs:hexBinary element.
    let mut builder = SchemaBuilder::new();
    // Define scalar `xs:hexBinary` element `hexElem`.
    let elem = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("hexElem"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::HexBinary),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Text representation with Delimited lengthKind relies on lexical hex validation.
    let props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: dfdl_sir::types::LengthKind::Delimited,
        ..Default::default()
    };
    // Compile schema with `hexElem` as root.
    let root_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("hexElem"),
            TermKind::Element(elem),
            props,
        )
        .unwrap();
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();

    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser = UnparserEngine::new(&schema, &mut writer);

    // Act & Assert 1: odd number of hex nibbles ("ABC") must be rejected.
    let odd_info = InfosetElement::simple(
        dfdl_core::types::QName::local("hexElem"),
        ElementState::Value(DfdlValue::String(alloc::string::String::from("ABC"))),
    );
    // Verify odd-length lexical input returns an error.
    let err_odd = unparser
        .unparse_element(root_id, InfosetNodeRef::Tree(&odd_info))
        .unwrap_err();
    assert!(err_odd
        .message
        .as_str()
        .contains("even number of characters required"));

    // Act & Assert 2: non-hex characters ('Z') in "ABZZ" must be rejected.
    let invalid_info = InfosetElement::simple(
        dfdl_core::types::QName::local("hexElem"),
        ElementState::Value(DfdlValue::String(alloc::string::String::from("ABZZ"))),
    );
    // Verify invalid hex character 'Z' returns an error.
    let err_inv = unparser
        .unparse_element(root_id, InfosetNodeRef::Tree(&invalid_info))
        .unwrap_err();
    assert!(err_inv.message.as_str().contains("invalid hex digits"));
}

/// Verifies document-level unparse error handling for missing root elements and
/// root QName mismatches, plus external variable assignment and warning escalation.
///
/// # Assertions
///
/// - `InfosetDocument` with `root: None` fails with
///   `"Cannot unparse an empty InfosetDocument with no root element"`.
/// - `InfosetDocument` rooted at `actualRoot` when schema expects `expectedRoot` fails
///   with `"expected element start '{}expectedRoot', received '{}actualRoot'"`.
/// - `set_external_variable` succeeds for declared `"var1"` and returns
///   `DFDLErrorKind::SchemaDefinition` for undeclared `"undeclaredVar"`.
/// - `set_escalate_warnings(true)` toggles `variable_map().escalate_warnings`.
///
/// # Normative References
///
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) — Processing and Schema Definition Errors
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) — DFDL external variables
#[test]
fn test_unparse_document_empty_and_mismatch_errors() {
    // Arrange: schema with declared external variable `var1` and root element `expectedRoot`.
    let mut builder = SchemaBuilder::new();
    // Pre-declare `var1` as an external `xs:int` schema variable (Wave 5 defaults `external = false`).
    builder.define_variable_full(
        dfdl_core::types::QName::local("var1"),
        dfdl_core::infoset::DfdlSimpleType::Int,
        None,
        dfdl_core::expr::variables::VariableDirection::Both,
        true,
    );
    // Define expected root element `expectedRoot` (`xs:string`).
    let elem = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("expectedRoot"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    let root_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("expectedRoot"),
            TermKind::Element(elem),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Compile schema with `expectedRoot` at the root.
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();

    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser = UnparserEngine::new(&schema, &mut writer);

    // Act & Assert 1: empty document with `root: None` fails cleanly.
    let empty_doc = InfosetDocument {
        root: None,
        total_nodes: 0,
    };
    let err_empty = unparser.unparse_document(&empty_doc).unwrap_err();
    assert!(err_empty
        .message
        .as_str()
        .contains("Cannot unparse an empty InfosetDocument with no root element"));

    // Act & Assert 2: root element QName mismatch (`actualRoot` vs `expectedRoot`).
    let wrong_root = InfosetElement::simple(
        dfdl_core::types::QName::local("actualRoot"),
        ElementState::Value(DfdlValue::String(alloc::string::String::from("val"))),
    );
    // Wrap mismatched root element into an `InfosetDocument`.
    let mismatched_doc = InfosetDocument::with_root(wrong_root);
    let err_mismatch = unparser.unparse_document(&mismatched_doc).unwrap_err();
    assert!(err_mismatch
        .message
        .as_str()
        .contains("expected element start '{}expectedRoot', received '{}actualRoot'"));

    // Act & Assert 3: external variable assignment succeeds for declared `var1`, SDE for undeclared, and warning escalation toggles.
    assert!(unparser.set_external_variable("var1", "100").is_ok());
    // Setting an undeclared variable must surface as SchemaDefinition error rather than silent ignore.
    assert_eq!(
        unparser
            .set_external_variable("undeclaredVar", "1")
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Enabling warning escalation propagates directly into the engine's VariableMap state.
    unparser.set_escalate_warnings(true);
    assert!(unparser.variable_map().unwrap().escalate_warnings);
}

/// Verifies unparser framing `leadingSkip`, `bitOrder` byte-boundary enforcement,
/// `minOccurs`/`maxOccurs` bounds checks, missing schema graph `NodeId` errors,
/// and `twoByteSwap` layer whole-word validation.
///
/// # Scenarios Covered
///
/// 1. Changing `bitOrder` to `LeastSignificantBitFirst` on a 3-bit-aligned writer fails
///    with `"Can only change bitOrder on a byte boundary"`.
/// 2. Array occurrences below `minOccurs` (1 `<` 2) or above `maxOccurs` (4 `>` 3) fail
///    both via `unparse_document` and direct `unparse_term`.
/// 3. Non-element sequence `leading_skip = 1` with `AlignmentUnits::Bytes` succeeds.
/// 4. Non-element sequence `bitOrder` switch on a 2-bit-aligned writer fails.
/// 5. Missing root `NodeId(999999)` in `unparse_document` fails with missing graph node error.
/// 6. Missing child `NodeId(888888)` in `unparse_term` fails with missing graph node error.
/// 7. Non-element sequence `leading_skip = 3` with `AlignmentUnits::Bits` advances the
///    bit writer position to bit offset `3`.
/// 8. `twoByteSwap` layer with `requireLengthInWholeWords = "yes"` rejects an odd
///    1-byte child payload.
///
/// # Implementation Notes
///
/// - Initializes `dfdl_layers::init()` upfront so the `twoByteSwap` layer factory is
///   registered in the global layer registry before case 8 executes.
/// - Tests both `unparse_document` (root-driven traversal) and `unparse_term` (direct
///   term-level dispatch) to verify occurrence and graph-lookup guards in both entrypoints.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — `dfdl:leadingSkip` and `dfdl:alignmentUnits`
/// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) — `dfdl:bitOrder` byte-boundary constraint
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — `minOccurs` / `maxOccurs` bounds
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — `twoByteSwap` layer transform
#[test]
fn test_unparser_framing_and_occurrence_errors() {
    // Register built-in and test DFDL layer transforms before invoking layer tests.
    dfdl_layers::init();
    // 1. BitOrder change on non-byte boundary error: writer starts at bit offset 3.
    let mut builder_bo = SchemaBuilder::new();
    // Define a 1-byte binary element whose properties force a switch to LSBF.
    let elem_bo = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("root_bo"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Byte),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Use 1-bit alignment so alignment padding does not mask the mid-byte bitOrder switch.
    let props_lsbf = ResolvedProperties {
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: dfdl_sir::types::AlignmentUnits::Bits,
        bit_order: BitOrder::LeastSignificantBitFirst,
        ..Default::default()
    };
    // Register root element `root_bo` and lower schema.
    let root_bo_id = builder_bo
        .add_term_with_props(
            dfdl_core::types::QName::local("root_bo"),
            TermKind::Element(elem_bo),
            props_lsbf,
        )
        .unwrap();
    // Mark `root_bo` as root and compile semantic IR.
    builder_bo.set_root(root_bo_id);
    let schema_bo = builder_bo.build_semantic().unwrap();

    // Start the writer in MSBF and advance by 3 bits to land on a non-byte-aligned bit offset.
    let mut writer_bo = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Write 3 unaligned bits so `writer_bo` is NOT on an 8-bit byte boundary.
    writer_bo.write_bits(0b101, 3).unwrap();
    let mut unparser_bo = UnparserEngine::new(&schema_bo, &mut writer_bo);
    // Construct infoset carrying a dummy 1-byte integer value.
    let elem_info = InfosetElement::simple(
        dfdl_core::types::QName::local("root_bo"),
        ElementState::Value(DfdlValue::Byte(1)),
    );
    let doc_bo = InfosetDocument::with_root(elem_info);
    // Attempt to unparse the LSBF root at bit offset 3.
    let res_bo = unparser_bo.unparse_document(&doc_bo);
    // Assert: switching from MSBF to LSBF mid-byte is illegal per DFDL §12.1.3.
    assert!(res_bo.is_err());
    assert!(res_bo
        .unwrap_err()
        .message
        .as_str()
        .contains("Can only change bitOrder on a byte boundary"));

    // 2. Element occurrences below minOccurs (2) and above maxOccurs (3).
    let mut builder_occ = SchemaBuilder::new();
    // Child array element bounded to [2..3] occurrences.
    let child_elem = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("item"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
        min_occurs: 2,
        max_occurs: Some(3),
        is_nillable: false,
        default_value: None,
    };
    // Register `item` with default properties.
    let child_id = builder_occ
        .add_term_with_props(
            dfdl_core::types::QName::local("item"),
            TermKind::Element(child_elem),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Wrap the array item in a sequence and enclosing complex `container` root.
    let seq = dfdl_hir::ir::CompiledSequence {
        members: alloc::vec![child_id],
    };
    let seq_id = builder_occ
        .add_term_with_props(
            dfdl_core::types::QName::local("seq"),
            TermKind::Sequence(seq),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Complex parent element `container` owns sequence `seq_id`.
    let parent_elem = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("container"),
        type_ir: dfdl_hir::ir::CompiledType::Complex(seq_id),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    let parent_id = builder_occ
        .add_term_with_props(
            dfdl_core::types::QName::local("container"),
            TermKind::Element(parent_elem),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Compile occurrence-bounded schema.
    builder_occ.set_root(parent_id);
    let schema_occ = builder_occ.build_semantic().unwrap();

    // Too few occurrences: only 1 child provided when minOccurs is 2.
    let mut elem_too_few = InfosetElement::complex(dfdl_core::types::QName::local("container"));
    // Insert 1 `<item>` node (short of `minOccurs = 2`).
    elem_too_few
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            dfdl_core::types::QName::local("item"),
            ElementState::Value(DfdlValue::Int(1)),
        )))
        .unwrap();
    let doc_too_few = InfosetDocument::with_root(elem_too_few.clone());

    // Document-level unparse reports the missing occurrence count for `item`.
    let mut writer1 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser1 = UnparserEngine::new(&schema_occ, &mut writer1);
    let err_too_few = unparser1.unparse_document(&doc_too_few).unwrap_err();
    // Verify error mentions the minimum required occurrence count.
    assert!(err_too_few.message.as_str().contains("at least 2 required"));

    // Direct `unparse_term` invocation also enforces the `minOccurs` lower bound.
    let mut writer_direct1 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser_direct1 = UnparserEngine::new(&schema_occ, &mut writer_direct1);
    // Pass the container element directly as parent context for `child_id`.
    let err_direct1 = unparser_direct1
        .unparse_term(child_id, InfosetNodeRef::Tree(&elem_too_few))
        .unwrap_err();
    assert!(err_direct1
        .message
        .as_str()
        .contains("Expected at least 2 occurrence(s)"));

    // Too many occurrences: 4 children provided when maxOccurs is 3.
    let mut elem_too_many = InfosetElement::complex(dfdl_core::types::QName::local("container"));
    // Append 4 `item` children (indices 0..4) to exceed `maxOccurs = 3`.
    for i in 0..4 {
        elem_too_many
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                dfdl_core::types::QName::local("item"),
                ElementState::Value(DfdlValue::Int(i)),
            )))
            .unwrap();
    }
    let doc_too_many = InfosetDocument::with_root(elem_too_many.clone());

    // Document-level unparse rejects the 4th occurrence as exceeding maxOccurs=3.
    let mut writer2 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser2 = UnparserEngine::new(&schema_occ, &mut writer2);
    let err_too_many = unparser2.unparse_document(&doc_too_many).unwrap_err();
    // Verify error identifies the `maxOccurs 3` limit.
    assert!(err_too_many
        .message
        .as_str()
        .contains("exceeding maxOccurs 3"));

    // Direct `unparse_term` invocation also enforces the `maxOccurs` upper bound.
    let mut writer_direct2 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser_direct2 = UnparserEngine::new(&schema_occ, &mut writer_direct2);
    // Direct call bypasses document wrapper and tests `unparse_term`'s occurrence loop directly.
    let err_direct2 = unparser_direct2
        .unparse_term(child_id, InfosetNodeRef::Tree(&elem_too_many))
        .unwrap_err();
    assert!(err_direct2
        .message
        .as_str()
        .contains("exceeding maxOccurs 3"));

    // 3. Non-element sequence `leading_skip` (1 byte) during unparsing.
    let mut builder_skip = SchemaBuilder::new();
    // Configure an empty sequence with 1 byte of leadingSkip framing.
    let skip_props = ResolvedProperties {
        leading_skip: 1,
        alignment_units: dfdl_sir::types::AlignmentUnits::Bytes,
        ..Default::default()
    };
    // Empty sequence isolates sequence framing from child element emission.
    let empty_seq = dfdl_hir::ir::CompiledSequence {
        members: alloc::vec![],
    };
    let skip_seq_id = builder_skip
        .add_term_with_props(
            dfdl_core::types::QName::local("s"),
            TermKind::Sequence(empty_seq),
            skip_props,
        )
        .unwrap();
    // Attach the sequence as the complex body of a root `doc` element so the schema is valid.
    let skip_root_id = builder_skip
        .add_term(
            dfdl_core::types::QName::local("doc"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("doc"),
                type_ir: dfdl_hir::ir::CompiledType::Complex(skip_seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    builder_skip.set_root(skip_root_id);
    let schema_skip = builder_skip.build_semantic().unwrap();

    // Unparsing the sequence directly emits the leading skip without error.
    let mut writer_skip = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser_skip = UnparserEngine::new(&schema_skip, &mut writer_skip);
    let elem_dummy = InfosetElement::complex(dfdl_core::types::QName::local("s"));
    // Verify non-element sequence framing succeeds with 1-byte leadingSkip.
    assert!(unparser_skip
        .unparse_term(skip_seq_id, InfosetNodeRef::Tree(&elem_dummy))
        .is_ok());

    // 4. Non-element sequence `bitOrder` change on a non-byte boundary (2 bits written).
    let mut builder_bo_seq = SchemaBuilder::new();
    // Sequence demands LSBF at 1-bit alignment.
    let bo_props = ResolvedProperties {
        bit_order: BitOrder::LeastSignificantBitFirst,
        alignment: 1,
        alignment_units: dfdl_sir::types::AlignmentUnits::Bits,
        ..Default::default()
    };
    let empty_bo_seq = dfdl_hir::ir::CompiledSequence {
        members: alloc::vec![],
    };
    let bo_seq_id = builder_bo_seq
        .add_term_with_props(
            dfdl_core::types::QName::local("bo_seq"),
            TermKind::Sequence(empty_bo_seq),
            bo_props,
        )
        .unwrap();
    // Wrap the standalone sequence in a synthetic root element via `wrap_term_root`.
    let schema_bo_seq = wrap_term_root(builder_bo_seq, bo_seq_id);

    let mut writer_bo_seq = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Write 2 bits so the sequence framing begins mid-byte.
    writer_bo_seq.write_bits(0b11, 2).unwrap();
    let mut unparser_bo_seq = UnparserEngine::new(&schema_bo_seq, &mut writer_bo_seq);
    // Sequence framing must reject bitOrder change when writer is not byte-aligned.
    let err_bo_seq = unparser_bo_seq
        .unparse_term(bo_seq_id, InfosetNodeRef::Tree(&elem_dummy))
        .unwrap_err();
    assert!(err_bo_seq
        .message
        .as_str()
        .contains("Can only change bitOrder on a byte boundary"));

    // 5. Missing root Term NodeId (`NodeId(999999)`) from compiled schema graph in `unparse_document`.
    // Construct a synthetic schema whose root NodeId points outside the empty term table.
    let hir_missing_root = CompiledSchema::new_for_test(
        NodeId(999999),
        alloc::vec![],
        schema_skip.instantiate_variable_map(),
    );
    // Lower the malformed HIR directly for test without running full builder root validation.
    let schema_missing_root = dfdl_hir::SemanticLowerer::lower_for_test(&hir_missing_root);
    let mut writer_miss = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser_miss = UnparserEngine::new(&schema_missing_root, &mut writer_miss);
    let doc_dummy = InfosetDocument::with_root(elem_dummy.clone());
    // Missing root term fails cleanly with an internal/schema graph lookup error instead of panicking.
    let err_miss = unparser_miss.unparse_document(&doc_dummy).unwrap_err();
    assert!(err_miss
        .message
        .as_str()
        .contains("Term NodeId missing from compiled schema graph"));

    // 6. Missing child Term NodeId (`NodeId(888888)`) in `unparse_term`.
    // Reuse `unparser_skip` and pass a non-existent `NodeId(888888)`.
    let err_miss_child = unparser_skip
        .unparse_term(NodeId(888888), InfosetNodeRef::Tree(&elem_dummy))
        .unwrap_err();
    assert!(err_miss_child
        .message
        .as_str()
        .contains("Term NodeId missing from compiled schema graph"));

    // 7. Non-element sequence `leading_skip = 3` with `AlignmentUnits::Bits` advances bit offset by 3.
    let mut builder_skip_bits = SchemaBuilder::new();
    // Configure 3-bit `leadingSkip` using `AlignmentUnits::Bits`.
    let skip_bits_props = ResolvedProperties {
        leading_skip: 3,
        alignment_units: dfdl_sir::types::AlignmentUnits::Bits,
        ..Default::default()
    };
    // Empty sequence tests bit-granular leadingSkip advancement on its own.
    let skip_bits_seq = dfdl_hir::ir::CompiledSequence {
        members: alloc::vec![],
    };
    let skip_bits_id = builder_skip_bits
        .add_term_with_props(
            dfdl_core::types::QName::local("sb"),
            TermKind::Sequence(skip_bits_seq),
            skip_bits_props,
        )
        .unwrap();
    let schema_skip_bits = wrap_term_root(builder_skip_bits, skip_bits_id);

    let mut writer_sb = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser_sb = UnparserEngine::new(&schema_skip_bits, &mut writer_sb);
    // Unparsing writes 3 fill bits, leaving `BitWriter::position().0` at bit index 3.
    assert!(unparser_sb
        .unparse_term(skip_bits_id, InfosetNodeRef::Tree(&elem_dummy))
        .is_ok());
    assert_eq!(writer_sb.position().0, 3);

    // 8. `twoByteSwap` layer rejects an odd byte length when `requireLengthInWholeWords = "yes"`.
    let mut builder_swap = SchemaBuilder::new();
    // Attach `twoByteSwap` layer transform to the enclosing sequence term.
    let mut swap_props = ResolvedProperties::default();
    swap_props.ext_mut().layer = Some("twoByteSwap".into());
    // Single 1-byte binary child produces an odd byte count (1 byte) for the layer.
    let elem_child = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("b"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(
            dfdl_core::infoset::value::DfdlSimpleType::Byte,
        ),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Explicit binary representation ensures `b` emits 1 raw byte rather than ASCII text.
    let b_props = ResolvedProperties {
        representation: Representation::Binary,
        ..Default::default()
    };
    // Register child byte element, enclosing swapped sequence, and root wrapper.
    let b_id = builder_swap
        .add_term_with_props(
            dfdl_core::types::QName::local("b"),
            TermKind::Element(elem_child),
            b_props,
        )
        .unwrap();
    let swap_seq = dfdl_hir::ir::CompiledSequence {
        members: alloc::vec![b_id],
    };
    let swap_id = builder_swap
        .add_term_with_props(
            dfdl_core::types::QName::local("sw"),
            TermKind::Sequence(swap_seq),
            swap_props,
        )
        .unwrap();
    let schema_swap = wrap_term_root(builder_swap, swap_id);

    let mut writer_swap = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser_swap = UnparserEngine::new(&schema_swap, &mut writer_swap);
    // Enable strict whole-word length validation on the layer via DFDL variable.
    unparser_swap.variable_map_mut().define_variable(
        dfdl_core::types::QName::local("requireLengthInWholeWords"),
        dfdl_core::infoset::value::DfdlSimpleType::String,
        Some(dfdl_core::infoset::value::DfdlValue::String("yes".into())),
    );
    // Build complex infoset holding the 1-byte child `b = 42`.
    let mut elem_complex = InfosetElement::complex(dfdl_core::types::QName::local("sw"));
    elem_complex
        .children
        .push(dfdl_core::infoset::InfosetNode::Element(
            InfosetElement::simple(
                dfdl_core::types::QName::local("b"),
                ElementState::Value(DfdlValue::Byte(42)),
            ),
        ));
    // Unparsing a single 1-byte child triggers the odd-byte whole-word layer error.
    let err_swap = unparser_swap
        .unparse_term(swap_id, InfosetNodeRef::Tree(&elem_complex))
        .unwrap_err();
    assert!(err_swap
        .message
        .as_str()
        .contains("not a multiple of 2 for twoByteSwap layer"));
}

/// Verifies DFDL layer unparsing behavior across built-in and diagnostic layers.
///
/// # Layers Covered
///
/// 1. `stlBombOutLayer` with `bombWhere = "write"` and `bombHow = "PE"` (Processing
///    / Unparse Error) or `"RSDE"` (Runtime Schema Definition Error).
/// 2. `boundaryMark` layer writing the configured `boundaryMark` (`"##"`) terminator.
/// 3. `gzip` (with `compressionLevel = 9`) and `base64_mime` encoding layers on empty
///    sequence payloads.
/// 4. Additional `stlBombOutLayer` (`PE` and `RSDE`) and `twoByteSwap` whole-word
///    odd-length checks with `UnparserEngine::doc` bound to an `InfosetDocument`.
///
/// # Layer Execution Model
///
/// Layers wrap a sequence's serialized byte stream during unparsing: the inner
/// sequence writes into a layer transform sink, which validates parameters (such as
/// `requireLengthInWholeWords` or `bombHow`) and transforms or frames the final bytes
/// on flush/teardown.
///
/// # Normative References
///
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — Layer transform API and standard layers
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) — Processing Errors and Runtime SDEs
#[test]
fn test_unparser_layers_extended() {
    use dfdl_core::infoset::value::DfdlSimpleType;
    use dfdl_hir::builder::SchemaBuilder;
    dfdl_core::kernel::layer::init_test_layers();

    // 1. `stlBombOutLayer` schema setup for testing PE and RSDE failure propagation on write.
    let mut b_bomb = SchemaBuilder::new();
    // Configure an empty sequence wrapped by the diagnostic `stlBombOutLayer`.
    let mut bomb_props = ResolvedProperties::default();
    bomb_props.ext_mut().layer = Some("stlBombOutLayer".into());
    // Empty member list isolates the layer write/close hook from child element unparsing.
    let bomb_seq = dfdl_hir::ir::CompiledSequence {
        members: alloc::vec![],
    };
    let bomb_id = b_bomb
        .add_term_with_props(
            dfdl_core::types::QName::local("bomb"),
            TermKind::Sequence(bomb_seq),
            bomb_props,
        )
        .unwrap();
    // Attach the layered sequence as the content of root element `doc`.
    let bomb_root_id = b_bomb
        .add_term(
            dfdl_core::types::QName::local("doc"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("doc"),
                type_ir: dfdl_hir::ir::CompiledType::Complex(bomb_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Mark `doc` as schema root and build semantic representation.
    b_bomb.set_root(bomb_root_id);
    let schema_bomb = b_bomb.build_semantic().unwrap();

    // Trigger Unparse Error ("PE") during layer write phase.
    // Fresh BitWriter and engine instance isolate `PE` variable bindings from subsequent checks.
    let mut w1 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut u1 = UnparserEngine::new(&schema_bomb, &mut w1);
    // Bomb location `"write"` targets the unparser output stream adapter.
    u1.variable_map_mut().define_variable(
        dfdl_core::types::QName::local("bombWhere"),
        DfdlSimpleType::String,
        Some(DfdlValue::String("write".into())),
    );
    // `"PE"` instructs `stlBombOutLayer` to emit an Unparse/Processing Error.
    u1.variable_map_mut().define_variable(
        dfdl_core::types::QName::local("bombHow"),
        DfdlSimpleType::String,
        Some(DfdlValue::String("PE".into())),
    );
    // Minimal complex infoset node matching the layered sequence term name.
    let elem_c = InfosetElement::complex(dfdl_core::types::QName::local("bomb"));
    // Verify the engine propagates the exact layer PE diagnostic message.
    let err1 = u1
        .unparse_term(bomb_id, InfosetNodeRef::Tree(&elem_c))
        .unwrap_err();
    assert!(err1
        .message
        .as_str()
        .contains("Unparse Error: Bombed out at write"));

    // Trigger Runtime Schema Definition Error ("RSDE") during layer write phase.
    // Separate engine instance exercises `RSDE` fault reporting on the same `schema_bomb`.
    let mut w2 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut u2 = UnparserEngine::new(&schema_bomb, &mut w2);
    // Keep `bombWhere = "write"` and switch `bombHow` to `"RSDE"`.
    u2.variable_map_mut().define_variable(
        dfdl_core::types::QName::local("bombWhere"),
        DfdlSimpleType::String,
        Some(DfdlValue::String("write".into())),
    );
    u2.variable_map_mut().define_variable(
        dfdl_core::types::QName::local("bombHow"),
        DfdlSimpleType::String,
        Some(DfdlValue::String("RSDE".into())),
    );
    // Verify the engine classifies the fault as a Runtime Schema Definition Error.
    let err2 = u2
        .unparse_term(bomb_id, InfosetNodeRef::Tree(&elem_c))
        .unwrap_err();
    assert!(err2
        .message
        .as_str()
        .contains("Runtime Schema Definition Error: Bombed out at write"));

    // 2. `boundaryMark` layer: writes trailing boundary marker "##" after an empty sequence body.
    let mut b_bm = SchemaBuilder::new();
    // Set `layer = "boundaryMark"` on an empty sequence wrapped via `wrap_term_root`.
    let mut bm_props = ResolvedProperties::default();
    bm_props.ext_mut().layer = Some("boundaryMark".into());
    // Wrap the empty sequence so `wrap_term_root` builds a valid single-element root container.
    let bm_seq = dfdl_hir::ir::CompiledSequence {
        members: alloc::vec![],
    };
    let bm_id = b_bm
        .add_term_with_props(
            dfdl_core::types::QName::local("bm"),
            TermKind::Sequence(bm_seq),
            bm_props,
        )
        .unwrap();
    let schema_bm = wrap_term_root(b_bm, bm_id);

    // Initialize MSBF BigEndian writer for `boundaryMark` layer output.
    let mut w_bm = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut u_bm = UnparserEngine::new(&schema_bm, &mut w_bm);
    // Bind the `boundaryMark` layer parameter variable to `"##"`.
    u_bm.variable_map_mut().define_variable(
        dfdl_core::types::QName::local("boundaryMark"),
        DfdlSimpleType::String,
        Some(DfdlValue::String("##".into())),
    );
    // Unparsing an empty sequence emits only the layer's boundary mark bytes.
    assert!(u_bm
        .unparse_term(bm_id, InfosetNodeRef::Tree(&elem_c))
        .is_ok());
    // Flush writer before inspecting sink bytes to confirm "##" was emitted.
    w_bm.flush().unwrap();
    assert_eq!(w_bm.into_sink().into_vec(), b"##");

    // 3. `gzip` (compressionLevel=9) and `base64_mime` layers succeed on empty sequence content.
    let mut b_gz = SchemaBuilder::new();
    // Configure `gzip` layer on an empty sequence via `ColdExtProperties::layer`.
    let mut gz_props = ResolvedProperties::default();
    gz_props.ext_mut().layer = Some("gzip".into());
    // Wrap the `gzip` sequence in a synthetic root element.
    let gz_seq = dfdl_hir::ir::CompiledSequence {
        members: alloc::vec![],
    };
    let gz_id = b_gz
        .add_term_with_props(
            dfdl_core::types::QName::local("gz"),
            TermKind::Sequence(gz_seq),
            gz_props,
        )
        .unwrap();
    let schema_gz = wrap_term_root(b_gz, gz_id);

    // Initialize MSBF BigEndian writer for compressed gzip stream bytes.
    let mut w_gz = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut u_gz = UnparserEngine::new(&schema_gz, &mut w_gz);
    // Set gzip compressionLevel variable to maximum (9) and verify clean unparse.
    u_gz.variable_map_mut().define_variable(
        dfdl_core::types::QName::local("compressionLevel"),
        DfdlSimpleType::Int,
        Some(DfdlValue::Int(9)),
    );
    // Empty input through gzip produces valid gzip header/trailer without error.
    assert!(u_gz
        .unparse_term(gz_id, InfosetNodeRef::Tree(&elem_c))
        .is_ok());

    // `base64_mime` MIME Base64 encoding layer.
    let mut b_b64 = SchemaBuilder::new();
    // Configure `base64_mime` layer on an empty sequence; no extra variables are required.
    let mut b64_props = ResolvedProperties::default();
    b64_props.ext_mut().layer = Some("base64_mime".into());
    // Wrap the `base64_mime` sequence in a synthetic root element.
    let b64_seq = dfdl_hir::ir::CompiledSequence {
        members: alloc::vec![],
    };
    let b64_id = b_b64
        .add_term_with_props(
            dfdl_core::types::QName::local("b64"),
            TermKind::Sequence(b64_seq),
            b64_props,
        )
        .unwrap();
    let schema_b64 = wrap_term_root(b_b64, b64_id);

    // Unparsing an empty payload through `base64_mime` flushes cleanly without errors.
    let mut w_b64 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut u_b64 = UnparserEngine::new(&schema_b64, &mut w_b64);
    // Empty input yields empty MIME Base64 stream without error.
    assert!(u_b64
        .unparse_term(b64_id, InfosetNodeRef::Tree(&elem_c))
        .is_ok());

    // 4. `stlBombOutLayer` PE and RSDE errors with an explicit standalone schema instance.
    // Re-verifies layer error handling on a fresh `SchemaBuilder` graph.
    let mut b_bomb = SchemaBuilder::new();
    // Attach `stlBombOutLayer` to a fresh empty sequence term.
    let mut bomb_props = ResolvedProperties::default();
    bomb_props.ext_mut().layer = Some("stlBombOutLayer".into());
    let bomb_seq = dfdl_hir::ir::CompiledSequence {
        members: alloc::vec![],
    };
    let bomb_id = b_bomb
        .add_term_with_props(
            dfdl_core::types::QName::local("bomb"),
            TermKind::Sequence(bomb_seq),
            bomb_props,
        )
        .unwrap();
    // Explicit `doc` root wraps the bomb-layered sequence.
    let bomb_root_id = b_bomb
        .add_term(
            dfdl_core::types::QName::local("doc"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("doc"),
                type_ir: dfdl_hir::ir::CompiledType::Complex(bomb_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Compile standalone bomb-layer schema.
    b_bomb.set_root(bomb_root_id);
    let schema_bomb = b_bomb.build_semantic().unwrap();

    // Verify PE message formatting on the standalone bomb-layer engine.
    let mut w_b1 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut u_b1 = UnparserEngine::new(&schema_bomb, &mut w_b1);
    // Configure `bombWhere = "write"` to trigger during layer output flushing.
    u_b1.variable_map_mut().define_variable(
        dfdl_core::types::QName::local("bombWhere"),
        DfdlSimpleType::String,
        Some(DfdlValue::String("write".into())),
    );
    // Configure `bombHow = "PE"` to emit a Processing / Unparse Error.
    u_b1.variable_map_mut().define_variable(
        dfdl_core::types::QName::local("bombHow"),
        DfdlSimpleType::String,
        Some(DfdlValue::String("PE".into())),
    );
    // Assert error message preserves the `"Unparse Error: ..."` prefix.
    let err_b1 = u_b1
        .unparse_term(bomb_id, InfosetNodeRef::Tree(&elem_c))
        .unwrap_err();
    assert!(err_b1
        .message
        .as_str()
        .contains("Unparse Error: Bombed out at write"));

    // Verify RSDE message formatting on the standalone bomb-layer engine.
    let mut w_b2 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut u_b2 = UnparserEngine::new(&schema_bomb, &mut w_b2);
    // Configure `bombWhere = "write"` for write-side fault injection.
    u_b2.variable_map_mut().define_variable(
        dfdl_core::types::QName::local("bombWhere"),
        DfdlSimpleType::String,
        Some(DfdlValue::String("write".into())),
    );
    // Configure `bombHow = "RSDE"` to emit a Runtime Schema Definition Error.
    u_b2.variable_map_mut().define_variable(
        dfdl_core::types::QName::local("bombHow"),
        DfdlSimpleType::String,
        Some(DfdlValue::String("RSDE".into())),
    );
    // Assert error message preserves the `"Runtime Schema Definition Error: ..."` prefix.
    let err_b2 = u_b2
        .unparse_term(bomb_id, InfosetNodeRef::Tree(&elem_c))
        .unwrap_err();
    assert!(err_b2
        .message
        .as_str()
        .contains("Runtime Schema Definition Error: Bombed out at write"));

    // 5. `twoByteSwap` layer requires whole words (even byte count) when `doc` is attached to engine.
    let mut b_tbs = SchemaBuilder::new();
    // Attach `twoByteSwap` transform to the inner sequence term.
    let mut tbs_props = ResolvedProperties::default();
    tbs_props.ext_mut().layer = Some("twoByteSwap".into());
    // Define a 1-byte implicit binary element inside the `twoByteSwap` sequence.
    let odd_elem = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("odd_byte"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Byte),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Implicit binary `xs:byte` serializes as exactly 1 byte (8 bits).
    let odd_id = b_tbs
        .add_term_with_props(
            dfdl_core::types::QName::local("odd_byte"),
            TermKind::Element(odd_elem),
            ResolvedProperties {
                representation: dfdl_sir::types::Representation::Binary,
                binary_number_rep: dfdl_sir::types::BinaryNumberRep::Binary,
                length_kind: dfdl_sir::types::LengthKind::Implicit,
                ..Default::default()
            },
        )
        .unwrap();
    // Wrap `odd_byte` in the `twoByteSwap` sequence and root wrapper.
    let tbs_seq = dfdl_hir::ir::CompiledSequence {
        members: alloc::vec![odd_id],
    };
    let tbs_id = b_tbs
        .add_term_with_props(
            dfdl_core::types::QName::local("tbs"),
            TermKind::Sequence(tbs_seq),
            tbs_props,
        )
        .unwrap();
    let schema_tbs = wrap_term_root(b_tbs, tbs_id);

    // Build an infoset document containing a single 1-byte `odd_byte` element.
    let mut doc_tbs = dfdl_core::infoset::InfosetDocument::new();
    let mut root_elem_tbs =
        dfdl_core::infoset::InfosetElement::complex(dfdl_core::types::QName::local("root"));
    // Byte value 42 emits a single byte `[0x2A]` into the layer buffer.
    let odd_child = dfdl_core::infoset::InfosetElement::simple(
        dfdl_core::types::QName::local("odd_byte"),
        ElementState::Value(DfdlValue::Byte(42)),
    );
    // Append the 1-byte child and set `root_elem_tbs` as document root.
    root_elem_tbs
        .children
        .push(dfdl_core::infoset::tree::InfosetNode::Element(odd_child));
    doc_tbs.root = Some(root_elem_tbs.clone());

    // Bind `u_tbs.doc` directly so layer evaluation sees full document context.
    let mut w_tbs = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut u_tbs = UnparserEngine::new(&schema_tbs, &mut w_tbs);
    u_tbs.infoset = Some(crate::UnparseInfoset::Document(&doc_tbs));
    // Require whole-word alignment (multiples of 2 bytes) on the swapped layer stream.
    u_tbs.variable_map_mut().define_variable(
        dfdl_core::types::QName::local("requireLengthInWholeWords"),
        DfdlSimpleType::String,
        Some(DfdlValue::String("yes".into())),
    );
    // Assert: 1-byte payload fails the 2-byte multiple requirement.
    let err_tbs = u_tbs
        .unparse_term(
            tbs_id,
            dfdl_core::infoset::InfosetNodeRef::Tree(&root_elem_tbs),
        )
        .unwrap_err();
    assert!(err_tbs
        .message
        .as_str()
        .contains("not a multiple of 2 for twoByteSwap layer"));
}

/// Verifies that `write_fill_padding` slices the low `N` bits of `fill_byte`
/// consistently for both MSBF and LSBF sub-byte alignment gaps.
///
/// # Bit Layout Details
///
/// - **MSBF** (`4` data bits `1010` + `4` fill bits from `0x20`, low 4 bits `0000`):
///   produces `0b1010_0000` (`0xA0`).
/// - **LSBF** (`1` data bit `0` + `7` fill bits from `'X'` = `0x58` = `0b0101_1000`,
///   low 7 bits `0b101_1000` placed into bit positions `1..8`): produces `0b1011_0000` (`0xB0`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — `dfdl:fillByte` alignment fill rules
/// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) — MSBF vs. LSBF bit packing
#[test]
fn test_write_fill_padding_low_bits_msbf_and_lsbf() {
    // MSBF: 4 data bits `1010` + 4 alignment fill bits from 0x20 (low 4 bits = 0000) => 0xA0.
    let mut w_msbf = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Write 4 MSB data bits (0b1010) leaving 4 bits remaining in the byte.
    w_msbf.write_bits(0b1010, 4).unwrap();
    // Fill remaining 4 bits using the low 4 bits of 0x20 (0b0000).
    write_fill_padding(&mut w_msbf, 0x20, 4).unwrap();
    // Flush MSBF writer and verify `0xA0`.
    w_msbf.flush().unwrap();
    assert_eq!(w_msbf.into_sink().into_vec(), vec![0xA0]);

    // LSBF: 1 data bit `0` + 7 fill bits from 'X' (0x58 = 0b0101_1000, low 7 bits = 1011000) => (1011000 << 1) | 0 = 0xB0.
    let mut w_lsbf = BitWriter::new(
        VecByteSink::new(),
        BitOrder::LeastSignificantBitFirst,
        ByteOrder::LittleEndian,
    );
    // Write 1 LSB data bit (`0`) at bit position 0.
    w_lsbf.write_bits(0, 1).unwrap();
    // Fill remaining 7 bits using low 7 bits of ASCII 'X' (0x58).
    write_fill_padding(&mut w_lsbf, u64::from(b'X'), 7).unwrap();
    // Flush LSBF writer and verify `0xB0`.
    w_lsbf.flush().unwrap();
    assert_eq!(w_lsbf.into_sink().into_vec(), vec![0xB0]);
}

/// Verifies 128-bit binary integer/decimal two's-complement unparsing and
/// `BinaryCalendarRep::BinarySeconds` epoch-relative timestamp serialization.
///
/// # Scenarios Covered
///
/// - `unparse_binary_bytes_len` with `128` bits (`ByteOrder::BigEndian`) on
///   `i128::MAX` (`170141183460469231731687303715884105727` -> `0x7FFF...FFFF`) and
///   `i128::MIN` (`-170141183460469231731687303715884105728` -> `0x8000...0000`).
/// - `DfdlSimpleType::DateTime` with `BinaryCalendarRep::BinarySeconds`,
///   `binaryCalendarEpoch = "1970-01-01T00:00:00+00:00"`, and `length = 4` bytes,
///   unparsing `"1970-01-01T00:01:05+00:00"` (`65` seconds past epoch) as
///   `65i32.to_be_bytes()`.
///
/// # Implementation Invariants
///
/// - Wide decimal strings exceeding `i64::MAX` / `i64::MIN` are parsed as 128-bit
///   signed integers so no precision loss occurs in `unparse_binary_bytes_len`.
/// - `BinarySeconds` computes signed integer seconds elapsed since
///   `binary_calendar_epoch` and serializes in the element's `length` and `byteOrder`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Binary two's-complement numeric encoding
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) — `binaryCalendarRep` and `binaryCalendarEpoch`
#[test]
fn test_wide_decimal_and_binary_calendar_unparse() {
    // 1. 128-bit big-endian positive and negative binary integer/decimal (> i64::MAX).
    // Encode `i128::MAX` as 16 big-endian two's-complement bytes.
    let pos = unparse_binary_bytes_len(
        &DfdlValue::Decimal("170141183460469231731687303715884105727".into()),
        ByteOrder::BigEndian,
        Some(128),
    );
    // i128::MAX in big-endian: MSB is 0x7F followed by fifteen 0xFF bytes.
    assert_eq!(pos[0], 0x7F);
    assert!(pos[1..].iter().all(|&b| b == 0xFF));

    // Encode `i128::MIN` as 16 big-endian two's-complement bytes.
    let neg = unparse_binary_bytes_len(
        &DfdlValue::Decimal("-170141183460469231731687303715884105728".into()),
        ByteOrder::BigEndian,
        Some(128),
    );
    // i128::MIN in big-endian: MSB is 0x80 followed by fifteen 0x00 bytes.
    assert_eq!(neg[0], 0x80);
    assert!(neg[1..].iter().all(|&b| b == 0x00));

    // 2. BinarySeconds calendar unparse relative to Unix epoch (1970-01-01T00:00:00+00:00).
    // Explicit 4-byte binary length holds signed 32-bit epoch seconds.
    let mut cal_props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: dfdl_sir::types::LengthUnits::Bytes,
        ..Default::default()
    };
    // Configure calendar-specific properties under the cold calendar extension block.
    cal_props.calendar_mut().binary_calendar_rep =
        dfdl_sir::types::BinaryCalendarRep::BinarySeconds;
    cal_props.calendar_mut().binary_calendar_epoch = Some("1970-01-01T00:00:00+00:00".into());

    // Register `dt` (`xs:dateTime`) as the root schema element.
    let mut builder = SchemaBuilder::new();
    // Implicitly-occurring scalar `xs:dateTime` bound to the 4-byte BinarySeconds properties.
    let root_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("dt"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("dt"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::DateTime),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            cal_props,
        )
        .unwrap();
    // Compile semantic schema for the binary calendar element.
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();

    // Initialize MSBF BigEndian BitWriter for 4-byte integer seconds output.
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser = UnparserEngine::new(&schema, &mut writer);
    // Act: 00:01:05 UTC is +65 seconds from the epoch; flush to finalize 4-byte output.
    unparser
        .unparse_simple_value_for_term(
            schema.semantic_term(root_id).unwrap(),
            &DfdlValue::DateTime("1970-01-01T00:01:05+00:00".into()),
            None,
        )
        .unwrap();
    // Flush writer before reading back big-endian bytes.
    writer.flush().unwrap();
    // Assert: 65 seconds encoded as 4-byte big-endian `[0x00, 0x00, 0x00, 0x41]`.
    assert_eq!(writer.into_sink().into_vec(), 65i32.to_be_bytes());
}

/// Verifies that a scalar child inheriting `occursCountKind = "parsed"` inside a
/// fixed-occurrence array preserves the enclosing array's `current_occurs_index`
/// for sibling `dfdl:outputValueCalc` expressions using `dfdl:occursIndex()`.
///
/// # Test Setup
///
/// Builds `root` -> `item` (`minOccurs = 2`, `maxOccurs = 2`, `OccursCountKind::Fixed`)
/// -> `idx` (scalar 1-byte binary `xs:int` inheriting `OccursCountKind::Parsed` with
/// `outputValueCalc = "{ dfdl:occursIndex() }"`).
///
/// # Invariant Tested
///
/// Scalar elements (`maxOccurs == Some(1)`) must not overwrite
/// `UnparserEngine::current_occurs_index` even when their resolved
/// `occurs_count_kind` is `Parsed`; otherwise `dfdl:occursIndex()` inside `idx`
/// would always evaluate to `1` instead of the outer `item` iteration index.
///
/// # Assertions
///
/// Unparsing a 2-element `item` array emits `[1, 2]`, proving `idx` did not reset
/// the 1-based `occursIndex()` counter to `1` on the second iteration.
///
/// # Schema Structure
///
/// - `root` (`minOccurs = 1`, `maxOccurs = 1`)
///   - `rseq` (`CompiledSequence`)
///     - `item` (`minOccurs = 2`, `maxOccurs = 2`, `OccursCountKind::Fixed`)
///       - `seq` (`CompiledSequence`)
///         - `idx` (`xs:int`, 1 byte explicit binary, `OccursCountKind::Parsed`,
///           `outputValueCalc = "{ dfdl:occursIndex() }"`)
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — `dfdl:occursIndex()` expression function
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — `occursCountKind` (`fixed` vs. `parsed`)
#[test]
fn test_scalar_child_preserves_enclosing_array_occurs_index() {
    // Arrange: scalar child `idx` has `OccursCountKind::Parsed` and `OVC = "{ dfdl:occursIndex() }"`
    // inside a 2-element `OccursCountKind::Fixed` parent array `item`.
    let mut b = SchemaBuilder::new();
    // Define scalar 1-byte binary `xs:int` child element `idx`.
    let ovc_val_elem = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("idx"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Int),
        // Scalar bounds: exactly one occurrence per enclosing `item`.
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Mark `idx` with `OccursCountKind::Parsed` (the default inherited by scalar children in many schemas).
    let mut ovc_props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(1),
        length_units: dfdl_sir::types::LengthUnits::Bytes,
        occurs_count_kind: dfdl_sir::types::OccursCountKind::Parsed,
        ..Default::default()
    };
    // Compute `idx` output value dynamically from the enclosing array occurrence index.
    ovc_props.output_value_calc_prop = Some(dfdl_sir::types::DfdlProp::Constant(
        "{ dfdl:occursIndex() }".into(),
    ));
    let idx_id = b
        .add_term_with_props(
            dfdl_core::types::QName::local("idx"),
            TermKind::Element(ovc_val_elem),
            ovc_props,
        )
        .unwrap();
    // Wrap `idx` in a complex sequence owned by array element `item` (2 fixed occurrences).
    let inner_seq_id = b
        .add_term(
            dfdl_core::types::QName::local("seq"),
            TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
                members: alloc::vec![idx_id],
            }),
        )
        .unwrap();
    // Fixed array element `item` drives `current_occurs_index` from 1 to 2.
    let item_id = b
        .add_term_with_props(
            dfdl_core::types::QName::local("item"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("item"),
                type_ir: dfdl_hir::ir::CompiledType::Complex(inner_seq_id),
                min_occurs: 2,
                max_occurs: Some(2),
                is_nillable: false,
                default_value: None,
            }),
            // `Fixed` occursCountKind requires both `item` occurrences in the infoset.
            ResolvedProperties {
                occurs_count_kind: dfdl_sir::types::OccursCountKind::Fixed,
                ..Default::default()
            },
        )
        .unwrap();
    // Wrap `item` in root sequence and root element `root`.
    let root_seq_id = b
        .add_term(
            dfdl_core::types::QName::local("rseq"),
            TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
                members: alloc::vec![item_id],
            }),
        )
        .unwrap();
    let root_id = b
        .add_term(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("root"),
                type_ir: dfdl_hir::ir::CompiledType::Complex(root_seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Compile semantic schema from HIR graph.
    b.set_root(root_id);
    let schema = b.build_semantic().unwrap();

    // Populate two `item` elements whose placeholder `idx` values (0) are overwritten by OVC.
    let mut root_elem =
        dfdl_core::infoset::InfosetElement::complex(dfdl_core::types::QName::local("root"));
    // Create two `item` elements corresponding to 1-based occurs indices 1 and 2.
    for _ in 0..2 {
        let mut item =
            dfdl_core::infoset::InfosetElement::complex(dfdl_core::types::QName::local("item"));
        // Seed placeholder 0 to prove the emitted bytes come from OVC evaluation, not the infoset.
        item.children
            .push(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::InfosetElement::simple(
                    dfdl_core::types::QName::local("idx"),
                    ElementState::Value(DfdlValue::Int(0)),
                ),
            ));
        root_elem
            .children
            .push(dfdl_core::infoset::tree::InfosetNode::Element(item));
    }
    // Attach `root_elem` to a fresh InfosetDocument.
    let mut doc = dfdl_core::infoset::InfosetDocument::new();
    doc.root = Some(root_elem);

    // Act & Assert: emitted 1-byte integers reflect 1-based outer array indices `[1, 2]`.
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser = UnparserEngine::new(&schema, &mut writer);
    unparser.unparse_document(&doc).unwrap();
    // Confirm byte 0 == 1 (first iteration) and byte 1 == 2 (second iteration).
    assert_eq!(writer.into_sink().into_vec(), vec![1, 2]);
}

/// Verifies that unparsing binary `xs:float` or `xs:double` with non-IEEE-754 explicit
/// bit widths fails with `DFDLErrorKind::SchemaDefinition`.
///
/// # Test Cases
///
/// - `DfdlSimpleType::Float` with explicit `length = 16` bits (expected 32 bits).
/// - `DfdlSimpleType::Double` with explicit `length = 32` bits (expected 64 bits).
///
/// # Failure Mode
///
/// Binary IEEE 754 floats do not support arbitrary bit truncation or extension during
/// unparsing; mismatched explicit lengths must raise `DFDLErrorKind::SchemaDefinition`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary float (`32`-bit) and double (`64`-bit) length constraints
#[test]
fn test_p2_binary_float_double_invalid_width_unparse_sde() {
    use dfdl_core::infoset::value::DfdlSimpleType;
    use dfdl_hir::builder::SchemaBuilder;
    dfdl_core::kernel::layer::init_test_layers();

    // Iterate over invalid (type, value, explicit bit-width) pairs.
    for (st, val, bad_bits) in [
        (DfdlSimpleType::Float, DfdlValue::Float(1.5), 16usize),
        (DfdlSimpleType::Double, DfdlValue::Double(1.5), 32usize),
    ] {
        // Arrange: binary floating-point element with explicit invalid bit length.
        let mut sb = SchemaBuilder::new();
        // Add element `f` with explicit `LengthKind::Explicit` and `LengthUnits::Bits`.
        let Ok(rid) = sb.add_term_with_props(
            dfdl_core::types::QName::local("f"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("f"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(st),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Explicit binary floating-point length in bits (16 for Float, 32 for Double).
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_units: dfdl_sir::types::LengthUnits::Bits,
                // Both resolved `length` and `length_prop` carry the invalid bit width.
                length: Some(bad_bits),
                length_prop: Some(dfdl_sir::types::DfdlProp::Constant(bad_bits)),
                ..Default::default()
            },
        ) else {
            panic!("failed to add term");
        };
        // Lower to semantic schema IR; width check executes during unparse.
        sb.set_root(rid);
        let Ok(schema) = sb.build_semantic() else {
            panic!("failed to build schema");
        };
        // Build single-element document carrying the float/double test value `1.5`.
        let doc = dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::InfosetElement::simple(
                dfdl_core::types::QName::local("f"),
                ElementState::Value(val),
            ),
        );
        // Prepare MSBF BigEndian writer for unparsing `doc`.
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act & Assert: unparsing rejects non-standard IEEE 754 bit width with SchemaDefinition error.
        let res = UnparserEngine::new(&schema, &mut writer).unparse_document(&doc);
        // Confirm error classification is specifically SchemaDefinition, not Unparse/Processing error.
        assert!(
            matches!(res, Err(ref e) if e.kind == dfdl_core::error::DFDLErrorKind::SchemaDefinition),
            "expected SDE on unparse for binary {:?} with {} bits",
            st,
            bad_bits
        );
    }
}

/// Comprehensive wave test verifying DFDL Table 14 implicit alignments, MSBF final
/// byte zero-padding, signed integer range checks, alignment unit validation,
/// `xs:hexBinary` padding/error behavior, and `bitOrder`/`fillByte` property rules.
///
/// # Scenarios Covered
///
/// 1. **Table 14 implicit alignments**: Binary `xs:float` (`32` bits), binary
///    `xs:double` (`64` bits), and complex `root` (`1` bit); verifies `alignmentUnits`
///    and `leadingSkip` remain unmutated under 6-bit packed ASCII encoding.
/// 2. **End-of-document partial byte flush**: A 3-bit MSBF `xs:unsignedByte` (`0b101`)
///    with `fillByte = 0x5A` still zero-pads trailing EOF bits to `0xA0` via
///    `BitWriter::flush()` (`fillByte` applies only to framing/unused regions).
/// 3. **Signed 8-bit binary bounds**: `DfdlValue::Int(128)` exceeds `[-128..127]` and
///    fails unparsing when no `outputValueCalc` overrides it.
/// 4. **Alignment validation**:
///    - `alignmentUnits = "bytes"` rejects non-power-of-2 `alignment = 3` (`"power of 2"`).
///    - `alignmentUnits = "bits"` accepts `alignment = 5`.
///    - Text `xs:string` with `alignment = 1` bit fails encoding alignment validation.
/// 5. **`xs:hexBinary` fill/length handling**:
///    - Explicit 2-byte `xs:hexBinary` with `fill_byte_defined = false` succeeds for exact
///      2-byte input `[0xAB, 0xCD]` and errors for 1-byte input `[0xAB]`.
///    - Delimited `xs:hexBinary` with `minLength = 2` and `fillByte = 0x20` pads `[0xAB]`
///      to `[0xAB, 0x20]` while passing `[0xAB, 0xCD, 0xEF]` untouched.
/// 6. **`bitOrder`/`byteOrder` & `fillByte` encoding rules**:
///    - LSBF + `bigEndian` raises SDE.
///    - `fillByte = "%#x20;"` under `IBM037` EBCDIC resolves to `0x40` (`@` / EBCDIC space).
///    - `fillByte = "%#x20;"` under multi-byte `UTF-16BE` raises SDE.
///    - `fillByte = "%#x80;"` under `US-ASCII` is lazily rejected by `fill_byte_value`.
///
/// # Bit/Byte Layout & Property Notes
///
/// - `0b101` (3-bit MSBF `UnsignedByte`) occupies the top 3 bits of the single output
///   byte; `BitWriter::flush()` pads bits 3..8 with `0` to yield `0b1010_0000` (`0xA0`).
/// - `fillByte = "%#x20;"` encodes Unicode U+0020 under the active single-byte
///   encoding (`0x40` in `IBM037` EBCDIC), rejects multi-byte `UTF-16BE` eagerly, and
///   defers unrepresentable single-byte codepoints (`%#x80;` in `US-ASCII`) until
///   `fill_byte_value()` is evaluated.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment, `fillByte`, and `leadingSkip`
/// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — Alignment Table 14 implicit values
/// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) — LSBF / `byteOrder` constraints
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Signed binary integer range checks
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — `xs:hexBinary` padding and `minLength`
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — End-of-stream zero-padding parity
#[test]
fn test_wave_pu1_unparse_msbf_fill_endian_signed_bounds_and_validation() {
    use dfdl_core::infoset::value::DfdlSimpleType;
    use dfdl_hir::builder::SchemaBuilder;
    dfdl_core::kernel::layer::init_test_layers();
    use dfdl_sir::types::{AlignmentUnits, DfdlProp, LengthUnits};

    // 1. P0-2: SchemaBuilder computes DFDL Table 14 implicit alignments without mutating alignmentUnits.
    let mut sb_align = SchemaBuilder::new();
    // Closure constructing ColdExtProperties with `alignment_is_implicit: true` so Table 14 applies.
    let implicit_ext = || {
        Some(alloc::boxed::Box::new(dfdl_hir::ir::ColdExtProperties {
            alignment_is_implicit: true,
            ..Default::default()
        }))
    };
    // Binary xs:float gets implicit 32-bit alignment.
    let f_id = sb_align
        .add_term_with_props(
            dfdl_core::types::QName::local("f"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("f"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Float),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Leave `alignment` unset so Table 14 computes 32 bits from `Float` + `Binary`.
            ResolvedProperties {
                representation: Representation::Binary,
                ext: implicit_ext(),
                ..Default::default()
            },
        )
        .unwrap();
    // Binary xs:double gets implicit 64-bit alignment.
    let d_id = sb_align
        .add_term_with_props(
            dfdl_core::types::QName::local("d"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("d"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Double),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Leave `alignment` unset so Table 14 computes 64 bits from `Double` + `Binary`.
            ResolvedProperties {
                representation: Representation::Binary,
                ext: implicit_ext(),
                ..Default::default()
            },
        )
        .unwrap();
    // Sequence and complex element default to 1-bit implicit alignment.
    let c_seq = sb_align
        .add_term_with_props(
            dfdl_core::types::QName::local("seq"),
            TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
                members: alloc::vec![f_id, d_id],
            }),
            // Model group sequences carry 1-bit implicit alignment regardless of member widths.
            ResolvedProperties {
                ext: implicit_ext(),
                ..Default::default()
            },
        )
        .unwrap();
    // Complex root element wrapping `c_seq` also inherits 1-bit implicit alignment.
    let c_root = sb_align
        .add_term_with_props(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("root"),
                type_ir: dfdl_hir::ir::CompiledType::Complex(c_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Complex elements also default to 1-bit implicit alignment per Table 14.
            ResolvedProperties {
                ext: implicit_ext(),
                ..Default::default()
            },
        )
        .unwrap();
    sb_align.set_root(c_root);
    // Build compiled HIR schema to inspect resolved alignment_in_bits() directly.
    let align_schema = sb_align.build().unwrap();
    // Verify computed bit alignments on float (32), double (64), and complex root (1).
    assert_eq!(
        align_schema
            .get_term(f_id)
            .unwrap()
            .properties
            .alignment_in_bits(),
        32
    );
    assert_eq!(
        align_schema
            .get_term(d_id)
            .unwrap()
            .properties
            .alignment_in_bits(),
        64
    );
    assert_eq!(
        align_schema
            .get_term(c_root)
            .unwrap()
            .properties
            .alignment_in_bits(),
        1
    );

    // Verify 6-bit packed ASCII encoding preserves explicit `alignmentUnits="bytes"` and `leadingSkip=2`.
    let mut ps_6bit = dfdl_hir::properties::PropertyStore::new();
    // Set implicit alignment alongside explicit byte-based skip/alignment units.
    let _ = ps_6bit.set_property("alignment", "implicit");
    let _ = ps_6bit.set_property("alignmentUnits", "bytes");
    let _ = ps_6bit.set_property("leadingSkip", "2");
    let _ = ps_6bit.set_property("encoding", "X-DFDL-US-ASCII-6-BIT-PACKED");
    // Resolving properties must not rewrite `alignmentUnits` or `leadingSkip` units.
    let p_6bit = ps_6bit.to_resolved_properties(None).unwrap();
    assert_eq!(p_6bit.alignment_units, AlignmentUnits::Bytes);
    assert_eq!(p_6bit.leading_skip, 2);

    // 2. P0-3 & P0-23: End-of-document final partial byte zero-pads via BitWriter::flush (0xA0 for 0b101).
    let mut sb_end = SchemaBuilder::new();
    // 3-bit unsigned integer with explicit `fillByte=0x5A`; EOF flush must still zero-pad bits 3..8.
    let end_id = sb_end
        .add_term_with_props(
            dfdl_core::types::QName::local("b3"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("b3"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Configure 1-bit alignment and 3-bit explicit unsigned binary length.
            ResolvedProperties {
                representation: Representation::Binary,
                alignment: 1,
                alignment_units: dfdl_sir::types::AlignmentUnits::Bits,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bits,
                length: Some(3),
                length_prop: Some(DfdlProp::Constant(3)),
                // Non-zero `fillByte` proves EOF flush writes 0-bits rather than `fillByte`.
                fill_byte: 0x5A,
                fill_byte_defined: true,
                ..Default::default()
            },
        )
        .unwrap();
    sb_end.set_root(end_id);
    let end_schema = sb_end.build_semantic().unwrap();
    // Value `0b101` in top 3 MSBF bits followed by 5 zero bits produces `0b1010_0000` == `0xA0`.
    let end_doc =
        dfdl_core::infoset::InfosetDocument::with_root(dfdl_core::infoset::InfosetElement::simple(
            dfdl_core::types::QName::local("b3"),
            ElementState::Value(DfdlValue::UnsignedByte(0b101)),
        ));
    // Unparse into an MSBF writer and confirm trailing bits are 0 rather than fill_byte 0x5A.
    let mut w_end = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // `unparse_document` automatically flushes the partial final byte at EOF.
    UnparserEngine::new(&end_schema, &mut w_end)
        .unparse_document(&end_doc)
        .unwrap();
    // End-of-document trailing EOF bits beyond root element are zero-filled by `BitWriter::flush()`
    // (`fillByte` applies only to framing/unused regions, matching Daffodil TDML).
    assert_eq!(w_end.into_sink().into_vec(), alloc::vec![0xA0]);

    // 3. P0-24: 8-bit signed binary integer rejects 128 without OVC (signed 8-bit max is 127).
    let mut sb_ovc = SchemaBuilder::new();
    // Signed `xs:int` restricted to an 8-bit explicit binary field (`[-128..127]`).
    let i8_id = sb_ovc
        .add_term_with_props(
            dfdl_core::types::QName::local("s8"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("s8"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Explicit 8-bit binary integer field width.
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bits,
                length: Some(8),
                length_prop: Some(DfdlProp::Constant(8)),
                ..Default::default()
            },
        )
        .unwrap();
    sb_ovc.set_root(i8_id);
    let s8_schema = sb_ovc.build_semantic().unwrap();
    // Value 128 overflows signed 8-bit two's-complement bounds and must fail unparsing.
    let bad_s8_doc =
        dfdl_core::infoset::InfosetDocument::with_root(dfdl_core::infoset::InfosetElement::simple(
            dfdl_core::types::QName::local("s8"),
            ElementState::Value(DfdlValue::Int(128)),
        ));
    // Assert unparse returns an error instead of silently truncating 128 to -128.
    let mut w_s8 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Check that `unparse_document` returns Err for out-of-range signed value.
    assert!(UnparserEngine::new(&s8_schema, &mut w_s8)
        .unparse_document(&bad_s8_doc)
        .is_err());

    // 4. P2-1: Non-power-of-2 bytes alignment and bit-unaligned text encoding rejected as SDE;
    // alignmentUnits="bits" permits non-power-of-2 positive integer alignment (e.g. 5).
    let mut ps_pow2 = dfdl_hir::properties::PropertyStore::new();
    // Configure invalid `alignment="3"` with `alignmentUnits="bytes"`.
    let _ = ps_pow2.set_property("alignmentUnits", "bytes");
    let _ = ps_pow2.set_property("alignment", "3");
    // Byte-unit alignment of 3 is not a power of 2 and fails during property resolution.
    let err_pow2 = ps_pow2.to_resolved_properties(None).unwrap_err();
    assert!(err_pow2.message.as_str().contains("power of 2"));

    // Bit-unit alignment of 5 bits is legal because byte power-of-2 restriction only applies to bytes.
    let mut ps_bits5 = dfdl_hir::properties::PropertyStore::new();
    let _ = ps_bits5.set_property("alignmentUnits", "bits");
    let _ = ps_bits5.set_property("alignment", "5");
    // Verify property resolution accepts bit alignment of 5.
    assert!(ps_bits5.to_resolved_properties(None).is_ok());

    // Text elements require encoding-compatible alignment (1 bit fails UTF-8 8-bit minimum).
    let mut sb_bad_text_align = SchemaBuilder::new();
    let bad_txt_id = sb_bad_text_align
        .add_term_with_props(
            dfdl_core::types::QName::local("bad_text"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("bad_text"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Default encoding is UTF-8 (byte-aligned), which conflicts with 1-bit alignment.
            ResolvedProperties {
                representation: Representation::Text,
                alignment: 1,
                alignment_units: dfdl_sir::types::AlignmentUnits::Bits,
                ..Default::default()
            },
        )
        .unwrap();
    sb_bad_text_align.set_root(bad_txt_id);
    // Semantic lowering catches the sub-byte alignment on a byte-aligned text encoding.
    let err_txt = sb_bad_text_align.build_semantic().unwrap_err();
    assert!(err_txt
        .message
        .as_str()
        .contains("encoding specified alignment"));

    // 5. P2-4: HexBinary with fill_byte_defined=false succeeds when exact length, fails when padding needed.
    let mut sb_hex = SchemaBuilder::new();
    // Explicit 2-byte `xs:hexBinary` without an available `fillByte`.
    let hb_id = sb_hex
        .add_term_with_props(
            dfdl_core::types::QName::local("hb"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("hb"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::HexBinary),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Explicit 2-byte length requires padding whenever payload length < 2 bytes.
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                length: Some(2),
                length_prop: Some(DfdlProp::Constant(2)),
                // Omit fillByte to verify exact-length payloads succeed while short payloads fail.
                fill_byte_defined: false,
                ..Default::default()
            },
        )
        .unwrap();
    sb_hex.set_root(hb_id);
    let hb_schema = sb_hex.build_semantic().unwrap();
    // Exact 2-byte payload requires no fill byte and unparses cleanly.
    let exact_hb =
        dfdl_core::infoset::InfosetDocument::with_root(dfdl_core::infoset::InfosetElement::simple(
            dfdl_core::types::QName::local("hb"),
            ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD])),
        ));
    // Verify exact-length HexBinary emits `[0xAB, 0xCD]` without touching fill_byte.
    let mut w_hb_ok = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Exact-length HexBinary bypasses fill-byte lookup completely.
    UnparserEngine::new(&hb_schema, &mut w_hb_ok)
        .unparse_document(&exact_hb)
        .unwrap();
    assert_eq!(w_hb_ok.into_sink().into_vec(), alloc::vec![0xAB, 0xCD]);

    // Short 1-byte payload needs 1 fill byte, which fails because fill_byte_defined is false.
    let short_hb =
        dfdl_core::infoset::InfosetDocument::with_root(dfdl_core::infoset::InfosetElement::simple(
            dfdl_core::types::QName::local("hb"),
            ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xAB])),
        ));
    // Verify unparse fails when padding is needed and no fillByte is configured.
    let mut w_hb_err = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Attempting to pad without a defined fillByte returns SchemaDefinition error.
    assert!(UnparserEngine::new(&hb_schema, &mut w_hb_err)
        .unparse_document(&short_hb)
        .is_err());

    // P0-22: Delimited HexBinary with minLength pads short payloads and allows longer payloads.
    let mut sb_hbd = SchemaBuilder::new();
    // Configure `minLength = 2` and `fillByte = 0x20` on a delimited `xs:hexBinary` element.
    let hbd_id = sb_hbd
        .add_term_with_props(
            dfdl_core::types::QName::local("hbd"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("hbd"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::HexBinary),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Delimited lengthKind with `minLength = 2` pads short values with `fill_byte = 0x20`.
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Delimited,
                fill_byte: 0x20,
                fill_byte_defined: true,
                // `min_length = 2` requires at least 2 bytes even under Delimited lengthKind.
                facets: dfdl_sir::common::SimpleTypeFacets {
                    min_length: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .unwrap();
    sb_hbd.set_root(hbd_id);
    let hbd_schema = sb_hbd.build_semantic().unwrap();
    // 1-byte input [0xAB] pads with fillByte 0x20 up to minLength=2 => [0xAB, 0x20].
    let mut w_hbd_pad = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Unparse 1-byte value and verify 1 padding byte (`0x20`) is appended.
    UnparserEngine::new(&hbd_schema, &mut w_hbd_pad)
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::InfosetElement::simple(
                dfdl_core::types::QName::local("hbd"),
                ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xAB])),
            ),
        ))
        .unwrap();
    assert_eq!(w_hbd_pad.into_sink().into_vec(), alloc::vec![0xAB, 0x20]);
    // 3-byte input [0xAB, 0xCD, 0xEF] already satisfies minLength=2 and emits verbatim.
    let mut w_hbd_long = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Unparse 3-byte value and verify no truncation or extra padding occurs.
    UnparserEngine::new(&hbd_schema, &mut w_hbd_long)
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::InfosetElement::simple(
                dfdl_core::types::QName::local("hbd"),
                ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD, 0xEF])),
            ),
        ))
        .unwrap();
    // Confirm all 3 payload bytes are emitted intact.
    assert_eq!(
        w_hbd_long.into_sink().into_vec(),
        alloc::vec![0xAB, 0xCD, 0xEF]
    );

    // 6. P1-1 & P0-5: Explicit LSBF + BigEndian SDE; fillByte character encoding & lazy representability checks.
    // LSBF is incompatible with bigEndian byteOrder per DFDL §12.1.3.
    let mut ps = dfdl_hir::properties::PropertyStore::new();
    let _ = ps.set_property("bitOrder", "leastSignificantBitFirst");
    let _ = ps.set_property("byteOrder", "bigEndian");
    // Property resolution rejects LSBF + BigEndian directly as an SDE.
    assert!(ps.to_resolved_properties(None).is_err());

    // `%#x20;` (Unicode space U+0020) encodes to EBCDIC space 0x40 under IBM037.
    let mut ps_ebcdic = dfdl_hir::properties::PropertyStore::new();
    let _ = ps_ebcdic.set_property("encoding", "IBM037");
    let _ = ps_ebcdic.set_property("fillByte", "%#x20;");
    // Assert `fill_byte` stores the encoded EBCDIC byte (0x40), not raw ASCII 0x20.
    assert_eq!(
        ps_ebcdic.to_resolved_properties(None).unwrap().fill_byte,
        0x40
    );

    // Multi-byte UTF-16BE cannot supply a single-byte `fillByte` character.
    let mut ps_u16 = dfdl_hir::properties::PropertyStore::new();
    let _ = ps_u16.set_property("encoding", "UTF-16BE");
    let _ = ps_u16.set_property("fillByte", "%#x20;");
    // Multi-byte encoding makes single-byte fillByte ambiguous/invalid at resolution time.
    assert!(ps_u16.to_resolved_properties(None).is_err());

    // `%#x80;` is outside 7-bit US-ASCII; `to_resolved_properties` defers failure until `fill_byte_value` is queried.
    let mut ps_fill = dfdl_hir::properties::PropertyStore::new();
    let _ = ps_fill.set_property("encoding", "US-ASCII");
    let _ = ps_fill.set_property("fillByte", "%#x80;");
    // Property resolution succeeds lazily, then `fill_byte_value` rejects unrepresentable fillByte.
    let p_fill = ps_fill.to_resolved_properties(None).unwrap();
    assert!(crate::framing::fill_byte_value(&p_fill).is_err());
}

/// Regression tests for Category C silent-fallback remediations (`SF-09`, `SF-12`, `SF-14`).
#[test]
fn test_category_c_no_silent_delimiter_calendar_or_pattern_fallbacks() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::DfdlValue;
    use dfdl_sir::common::CompiledDelimiter;

    // SF-09: malformed delimiter entities fail compilation and matching instead of skipping.
    assert!(CompiledDelimiter::try_compile("%NO_SUCH_ENTITY;", &EncodingKind::Utf8).is_err());
    assert!(
        dfdl_kernel::shared::delimiters::try_match_dfdl_string_literal(
            "%NO_SUCH_ENTITY;",
            "x",
            false
        )
        .is_err()
    );
    assert!(dfdl_kernel::shared::delimiters::try_delim_starts_with_char(
        "%NO_SUCH_ENTITY;",
        'x',
        false,
        &EncodingKind::Utf8
    )
    .is_err());

    // SF-12: malformed ISO date / dateTime values error instead of substituting `(2020, 1, 1)` / `(12, 0, 0)`.
    let bad_date = DfdlValue::Date(alloc::string::String::from("not-a-date").into());
    assert_eq!(
        crate::element::text::implicit_calendar_string("not-a-date", &bad_date, None)
            .unwrap_err()
            .kind,
        DFDLErrorKind::Unparse
    );
    let bad_dt = DfdlValue::DateTime(alloc::string::String::from("2024-05-01").into());
    assert_eq!(
        crate::element::text::implicit_calendar_string("2024-05-01", &bad_dt, None)
            .unwrap_err()
            .kind,
        DFDLErrorKind::Unparse
    );
    // Valid `xs:time` still succeeds without a date component.
    let good_time = DfdlValue::Time(alloc::string::String::from("08:15:30Z").into());
    assert!(crate::element::text::implicit_calendar_string("08:15:30Z", &good_time, None).is_ok());

    // SF-12: `ActiveDelimiter::Deferred` suspends escape-scheme child emission.
    use dfdl_core::types::QName;
    use dfdl_hir::ir::{CompiledElement, CompiledType};
    use dfdl_sir::common::{CompiledEscapeScheme, EscapeCharacterPolicy};

    let mut b = SchemaBuilder::new();
    let e_id = b
        .add_term(
            QName::local("e"),
            TermKind::Element(CompiledElement {
                name: QName::local("e"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b.set_root(e_id);
    let sch = b.build_semantic().unwrap();
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser = UnparserEngine::new(&sch, &mut writer);
    unparser
        .active_delimiters
        .push(crate::ActiveDelimiter::Deferred {
            prop_name: "terminator",
        });
    let scheme = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeCharacter,
        escape_character: Some(alloc::string::String::from("/")),
        escape_escape_character: Some(alloc::string::String::from("/")),
        escape_block_start: None,
        escape_block_end: None,
        extra_escaped_characters: alloc::vec![],
        escape_character_policy: EscapeCharacterPolicy::All,
        generate_escape_block: GenerateEscapeBlock::WhenNeeded,
        escape_character_ast: None,
        escape_escape_character_ast: None,
    };
    let esc_err = unparser
        .apply_escape_scheme_with_delims("a,b", &scheme, true, Some(&EncodingKind::Utf8))
        .unwrap_err();
    assert!(esc_err.is_suspension_retryable());

    // SF-14: `try_resolve_compiled_pattern` rejects malformed raw number patterns (unclosed quote).
    assert!(
        dfdl_kernel::shared::numbers::try_resolve_compiled_pattern(Some("0'unclosed"), None)
            .is_err()
    );

    // SF-14: `dfdlx:currentPosition` validates unit before stream check and rejects >1 args.
    let root_path = dfdl_core::types::InfosetPath::parse("/r");
    let ctx = dfdl_expression::ExprContext::new(None, &root_path, &[]);
    assert_eq!(
        dfdl_expression::eval_expr(
            &dfdl_core::expr::parse_expr("dfdlx:currentPosition('bad')").unwrap(),
            &mut dfdl_expression::ExprContext::new(None, &root_path, &[])
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );
    assert_eq!(
        dfdl_expression::eval_expr(
            &dfdl_core::expr::parse_expr("dfdlx:currentPosition('bytes')").unwrap(),
            &mut dfdl_expression::ExprContext::new(None, &root_path, &[])
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );
    let _ = ctx;
}
