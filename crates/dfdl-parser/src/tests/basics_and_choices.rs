//! Unit and integration-style tests for core DFDL 1.0 parser engine primitives,
//! choice dispatch, backtracking, and expression evaluation.
//!
//! # Purpose and Architecture Role
//!
//! This test module lives under `crate::tests` and exercises the
//! foundational behaviors of `ParserEngine`, `BitReader`, `InfosetBuilder`, and the
//! scalar/calendar/delimiter parser helpers. Every schema-driven test constructs an
//! in-memory `SemanticSchema` using `SchemaBuilder` (bypassing XML Schema text parsing)
//! so that parser semantics, property resolution, and runtime failure modes can be tested
//! in isolation.
//!
//! # Key Areas Covered
//!
//! - **Bit-level binary decoding and rollback**: two's-complement sign extension,
//!   little-endian integer decoding, `BitReader` unaligned bit-offset checkpoints,
//!   `bitOrder` restoration, and byte-boundary enforcement on `bitOrder` switches.
//! - **Length evaluation and representation**: `lengthKind="explicit"` with
//!   `lengthUnits="bits"`, `lengthKind="implicit"` ignoring explicit `length` properties,
//!   and `lengthKind="delimited"` ignoring explicit `length` properties.
//! - **Scalar and calendar parsing**: flexible vs. strict ICU-pattern numeric parsing,
//!   special IEEE 754 floats (`NaN`, `INF`), localized decimal/grouping separators, and
//!   binary millisecond calendar bounds (`maxValidYear` and 64-bit upper bounds).
//! - **Delimiters and entities**: DFDL percent-entity parsing (`%SP;`) and
//!   `SchemaDefinition` error enforcement for unknown entities or raw control characters.
//! - **Value calculation (`dfdl:inputValueCalc`) and coercion**: type/range/signedness
//!   coercion rules, `minInclusive` facets, date parsing, `hexBinary` validation, and
//!   bypassing sequence separators for calculated elements.
//! - **Sequences, choices, and Points of Uncertainty (PoUs)**: `trailingEmptyStrict`
//!   separator suppression, unordered sequence infoset reordering, `choiceDispatchKey`
//!   branch dispatch, discriminator-before-assert locking, sequence discriminators on
//!   failed bodies, variable rollback across tentative branches, `setVariable` before
//!   dynamic `encoding`, and `newVariableInstance` failure recovery.
//! - **Expression evaluation parity**: differential testing between the fast-path
//!   evaluator and the general XPath 2.0 AST evaluator for `occursCount`, `length`,
//!   `choiceDispatchKey`, named axes, past-root navigation, namespace binding, and
//!   Clark-notation paths.
//!
//! # Invariants Verified
//!
//! - Unaligned `BitReader` checkpoints preserve both exact `BitPosition` (in bits) and
//!   the active `BitOrder`.
//! - `dfdl:bitOrder` transitions are rejected unless the parser is currently aligned on
//!   an 8-bit byte boundary.
//! - Tentative branch rollbacks restore both `BitReader` position, `delim_encoding`,
//!   and scoped DFDL variable bindings.
//! - Fast-path and general expression evaluation produce identical `InfosetDocument`
//!   trees or identical `(DFDLErrorKind, Option<DFDLErrorCode>)` pairs.
//!
//! # Schema Construction & Execution Pattern
//!
//! ```text
//! SchemaBuilder::new()
//!   ├── define_variable(...)           -- register global DFDL variables
//!   ├── add_term_with_props(...)       -- register Elements, Sequences, Choices
//!   ├── set_root(root_id)              -- designate document root element
//!   └── build_semantic()               -- resolve QNames, facets, constant expressions
//!         │
//!         ▼
//! SliceByteSource::new(&bytes) -> BitReader::new(...) -> ParserEngine::new(&schema, &mut reader)
//!   ├── parse_document()               -- full document parse from root element
//!   └── parse_term(node_id, &mut bld)  -- targeted sub-tree parse for unit isolation
//! ```
//!
//! # Test Inventory
//!
//! - **Binary & BitReader framing**: `test_sign_extend_helper`,
//!   `test_binary_value_little_endian`, `test_unaligned_bitreader_rollback`,
//!   `test_bit_order_byte_boundary_enforcement`, `test_bitreader_checkpoint_restores_bit_order`.
//! - **Length & Representation**: `test_text_value_bits_length_units`,
//!   `test_binary_implicit_length_ignores_props_length`,
//!   `test_text_delimited_ignores_explicit_length`.
//! - **Scalars, Delimiters & Calendars**: `test_flexible_scalar_parsing_helpers`,
//!   `test_other_parse_errors_cluster_resolution`,
//!   `test_expected_error_not_raised_cluster_resolution`,
//!   `test_binary_calendar_milliseconds_and_bounds`.
//! - **`inputValueCalc` & Sequences**: `test_ivc_value_range_coercion_and_signedness`,
//!   `test_trailing_empty_strict_rejection`, `test_unordered_sequence_parsing_and_reordering`,
//!   `test_input_value_calc_bypasses_sequence_separators`.
//! - **Choices, PoUs, Statements & Expressions**: `test_choice_direct_dispatch_and_errors`,
//!   `test_discrim_before_assert_does_not_backtrack`,
//!   `test_sequence_discriminator_runs_on_failed_body`,
//!   `test_tentative_non_element_sequence_rollback_restores_variables`,
//!   `test_decimal_div_in_occurs_count_and_length`,
//!   `test_wave_pu13_pou_statements_and_backtracking`,
//!   `test_differential_fast_path_vs_general_eval_choice_dispatch_and_occurs_count`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL String Literals and Character Entities
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) — Assert Statements
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) — Discriminator Statements
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable Statements (`setVariable`, `newVariableInstance`)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Points of Uncertainty and Speculative Parsing
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Framing, Alignment, and `bitOrder`
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length Properties (`explicit`, `implicit`, `delimited`)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Text Number Representation
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary Number Representation
//! - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) — Binary Calendar Representation
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) — Sequence Groups and Separator Suppression
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — Choice Direct Dispatch (`choiceDispatchKey`, `choiceBranchKey`)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Calculated Value Properties (`inputValueCalc`)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — DFDL Expression Language
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Arithmetic and Path Semantics
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Built-in Primitive and Derived Datatypes

use super::*;

    /// Verifies that `sign_extend` correctly extends two's-complement bit patterns
    /// of arbitrary bit widths into signed 64-bit integers.
    ///
    /// # Bit-Width Extension Semantics
    ///
    /// ```text
    /// width = 4:  0b1111 (bit 3 = 1) -> sign-extended 64-bit = -1
    ///             0b0011 (bit 3 = 0) -> zero-extended 64-bit =  3
    /// width = 8:  0x80   (bit 7 = 1) -> sign-extended 64-bit = -128
    ///             0x7F   (bit 7 = 0) -> zero-extended 64-bit =  127
    /// ```
    ///
    /// # Behavior Checked
    ///
    /// - 4-bit negative value `0b1111` (MSB set) sign-extends to `-1`.
    /// - 4-bit positive value `0b0011` (MSB clear) remains `3`.
    /// - 8-bit negative value `0x80` (minimum signed byte) sign-extends to `-128`.
    /// - 8-bit positive value `0x7F` (maximum signed byte) remains `127`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Twos-complement binary integers
    ///
    /// # Assertions
    ///
    /// - `sign_extend(0b1111, 4) == -1` and `sign_extend(0b0011, 4) == 3`.
    /// - `sign_extend(0x80, 8) == -128` and `sign_extend(0x7F, 8) == 127`.
    #[test]
    fn test_sign_extend_helper() {
        // 4-bit boundary cases:
        // Bit 3 (mask 0b1000) is the sign bit for width = 4.
        // 0b1111 has sign bit set -> upper 60 bits become 1s -> -1i64.
        assert_eq!(sign_extend(0b1111, 4), -1);
        // 0b0011 has sign bit clear -> upper 60 bits remain 0 -> +3i64.
        assert_eq!(sign_extend(0b0011, 4), 3);

        // 8-bit signed boundary cases:
        // 0x80 (0b1000_0000) has bit 7 set -> i8::MIN (-128).
        assert_eq!(sign_extend(0x80, 8), -128);
        // 0x7F (0b0111_1111) has bit 7 clear -> i8::MAX (127).
        assert_eq!(sign_extend(0x7F, 8), 127);
    }

    /// Verifies that `ParserEngine::parse_binary_value` decodes a 32-bit signed `xs:int`
    /// in little-endian byte order (`ByteOrder::LittleEndian`).
    ///
    /// # Wire Layout
    ///
    /// ```text
    /// Byte offset:  [0]    [1]    [2]    [3]
    /// Wire bytes:   0x78   0x56   0x34   0x12   (LSB first)
    /// Decoded int:  0x12345678
    /// ```
    ///
    /// # Setup and Input
    ///
    /// Feeds bytes `[0x78, 0x56, 0x34, 0x12]` into a `BitReader` configured with
    /// `MostSignificantBitFirst` bit order and `LittleEndian` byte order, expecting
    /// the decoded `DfdlValue::Int` to equal `0x12345678`.
    ///
    /// # Edge Cases & Units
    ///
    /// - `ByteOrder::LittleEndian` reverses byte significance across the 4-byte boundary
    ///   while `BitOrder::MostSignificantBitFirst` preserves bit order within each byte.
    /// - Passing `None` for `dynamic_len` exercises `DfdlSimpleType::Int`'s implicit
    ///   32-bit (4-byte) binary width rather than an explicit length expression.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — `byteOrder` framing property
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary `xs:int` implicit 4-byte representation
    ///
    /// # Assertions
    ///
    /// - `parse_binary_value(DfdlSimpleType::Int, &props, None)` returns
    ///   `DfdlValue::Int(0x12345678)` from wire bytes `[0x78, 0x56, 0x34, 0x12]`.
    #[test]
    fn test_binary_value_little_endian() {
        // Arrange: 4 little-endian bytes [LSB=0x78, 0x56, 0x34, MSB=0x12] -> 0x12345678.
        let bytes = [0x78, 0x56, 0x34, 0x12];
        // Wrap slice in an in-memory `SliceByteSource` for bit-level reading.
        let src = SliceByteSource::new(&bytes);
        // Initialize BitReader with MSB-first bit order and LittleEndian byte order.
        let mut reader = BitReader::new(
            src,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        // Minimal schema provides context required to construct `ParserEngine`.
        let schema = dummy_schema();
        let mut engine = ParserEngine::new(&schema, &mut reader);

        // Configure binary little-endian representation without explicit length.
        // Passing `None` as dynamic_len uses `xs:int`'s implicit 32-bit width.
        let mut props = ResolvedProperties::default();
        props.byte_order = ByteOrder::LittleEndian;
        props.representation = Representation::Binary;

        // Act: decode 32-bit signed integer directly from the bit stream.
        let val = engine
            .parse_binary_value(DfdlSimpleType::Int, &props, None)
            .unwrap();
        // Assert: byte-swapped value matches 0x12345678.
        assert_eq!(val, DfdlValue::Int(0x12345678));
    }

    /// Verifies that `BitReader::checkpoint` and `BitReader::rollback` accurately restore
    /// sub-byte bit positions across byte boundaries.
    ///
    /// # Bit-Stream Trace
    ///
    /// ```text
    /// Bytes:        [0xAA]      [0xBB]      [0xCC]
    /// Bit offsets:  0..5   -> checkpoint at BitPosition(5)
    ///               5..13  -> val1 = read_bits(8)
    ///               rollback(cp) -> position returns to BitPosition(5)
    ///               5..13  -> val2 = read_bits(8) == val1
    /// ```
    ///
    /// # Invariants Checked
    ///
    /// - Consuming 5 bits leaves `checkpoint.bit_position` at bit offset `5` (0-based).
    /// - Reading an 8-bit unaligned slice (spanning bits 5..13 across bytes 0 and 1),
    ///   rolling back to the checkpoint, and re-reading 8 bits produces the exact same
    ///   value.
    ///
    /// # Bit-Position Accounting
    ///
    /// - `cp.bit_position.0` tracks 0-based bit offsets from the start of the byte source.
    /// - `BitReader::rollback` must restore both the byte cursor and the intra-byte
    ///   sub-byte bit accumulator so `val1 == val2` holds across byte boundaries.
    ///
    /// # Assertions
    ///
    /// - `cp.bit_position.0 == 5` immediately after `read_bits(5)`.
    /// - `rollback(cp).is_ok()` succeeds without error.
    /// - `val1 == val2` proves bit-exact stream rewind across the byte 0 / byte 1 boundary.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Backtracking across Points of Uncertainty
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Bit-level stream positioning
    #[test]
    fn test_unaligned_bitreader_rollback() {
        // Arrange: 3-byte buffer (24 bits) read in MSB-first, big-endian order.
        let bytes = [0xAA, 0xBB, 0xCC];
        let src = SliceByteSource::new(&bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Advance 5 bits so the stream sits mid-byte at 0-based bit offset 5.
        let _ = reader.read_bits(5).unwrap();
        // Capture checkpoint and verify the bit position matches bit offset 5.
        let cp = reader.checkpoint();
        assert_eq!(cp.bit_position.0, 5);

        // Act: read 8 bits spanning bits [5..13) across bytes 0 and 1.
        let val1 = reader.read_bits(8).unwrap();
        // Roll back to bit offset 5; must succeed and restore sub-byte bit buffer state.
        assert!(reader.rollback(cp).is_ok());
        // Re-read the exact same 8 bits [5..13) after rollback.
        let val2 = reader.read_bits(8).unwrap();

        // Assert: both unaligned reads yield identical bit patterns.
        assert_eq!(val1, val2);
    }

    /// Verifies that `ParserEngine::evaluate_length_property` and `parse_text_value`
    /// honor `lengthKind="explicit"` with `lengthUnits="bits"` for `xs:string`.
    ///
    /// # Unit Conversion
    ///
    /// ```text
    /// Input:        b"HELLO WORLD" (88 bits / 11 bytes)
    /// length:       40 bits (lengthUnits = Bits) = 5 bytes
    /// Parsed text:  "HELLO" (bits [0..40))
    /// ```
    ///
    /// # Behavior Checked
    ///
    /// When `length` is `40` and `lengthUnits` is `Bits`, `evaluate_length_property`
    /// produces the bit-based length corresponding to 5 UTF-8/ASCII bytes, decoding the
    /// prefix `"HELLO"` from `"HELLO WORLD"`.
    ///
    /// # Property Configuration & Assertions
    ///
    /// - `representation = Representation::Text`
    /// - `length_kind = LengthKind::Explicit`, `length_units = LengthUnits::Bits`, `length = Some(40)`
    /// - Asserts `parse_text_value` yields `DfdlValue::String("HELLO")`, leaving `" WORLD"`
    ///   unparsed in the `BitReader`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `lengthKind` and `lengthUnits`
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) — Explicit length semantics
    #[test]
    fn test_text_value_bits_length_units() {
        // Arrange: 11-byte ASCII input; only the first 40 bits (5 bytes) should be consumed.
        let bytes = b"HELLO WORLD";
        let src = SliceByteSource::new(bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let schema = dummy_schema();
        let mut engine = ParserEngine::new(&schema, &mut reader);

        // Configure text xs:string with explicit length measured in bits rather than bytes/chars.
        let mut props = ResolvedProperties::default();
        // Text representation decodes raw bytes into UTF-8 string characters.
        props.representation = Representation::Text;
        // `LengthKind::Explicit` instructs `evaluate_length_property` to read `props.length`.
        props.length_kind = dfdl_core::schema::types::LengthKind::Explicit;
        // `LengthUnits::Bits` scales the explicit length `40` by 1/8 byte per bit (5 bytes).
        props.length_units = dfdl_core::schema::types::LengthUnits::Bits;
        props.length = Some(40); // 40 bits = 5 bytes ("HELLO")

        // Act: evaluate explicit length (converting bit length cleanly) using an empty infoset context.
        let builder = InfosetBuilder::new();
        let dynamic_len = engine
            .evaluate_length_property(&props, None, &builder)
            .unwrap();
        // Parse the text string using the evaluated length.
        let val = engine
            .parse_text_value(DfdlSimpleType::String, &props, dynamic_len, &builder, None)
            .unwrap();

        // Assert: only the 5-byte prefix "HELLO" is decoded; " WORLD" remains unconsumed.
        assert_eq!(val, DfdlValue::String(String::from("HELLO")));
    }

    /// Verifies that `lengthKind="implicit"` causes `evaluate_length_property` to ignore
    /// any leftover `props.length` value and return `None`.
    ///
    /// # Property Precedence
    ///
    /// ```text
    /// lengthKind = Implicit, length = Some(4) -> evaluate_length_property() == None
    /// Type = xs:byte (implicit width = 1 byte) -> reads [0x7F] = 127 (ignores [0xAA, 0xBB, 0xCC])
    /// ```
    ///
    /// # Behavior Checked
    ///
    /// Even when `props.length = Some(4)` is present on a `ResolvedProperties` instance,
    /// `lengthKind="implicit"` instructs `parse_binary_value` to use the datatype's fixed
    /// implicit width (1 byte for `xs:byte`), reading `0x7F` (`127`) instead of 4 bytes.
    ///
    /// # Property Configuration & Assertions
    ///
    /// - `representation = Representation::Binary`, `length_kind = LengthKind::Implicit`
    /// - Stale `props.length = Some(4)` must not override `xs:byte`'s implicit 1-byte size.
    /// - Asserts `evaluate_length_property(...) == None` and decoded value is `DfdlValue::Byte(127)`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `lengthKind` selection rules
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Implicit length for binary `xs:byte`
    #[test]
    fn test_binary_implicit_length_ignores_props_length() {
        // Arrange: 4-byte stream where only byte 0 (0x7F = 127) belongs to xs:byte.
        let bytes = [0x7F, 0xAA, 0xBB, 0xCC];
        let src = SliceByteSource::new(&bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let schema = dummy_schema();
        let mut engine = ParserEngine::new(&schema, &mut reader);

        // Configure binary implicit lengthKind alongside a stale/conflicting `length = Some(4)`.
        let mut props = ResolvedProperties::default();
        // Binary representation selects fixed-width integer decoding for `xs:byte`.
        props.representation = Representation::Binary;
        // `LengthKind::Implicit` tells the parser to ignore `props.length` completely.
        props.length_kind = dfdl_core::schema::types::LengthKind::Implicit;
        // Under DFDL 1.0 §12.3.4, `length` is only consulted when `lengthKind="explicit"`.
        props.length = Some(4);

        // Act: `evaluate_length_property` must return `None` for `LengthKind::Implicit`.
        let dynamic_len = engine
            .evaluate_length_property(&props, None, &InfosetBuilder::new())
            .unwrap();
        assert_eq!(dynamic_len, None);

        // Parse `xs:byte`, which implicitly consumes exactly 1 byte (8 bits).
        let val = engine
            .parse_binary_value(DfdlSimpleType::Byte, &props, dynamic_len)
            .unwrap();
        // Assert: decoded value is 127 (0x7F), proving the remaining 3 bytes were untouched.
        assert_eq!(val, DfdlValue::Byte(127));
    }

    /// Verifies that `lengthKind="delimited"` ignores any `props.length` value and
    /// scans up to the enclosing delimiter (`","`).
    ///
    /// # Delimiter Scanning Behavior
    ///
    /// ```text
    /// Input:        b"123,456"
    /// lengthKind:   Delimited (separator = ",", stale length = Some(100))
    /// Result:       evaluate_length_property() == None, value == Int(123)
    /// ```
    ///
    /// # Behavior Checked
    ///
    /// With `props.length = Some(100)` and `separator_prop = Some(",")`,
    /// `evaluate_length_property` returns `None`, and `parse_text_value` stops at the
    /// comma in `"123,456"` to parse `DfdlValue::Int(123)`.
    ///
    /// # Property Configuration & Assertions
    ///
    /// - `representation = Representation::Text`, `length_kind = LengthKind::Delimited`
    /// - `separator_prop = Some(",")` overrides stale `length = Some(100)`.
    /// - Asserts `evaluate_length_property(...) == None` and decoded value is `DfdlValue::Int(123)`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `lengthKind` precedence
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) — Delimited length scanning
    #[test]
    fn test_text_delimited_ignores_explicit_length() {
        // Arrange: comma-delimited integers with an irrelevant explicit length=100.
        let bytes = b"123,456";
        let src = SliceByteSource::new(bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let schema = dummy_schema();
        let mut engine = ParserEngine::new(&schema, &mut reader);

        // Configure delimited text parsing with "," separator and conflicting length=100.
        let mut props = ResolvedProperties::default();
        // Text representation parses decimal digits up to the enclosing separator.
        props.representation = Representation::Text;
        // `LengthKind::Delimited` uses delimiter scanning instead of fixed byte length.
        props.length_kind = dfdl_core::schema::types::LengthKind::Delimited;
        // Sequence/enclosing separator "," terminates the first token "123".
        props.separator_prop = Some(",".into());
        // `length` must be ignored when `lengthKind="delimited"`.
        props.length = Some(100);

        // Act: `evaluate_length_property` returns `None` for delimited elements.
        let builder = InfosetBuilder::new();
        let dynamic_len = engine
            .evaluate_length_property(&props, None, &builder)
            .unwrap();
        assert_eq!(dynamic_len, None);

        // Parse delimited integer using delimiter scan rather than fixed byte count.
        let val = engine
            .parse_text_value(DfdlSimpleType::Int, &props, dynamic_len, &builder, None)
            .unwrap();

        // Assert: scanning stops at "," and decodes "123" as DfdlValue::Int(123).
        assert_eq!(val, DfdlValue::Int(123));
    }

    /// Verifies flexible and strict text scalar parsing helpers for integers, unsigned
    /// integers, booleans, and ICU-patterned numbers.
    ///
    /// # Strict vs. Flexible Matrix
    ///
    /// ```text
    /// Helper                    Input          Pattern                Expected
    /// parse_flexible_int_i64    "+123"/"0x10"  N/A                    Some(123)/Some(16)
    /// parse_flexible_bool       "YES" / "0"    N/A                    Some(true)/Some(false)
    /// parse_strict_int_i64      "1,234.00"     "#,##0.00;(#,##0.00)"  Some(1234)
    /// parse_strict_int_i64      "(1,234.00)"   "#,##0.00;(#,##0.00)"  Some(-1234)
    /// parse_strict_int_i64      "-1,234.00"    "#,##0.00;(#,##0.00)"  None (wrong neg affix)
    /// parse_strict_int_i64      "12,34.00"     "#,##0.00;(#,##0.00)"  None (bad group size)
    /// parse_strict_int_i64      "0x12"         None                   None (non-decimal)
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Properties Common to Text Representation
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) — `textNumberPattern` and `textNumberCheckPolicy`
    ///
    /// # Parameters Passed to `parse_strict_int_i64`
    ///
    /// - `decimal_sep = "."`, `grouping_sep = ","`, `pattern = Some("#,##0.00;(#,##0.00)")`,
    ///   `rounding = None`, and `trim_kind = TextTrimKind::None`.
    #[test]
    fn test_flexible_scalar_parsing_helpers() {
        // Flexible integer parsing strips leading '+', leading zeros, grouping commas,
        // currency symbols, hex prefixes, and trailing zero fractional digits.
        // Leading '+' sign is accepted.
        assert_eq!(parse_flexible_int_i64("+123"), Some(123));
        // Leading zeros do not trigger octal interpretation.
        assert_eq!(parse_flexible_int_i64("00123"), Some(123));
        // Standard US grouping commas are stripped.
        assert_eq!(parse_flexible_int_i64("1,234"), Some(1234));
        // Leading currency symbol '$' is tolerated in flexible mode.
        assert_eq!(parse_flexible_int_i64("$50"), Some(50));
        // Hexadecimal '0x' prefix parses base-16 integer.
        assert_eq!(parse_flexible_int_i64("0x10"), Some(16));
        // Zero-valued fractional suffix '.00' coerces losslessly to integer 42.
        assert_eq!(parse_flexible_int_i64("42.00"), Some(42));
        // Flexible unsigned integer and boolean ("YES" -> true, "0" -> false) checks.
        assert_eq!(parse_flexible_uint_u64("+100"), Some(100));
        // Case-insensitive human-readable boolean tokens ("YES") map to true.
        assert_eq!(parse_flexible_bool("YES"), Some(true));
        // Numeric boolean token "0" maps to false.
        assert_eq!(parse_flexible_bool("0"), Some(false));

        // Strict ICU pattern:
        // - Positive subpattern: `#,##0.00` (3-digit grouping, 2 mandatory fraction digits).
        // - Negative subpattern: `(#,##0.00)` (accounting parentheses instead of '-').
        let strict_pattern = Some("#,##0.00;(#,##0.00)");
        // Positive match with valid 3-digit grouping and ".00" fraction.
        assert_eq!(
            parse_strict_int_i64("1,234.00", strict_pattern, ".", ",", None, dfdl_core::schema::types::TextTrimKind::None),
            Some(1234)
        );
        // Parentheses match the negative subpattern and negate the parsed integer.
        assert_eq!(
            parse_strict_int_i64("(1,234.00)", strict_pattern, ".", ",", None, dfdl_core::schema::types::TextTrimKind::None),
            Some(-1234)
        );
        // Leading '-' does not match the parenthesized negative subpattern -> rejected.
        assert_eq!(
            parse_strict_int_i64("-1,234.00", strict_pattern, ".", ",", None, dfdl_core::schema::types::TextTrimKind::None),
            None
        );
        // Grouping size mismatch (2 digits after comma instead of 3) must fail strict check.
        assert_eq!(
            parse_strict_int_i64("12,34.00", strict_pattern, ".", ",", None, dfdl_core::schema::types::TextTrimKind::None),
            None
        );
        // Hexadecimal notation ("0x12") is rejected by strict decimal integer parsing.
        assert_eq!(parse_strict_int_i64("0x12", None, ".", ",", None, dfdl_core::schema::types::TextTrimKind::None), None);
    }

    /// Verifies special floating-point literals (`NaN`, `INF`, `Infinity`, `-INF`,
    /// `-Infinity`) and locale-specific decimal/grouping separators in `parse_flexible_f64`
    /// and `parse_strict_f64`.
    ///
    /// # Cases Checked
    ///
    /// - `parse_flexible_f64`: `"NaN"` (`.is_nan()`), `"INF"` / `"+Infinity"`
    ///   (`f64::INFINITY`), and `"-INF"` / `"-Infinity"` (`f64::NEG_INFINITY`).
    /// - `parse_strict_f64`: `"NaN"`, `"Infinity"`, `"-INF"` with US separators (`"."`, `","`),
    ///   plus European-formatted `"1.234,56"` with decimal `","` and grouping `"."` yielding
    ///   `1234.56`.
    ///
    /// # Separator Parameters
    ///
    /// - Default US/standard parameters pass `decimal_sep = "."` and `grouping_sep = ","`.
    /// - Localized European parameters pass `decimal_sep = ","` and `grouping_sep = "."`
    ///   with `TextTrimKind::None` (`Default::default()`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — `textStandardInfinityRep`, `textStandardNaNRep`, and separator properties
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `xs:float` and `xs:double` lexical space
    #[test]
    fn test_other_parse_errors_cluster_resolution() {
        // Flexible float parsing handles IEEE 754 special lexical tokens:
        // "NaN", "INF", "+Infinity", "-INF", and "-Infinity".
        // IEEE 754 Not-a-Number literal.
        assert!(parse_flexible_f64("NaN").unwrap().is_nan());
        // Abbreviated positive infinity ("INF").
        assert_eq!(parse_flexible_f64("INF"), Some(f64::INFINITY));
        // Explicit '+' sign with spelled-out "Infinity".
        assert_eq!(parse_flexible_f64("+Infinity"), Some(f64::INFINITY));
        // Abbreviated negative infinity ("-INF").
        assert_eq!(parse_flexible_f64("-INF"), Some(f64::NEG_INFINITY));
        // Spelled-out negative infinity ("-Infinity").
        assert_eq!(parse_flexible_f64("-Infinity"), Some(f64::NEG_INFINITY));

        // Strict float parsing with default separators (decimal=".", grouping=",")
        // also recognizes NaN, Infinity, and -INF.
        // Strict mode preserves special float token handling even without a custom pattern.
        assert!(parse_strict_f64("NaN", None, ".", ",", Default::default()).unwrap().is_nan());
        // Spelled-out positive infinity in strict mode.
        assert_eq!(
            parse_strict_f64("Infinity", None, ".", ",", Default::default()),
            Some(f64::INFINITY)
        );
        // Abbreviated negative infinity in strict mode.
        assert_eq!(
            parse_strict_f64("-INF", None, ".", ",", Default::default()),
            Some(f64::NEG_INFINITY)
        );
        // European locale separators: decimal=",", grouping="." turns "1.234,56" into 1234.56.
        assert_eq!(parse_strict_f64("1.234,56", None, ",", ".", Default::default()), Some(1234.56));
    }

    /// Verifies that invalid DFDL character entities and raw XML/control characters in
    /// delimiter properties raise `DFDLErrorKind::SchemaDefinition`, while valid DFDL
    /// entities (`%SP;`) decode to their corresponding `DelimToken`.
    ///
    /// # Validation Rules Checked
    ///
    /// - Unknown percent-entity `%INVALID;` in `parse_single_delim_tokens` must fail at
    ///   schema definition time (`DFDLErrorKind::SchemaDefinition`), not parse time.
    /// - Unescaped ASCII control character `0x01` inside `initiator` must fail
    ///   `PropertyStore::validate_property_entities` with `DFDLErrorKind::SchemaDefinition`.
    /// - Well-formed DFDL entity `%SP;` resolves cleanly to `vec![DelimToken::SP]`.
    ///
    /// # Error Classification
    ///
    /// - Both malformed percent syntax and unescaped raw control bytes in delimiter
    ///   properties are static schema errors (`DFDLErrorKind::SchemaDefinition`), ensuring
    ///   they cannot be silently swallowed as backtrackable parse errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL String Literals
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL Character Entities (`%SP;`, etc.)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiter framing properties
    ///
    /// # Assertions
    ///
    /// - `parse_single_delim_tokens("%INVALID;")` returns `DFDLErrorKind::SchemaDefinition`.
    /// - `PropertyStore::validate_property_entities()` rejects `"\x01BAD"` with
    ///   `DFDLErrorKind::SchemaDefinition`.
    /// - `parse_single_delim_tokens("%SP;")` returns `vec![DelimToken::SP]`.
    #[test]
    fn test_expected_error_not_raised_cluster_resolution() {
        // 1. Invalid DFDL percent entity syntax (`%INVALID;`) must raise SchemaDefinition error.
        let err1 = parse_single_delim_tokens("%INVALID;");
        assert!(err1.is_err());
        assert_eq!(err1.unwrap_err().kind, DFDLErrorKind::SchemaDefinition);

        // 2. Raw control characters (0x01) in a delimiter property are forbidden by DFDL
        // (must use %SOH; or %#x01; instead) and raise SchemaDefinition during entity validation.
        let mut props = dfdl_hir::properties::PropertyStore::new();
        props.set_property("initiator", "\x01BAD").unwrap();
        let res = props.validate_property_entities();
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind, DFDLErrorKind::SchemaDefinition);

        // 3. Valid DFDL entity percent sequences (`%SP;`) parse into `DelimToken::SP`.
        let tokens = parse_single_delim_tokens("%SP;").unwrap();
        assert_eq!(tokens, vec![DelimToken::SP]);
    }

    /// Verifies `coerce_and_validate_ivc_value` across `dfdl:inputValueCalc` result types,
    /// signedness constraints, integer width bounds, XSD facets, calendar formats,
    /// decimal-to-float conversions, and `xs:hexBinary` parsing.
    ///
    /// # Coercion Matrix
    ///
    /// ```text
    /// Source Value           Target Type           Outcome
    /// Long(42)               Int                   Ok(Int(42))
    /// Long(-1) / "-1"/"-5"   Unsigned*             Err("must match in signedness")
    /// Long(32768/128/65537)  Short/Byte/UShort     Err("out of range")
    /// Long(-30) / Int(-30)   NonNegativeInteger    Err("Cannot convert") [minInclusive=0]
    /// String("Wday, ...")    Date                  Err("Failed to parse xs:date")
    /// Int/Long(123)          Decimal               Ok(Decimal("123"))
    /// Decimal("invalid")     Float / Double        Err("out of range")
    /// String("999...")       Int..UnsignedByte     Err("out of range")
    /// String("42")           Int..UnsignedByte     Ok(<T>(42))
    /// String("DEADBEEF")     HexBinary             Ok([0xDE, 0xAD, 0xBE, 0xEF])
    /// String("ODD")          HexBinary             Err (odd nibble count)
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) — Simple Types and Facets
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:inputValueCalc`
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — Expression Type Coercion Rules
    ///
    /// # Diagnostic & Facet Checks
    ///
    /// - Signed-to-unsigned negative inputs (`-1`, `-5`) always fail with
    ///   `"must match in signedness"` before range checks.
    /// - Overflowing literals fail with `"out of range"` naming the target XSD type.
    /// - `minInclusive="0"` on `xs:nonNegativeInteger` rejects `-30i64` and `-30i32`
    ///   with `"Cannot convert"`.
    /// - `xs:date` requires ISO-8601 lexical syntax; RFC-style strings fail with
    ///   `"Failed to parse xs:date"`.
    #[test]
    fn test_ivc_value_range_coercion_and_signedness() {
        let def_props = ResolvedProperties::default();

        // Valid signed narrowing: Long(42) fits within xs:int range [i32::MIN, i32::MAX].
        let res_ok = coerce_and_validate_ivc_value(&DfdlValue::Long(42), &DfdlSimpleType::Int, &def_props);
        assert_eq!(res_ok.unwrap(), DfdlValue::Int(42));

        // Signedness check: negative Long(-1) cannot coerce to unsigned xs:unsignedInt.
        let res_err =
            coerce_and_validate_ivc_value(&DfdlValue::Long(-1), &DfdlSimpleType::UnsignedInt, &def_props);
        // Confirm `coerce_and_validate_ivc_value` returns `Err` for negative-to-unsigned Long(-1).
        assert!(res_err.is_err());
        // Diagnostic must explain the signedness mismatch.
        assert!(res_err
            .unwrap_err()
            .message
            .to_string()
            .contains("must match in signedness"));

        // Range check: Long(32768) exceeds i16::MAX (32767) for xs:short.
        let res_overflow =
            coerce_and_validate_ivc_value(&DfdlValue::Long(32768), &DfdlSimpleType::Short, &def_props);
        // Must fail range validation rather than wrapping to -32768.
        assert!(res_overflow.is_err());
        assert!(res_overflow
            .unwrap_err()
            .message
            .to_string()
            .contains("out of range"));

        // Range check: Long(128) exceeds i8::MAX (127) for xs:byte.
        let res_byte_overflow =
            coerce_and_validate_ivc_value(&DfdlValue::Long(128), &DfdlSimpleType::Byte, &def_props);
        // Must reject 128 rather than truncating to -128i8.
        assert!(res_byte_overflow.is_err());

        // String "-1" cannot coerce to xs:unsignedByte due to signedness mismatch.
        let res_ubyte_neg = coerce_and_validate_ivc_value(
            &DfdlValue::String(alloc::string::String::from("-1")),
            &DfdlSimpleType::UnsignedByte,
            &def_props,
        );
        // Confirm string-to-unsigned coercion also enforces signedness diagnostics.
        assert!(res_ubyte_neg.is_err());
        assert!(res_ubyte_neg
            .unwrap_err()
            .message
            .to_string()
            .contains("must match in signedness"));

        // Range check: Long(65537) exceeds u16::MAX (65535) for xs:unsignedShort.
        let res_ushort_overflow =
            coerce_and_validate_ivc_value(&DfdlValue::Long(65537), &DfdlSimpleType::UnsignedShort, &def_props);
        // Must fail overflow check rather than masking to 1u16.
        assert!(res_ushort_overflow.is_err());

        // Negative value (-30) for xs:nonNegativeInteger with minInclusive="0" is rejected.
        let mut non_neg_props = ResolvedProperties::default();
        // Facet minInclusive="0" enforces non-negativity on the derived integer type.
        non_neg_props.facets.min_inclusive = Some(alloc::string::String::from("0"));
        let res_non_neg = coerce_and_validate_ivc_value(&DfdlValue::Long(-30), &DfdlSimpleType::NonNegativeInteger, &non_neg_props);
        // Assert error and confirm diagnostic reports conversion failure.
        assert!(res_non_neg.is_err());
        assert!(alloc::format!("{}", res_non_neg.unwrap_err()).contains("Cannot convert"));

        // Invalid date string ("Wday, July 10, 1996") fails ISO-8601 xs:date parsing.
        let res_bad_date = coerce_and_validate_ivc_value(
            &DfdlValue::String(alloc::string::String::from("Wday, July 10, 1996")),
            &DfdlSimpleType::Date,
            &def_props,
        );
        // Assert error and verify message identifies `xs:date` parse failure.
        assert!(res_bad_date.is_err());
        assert!(alloc::format!("{}", res_bad_date.unwrap_err()).contains("Failed to parse xs:date"));

        // Int and Long promote losslessly to xs:decimal string representation.
        // Long(123) -> Decimal("123").
        assert_eq!(
            coerce_and_validate_ivc_value(&DfdlValue::Long(123), &DfdlSimpleType::Decimal, &def_props).unwrap(),
            DfdlValue::Decimal("123".into())
        );
        // Int(123) -> Decimal("123").
        assert_eq!(
            coerce_and_validate_ivc_value(&DfdlValue::Int(123), &DfdlSimpleType::Decimal, &def_props).unwrap(),
            DfdlValue::Decimal("123".into())
        );
        // Int(-30) also violates xs:nonNegativeInteger lower bound.
        let res_non_neg_int = coerce_and_validate_ivc_value(&DfdlValue::Int(-30), &DfdlSimpleType::NonNegativeInteger, &non_neg_props);
        // Assert negative Int is rejected with conversion error.
        assert!(res_non_neg_int.is_err());
        assert!(alloc::format!("{}", res_non_neg_int.unwrap_err()).contains("Cannot convert"));

        // Invalid Decimal lexical strings fail coercion to xs:float and xs:double.
        // Malformed decimal "invalid" cannot parse as 32-bit IEEE float.
        let res_bad_flt = coerce_and_validate_ivc_value(&DfdlValue::Decimal("invalid".into()), &DfdlSimpleType::Float, &def_props);
        assert!(res_bad_flt.is_err());
        assert!(alloc::format!("{}", res_bad_flt.unwrap_err()).contains("out of range for xs:float"));

        // Malformed decimal "invalid" cannot parse as 64-bit IEEE double.
        let res_bad_dbl = coerce_and_validate_ivc_value(&DfdlValue::Decimal("invalid".into()), &DfdlSimpleType::Double, &def_props);
        assert!(res_bad_dbl.is_err());
        assert!(alloc::format!("{}", res_bad_dbl.unwrap_err()).contains("out of range for xs:double"));

        // String overflow conversions across signed and unsigned integer widths:
        // xs:int overflow ("999999999999" > i32::MAX = 2_147_483_647).
        let res_overflow_int = coerce_and_validate_ivc_value(&DfdlValue::String("999999999999".into()), &DfdlSimpleType::Int, &def_props);
        // Must fail range check rather than clamping or wrapping.
        assert!(res_overflow_int.is_err());
        assert!(alloc::format!("{}", res_overflow_int.unwrap_err()).contains("out of range for xs:int"));

        // xs:short overflow ("99999" > i16::MAX = 32_767).
        let res_overflow_short = coerce_and_validate_ivc_value(&DfdlValue::String("99999".into()), &DfdlSimpleType::Short, &def_props);
        // Confirm diagnostic names `xs:short`.
        assert!(res_overflow_short.is_err());
        assert!(alloc::format!("{}", res_overflow_short.unwrap_err()).contains("out of range for xs:short"));

        // xs:byte overflow ("999" > i8::MAX = 127).
        let res_overflow_byte = coerce_and_validate_ivc_value(&DfdlValue::String("999".into()), &DfdlSimpleType::Byte, &def_props);
        // Confirm diagnostic names `xs:byte`.
        assert!(res_overflow_byte.is_err());
        assert!(alloc::format!("{}", res_overflow_byte.unwrap_err()).contains("out of range for xs:byte"));

        // xs:unsignedInt overflow ("999999999999" > u32::MAX = 4_294_967_295).
        let res_overflow_uint = coerce_and_validate_ivc_value(&DfdlValue::String("999999999999".into()), &DfdlSimpleType::UnsignedInt, &def_props);
        // Confirm diagnostic names `xs:unsignedInt`.
        assert!(res_overflow_uint.is_err());
        assert!(alloc::format!("{}", res_overflow_uint.unwrap_err()).contains("out of range for xs:unsignedInt"));

        // xs:unsignedShort overflow ("999999" > u16::MAX = 65_535).
        let res_overflow_ushort = coerce_and_validate_ivc_value(&DfdlValue::String("999999".into()), &DfdlSimpleType::UnsignedShort, &def_props);
        // Confirm diagnostic names `xs:unsignedShort`.
        assert!(res_overflow_ushort.is_err());
        assert!(alloc::format!("{}", res_overflow_ushort.unwrap_err()).contains("out of range for xs:unsignedShort"));

        // xs:unsignedByte overflow ("9999" > u8::MAX = 255).
        let res_overflow_ubyte = coerce_and_validate_ivc_value(&DfdlValue::String("9999".into()), &DfdlSimpleType::UnsignedByte, &def_props);
        // Confirm diagnostic names `xs:unsignedByte`.
        assert!(res_overflow_ubyte.is_err());
        assert!(alloc::format!("{}", res_overflow_ubyte.unwrap_err()).contains("out of range for xs:unsignedByte"));

        // Negative string "-5" to UnsignedShort triggers signedness mismatch error.
        let res_neg_ushort = coerce_and_validate_ivc_value(&DfdlValue::String("-5".into()), &DfdlSimpleType::UnsignedShort, &def_props);
        // Signedness validation fires before range check for negative strings.
        assert!(res_neg_ushort.is_err());
        assert!(alloc::format!("{}", res_neg_ushort.unwrap_err()).contains("must match in signedness"));

        // Valid String coercions to all 8 signed/unsigned integer primitive types.
        // Signed 32-bit xs:int ("42" -> i32).
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::Int, &def_props).unwrap(), DfdlValue::Int(42));
        // Signed 64-bit xs:long ("42" -> i64).
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::Long, &def_props).unwrap(), DfdlValue::Long(42));
        // Signed 16-bit xs:short ("42" -> i16).
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::Short, &def_props).unwrap(), DfdlValue::Short(42));
        // Signed 8-bit xs:byte ("42" -> i8).
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::Byte, &def_props).unwrap(), DfdlValue::Byte(42));
        // Unsigned 32-bit xs:unsignedInt ("42" -> u32).
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::UnsignedInt, &def_props).unwrap(), DfdlValue::UnsignedInt(42));
        // Unsigned 64-bit xs:unsignedLong ("42" -> u64).
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::UnsignedLong, &def_props).unwrap(), DfdlValue::UnsignedLong(42));
        // Unsigned 16-bit xs:unsignedShort ("42" -> u16).
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::UnsignedShort, &def_props).unwrap(), DfdlValue::UnsignedShort(42));
        // Unsigned 8-bit xs:unsignedByte ("42" -> u8).
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::UnsignedByte, &def_props).unwrap(), DfdlValue::UnsignedByte(42));

        // HexBinary String coercion: even-length hex ("DEADBEEF") decodes to bytes;
        // odd-length hex ("ODD") is rejected as invalid hexBinary.
        // 8 uppercase hex chars decode to 4 bytes [0xDE, 0xAD, 0xBE, 0xEF].
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("DEADBEEF".into()), &DfdlSimpleType::HexBinary, &def_props).unwrap(), DfdlValue::HexBinary(alloc::vec![0xDE, 0xAD, 0xBE, 0xEF]));
        // 3 chars ("ODD") has an odd nibble count and non-hex characters -> fails validation.
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("ODD".into()), &DfdlSimpleType::HexBinary, &def_props).is_err());
    }

    /// Verifies that `SeparatorSuppressionPolicy::TrailingEmptyStrict` rejects a trailing
    /// infix separator when an optional occurrence slot (`max_occurs = 3`) is empty.
    ///
    /// # Schema and Wire Trace
    ///
    /// ```text
    /// doc -> seq (separator="/", separatorPosition=Infix, policy=TrailingEmptyStrict)
    ///          └── val (xs:string, Delimited, min_occurs=1, max_occurs=3)
    ///
    /// Wire: "a/b/"
    ///   occ 1: "a" + "/" (infix separator consumed)
    ///   occ 2: "b" + "/" (infix separator consumed)
    ///   occ 3: EOF -> empty optional occurrence after separator -> trailingEmptyStrict error!
    /// ```
    ///
    /// # Execution Flow & Assertions
    ///
    /// - Builds `SemanticSchema` with `doc -> seq -> val[1..3]` and invokes
    ///   `engine.parse_term(root_id, &mut infoset_builder)` on `"a/b/"`.
    /// - Asserts `res.is_err()` and verifies the error message contains `"trailingEmptyStrict"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — Sequence `separator` and `separatorPosition`
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) — `separatorSuppressionPolicy` (`trailingEmptyStrict`)
    #[test]
    fn test_trailing_empty_strict_rejection() {
        // Arrange: delimited string element (1..3 occurrences) so trailing position 3 is optional.
        let mut builder = SchemaBuilder::new();
        // Set `Representation::Text` and `LengthKind::Delimited` so `val` scans up to
        // either the sequence separator "/" or EOF.
        let mut elem_props = ResolvedProperties::default();
        elem_props.representation = Representation::Text;
        elem_props.length_kind = dfdl_core::schema::types::LengthKind::Delimited;

        // Element `val` has min_occurs=1 (first item required), max_occurs=3 (slots 2 and 3 optional).
        let elem = CompiledElement {
            name: dfdl_core::types::QName::local("val"),
            type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(3),
            is_nillable: false,
            default_value: None,
        };
        // Register `val` and retain its NodeId for sequence membership.
        let elem_id = builder
            .add_term_with_props(
                dfdl_core::types::QName::local("val"),
                TermKind::Element(elem),
                elem_props,
            )
            .unwrap();

        // Configure infix "/" separator with `TrailingEmptyStrict`:
        // any separator found before EOF must be followed by a non-empty element occurrence.
        let mut seq_props = ResolvedProperties::default();
        // Separator string "/" sits between adjacent occurrences (`Infix`).
        seq_props.separator_prop = Some("/".into());
        seq_props.separator_position = dfdl_core::schema::types::SeparatorPosition::Infix;
        // `TrailingEmptyStrict` forbids dangling trailing separators when optional slots are empty.
        seq_props.separator_suppression_policy =
            dfdl_core::schema::types::SeparatorSuppressionPolicy::TrailingEmptyStrict;
        seq_props.representation = Representation::Text;

        // Sequence wraps the single repeating element `val`.
        let seq = dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![elem_id],
        };
        // Register sequence term as `root_id` (target of `parse_term` below).
        let root_id = builder
            .add_term_with_props(
                dfdl_core::types::QName::local("seq"),
                TermKind::Sequence(seq),
                seq_props,
            )
            .unwrap();

        // Wrap sequence in document root element `doc` so SemanticSchema has a single root element.
        let doc_id = builder
            .add_term(
                dfdl_core::types::QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: dfdl_core::types::QName::local("doc"),
                    type_ir: dfdl_hir::ir::CompiledType::Complex(root_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile schema into immutable `SemanticSchema`.
        builder.set_root(doc_id);
        let schema = builder.build_semantic().unwrap();

        // Act: parse "a/b/" which leaves a dangling trailing "/" after occurrence 2 ("b").
        let bytes = b"a/b/";
        // Wrap input bytes in SliceByteSource and MSB-first BigEndian BitReader.
        let src = SliceByteSource::new(bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);

        // Invoke `parse_term` directly on the sequence node `root_id`.
        let mut infoset_builder = InfosetBuilder::new();
        let res = engine.parse_term(root_id, &mut infoset_builder);

        // Assert: trailingEmptyStrict rejects the dangling trailing separator rather than suppressing it.
        assert!(res.is_err());
        let err_msg = res.unwrap_err().message.to_string();
        // Confirm the error diagnostic specifically identifies the `trailingEmptyStrict` rule.
        assert!(err_msg.contains("trailingEmptyStrict"));
    }

    /// Verifies `dfdl:choiceDispatchKey` direct choice branch selection and error
    /// diagnostics for unmatched or empty dispatch keys.
    ///
    /// # Schema Tree and Dispatch Cases
    ///
    /// ```text
    /// doc -> choice (choiceDispatchKey = <expr>)
    ///          ├── inty    (xs:int,    choiceBranchKey = "1")
    ///          └── stringy (xs:string, choiceBranchKey = "2")
    ///
    /// Case 1: "{ 1 }"  -> selects `inty`, parses "42" -> Ok
    /// Case 2: "{ 99 }" -> no matching branch          -> Err("failed to match")
    /// Case 3: "{ '' }" -> empty dispatch key string   -> Err("Non-empty string required")
    /// ```
    ///
    /// # Helper Closure & Assertions
    ///
    /// - Local closure `build_schema(dispatch_key)` constructs a fresh `SemanticSchema`
    ///   and returns `(schema, choice_id)` for isolated `parse_term` testing.
    /// - Verifies `"failed to match"` for unmatched key `"99"` and `"Non-empty string required"`
    ///   for empty string key `""`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — `dfdl:choiceDispatchKey`
    /// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) — `dfdl:choiceBranchKey`
    #[test]
    fn test_choice_direct_dispatch_and_errors() {
        // Local schema factory: builds a choice between `inty` (key="1") and `stringy` (key="2").
        let build_schema = |dispatch_key: &str| -> (dfdl_core::schema::semantic::SemanticSchema, NodeId) {
            let mut builder = SchemaBuilder::new();

            // Branch 1: `inty` (xs:int, delimited text) matched when choiceDispatchKey == "1".
            let mut inty_props = ResolvedProperties::default();
            // Text representation so ASCII digits "42" parse as decimal integer.
            inty_props.representation = Representation::Text;
            // Delimited length scans until EOF or enclosing delimiter.
            inty_props.length_kind = dfdl_core::schema::types::LengthKind::Delimited;
            // Key "1" selects this branch during direct choice dispatch.
            inty_props.choice_branch_key = Some(alloc::string::String::from("1"));
            // Required single occurrence (1..1), non-nillable, no default value.
            let inty_elem = CompiledElement {
                name: dfdl_core::types::QName::local("inty"),
                // Simple signed 32-bit integer type.
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Int),
                // Scalar required occurrence bounds `[1..1]`.
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable and no default value needed for direct dispatch test.
                is_nillable: false,
                default_value: None,
            };
            // Register branch 1 element term with its resolved properties.
            let inty_id = builder
                .add_term_with_props(
                    dfdl_core::types::QName::local("inty"),
                    TermKind::Element(inty_elem),
                    inty_props,
                )
                .unwrap();

            // Branch 2: `stringy` (xs:string, delimited text) matched when choiceDispatchKey == "2".
            let mut stringy_props = ResolvedProperties::default();
            // Text representation with delimited length to EOF.
            stringy_props.representation = Representation::Text;
            stringy_props.length_kind = dfdl_core::schema::types::LengthKind::Delimited;
            // Key "2" selects this string branch during direct choice dispatch.
            stringy_props.choice_branch_key = Some(alloc::string::String::from("2"));
            // Required single occurrence (1..1) fallback string branch.
            let stringy_elem = CompiledElement {
                name: dfdl_core::types::QName::local("stringy"),
                // Unbounded UTF-8 string simple type.
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                // Scalar required occurrence bounds `[1..1]`.
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable and no default value.
                is_nillable: false,
                default_value: None,
            };
            // Register branch 2 element term in SchemaBuilder.
            let stringy_id = builder
                .add_term_with_props(
                    dfdl_core::types::QName::local("stringy"),
                    TermKind::Element(stringy_elem),
                    stringy_props,
                )
                .unwrap();

            // Choice container with the caller-supplied `choiceDispatchKey` expression.
            // Direct dispatch bypasses speculative backtracking across branches.
            let mut choice_props = ResolvedProperties::default();
            choice_props.choice_dispatch_key = Some(alloc::string::String::from(dispatch_key));
            let choice = dfdl_hir::ir::CompiledChoice {
                branches: alloc::vec![inty_id, stringy_id],
            };
            // Register choice term and attach dispatch key property.
            let choice_id = builder
                .add_term_with_props(
                    dfdl_core::types::QName::local("choice"),
                    TermKind::Choice(choice),
                    choice_props,
                )
                .unwrap();

            // Root element `doc` wraps the choice group as a complex type.
            let doc_id = builder
                .add_term(
                    dfdl_core::types::QName::local("doc"),
                    TermKind::Element(CompiledElement {
                        name: dfdl_core::types::QName::local("doc"),
                        type_ir: dfdl_hir::ir::CompiledType::Complex(choice_id),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Compile semantic schema and return `(schema, choice_id)` for direct `parse_term`.
            builder.set_root(doc_id);
            (builder.build_semantic().unwrap(), choice_id)
        };

        // 1. Successful dispatch: key "1" selects `inty` and parses "42" as xs:int.
        let (schema, choice_id) = build_schema("{ 1 }");
        let bytes = b"42";
        // Construct BitReader over ASCII bytes "42".
        let src = SliceByteSource::new(bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        let mut infoset_builder = InfosetBuilder::new();
        // Dispatch directly on `choice_id` and assert success.
        let res = engine.parse_term(choice_id, &mut infoset_builder);
        assert!(res.is_ok());

        // 2. Choice dispatch key mismatch error: key "99" matches neither "1" nor "2".
        let (schema2, choice_id2) = build_schema("{ 99 }");
        let src2 = SliceByteSource::new(bytes);
        // Fresh BitReader positioned at byte 0 for the unmatched-key test.
        let mut reader2 = BitReader::new(
            src2,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut engine2 = ParserEngine::new(&schema2, &mut reader2);
        let mut infoset_builder2 = InfosetBuilder::new();
        // Expect error indicating no branch matched key "99".
        let err2 = engine2
            .parse_term(choice_id2, &mut infoset_builder2)
            .unwrap_err();
        assert!(err2.to_string().contains("failed to match"));

        // 3. Choice dispatch key empty string error: DFDL §15.1.2 forbids empty dispatch keys.
        let (schema3, choice_id3) = build_schema("{ '' }");
        let src3 = SliceByteSource::new(bytes);
        // Fresh BitReader positioned at byte 0 for the empty-key test.
        let mut reader3 = BitReader::new(
            src3,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut engine3 = ParserEngine::new(&schema3, &mut reader3);
        let mut infoset_builder3 = InfosetBuilder::new();
        // Expect error requiring a non-empty dispatch key string.
        let err3 = engine3
            .parse_term(choice_id3, &mut infoset_builder3)
            .unwrap_err();
        assert!(err3.to_string().contains("Non-empty string required"));
    }

    /// Verifies `ParserEngine::parse_binary_seconds_or_millis` with `BinaryMilliseconds`
    /// representation, epoch offset arithmetic, and upper-bound validation.
    ///
    /// # Epoch and Boundary Vectors
    ///
    /// ```text
    /// Epoch: 2000-06-15T03:25:19 (64-bit BigEndian signed milliseconds)
    ///
    /// 1. 0x0000_E598_0FB4_8EE7 (252,438,276,689,639 ms) -> "9999-12-31T23:59:59.999000"
    /// 2. 0x0001_024E_D1A7_0800 (284,000,000,000,000 ms) -> Err("Tunable Limit Exceeded Error")
    /// 3. 0x028D_46FB_FCAE_62E9                           -> Err("millis value greater than upper bounds")
    /// ```
    ///
    /// # Invariants Verified
    ///
    /// - Sub-second remainder preserves microsecond-padded formatting (`.999000`).
    /// - Year overflow beyond `maxValidYear` is distinguished from raw 64-bit arithmetic
    ///   upper-bound overflow in error diagnostics.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) — Binary Calendar Representation (`binaryCalendarRep`, `binaryCalendarEpoch`)
    #[test]
    fn test_binary_calendar_milliseconds_and_bounds() {
        // Arrange: configure binaryMilliseconds relative to custom epoch 2000-06-15T03:25:19.
        let mut props = ResolvedProperties::default();
        // Set `binaryCalendarRep="binaryMilliseconds"` on calendar property subgroup.
        props.calendar_mut().binary_calendar_rep = dfdl_core::schema::types::BinaryCalendarRep::BinaryMilliseconds;
        // Epoch defines the zero-offset timestamp from which 64-bit signed ms values are added.
        props.calendar_mut().binary_calendar_epoch = Some(alloc::string::String::from("2000-06-15T03:25:19"));
        // 8-byte binary integer uses BigEndian byte order.
        props.byte_order = ByteOrder::BigEndian;

        // Case 1: 252,438,276,689,639 ms = 9999-12-31T23:59:59.999000 (within 4-digit year limit).
        let bytes: [u8; 8] = [0x00, 0x00, 0xE5, 0x98, 0x0F, 0xB4, 0x8E, 0xE7];
        // Decode 64-bit millisecond offset to ISO-8601 DateTime string.
        let res = ParserEngine::parse_binary_seconds_or_millis(
            &bytes,
            &props,
            DfdlSimpleType::DateTime,
            ByteOrder::BigEndian,
        )
        .unwrap();
        // Assert sub-second millisecond precision is formatted as `.999000`.
        assert_eq!(res, "9999-12-31T23:59:59.999000");

        // Case 2: Exceeding maxValidYear (284,000,000,000,000 ms) triggers tunable limit error.
        let bytes_year_limit: [u8; 8] = [0x00, 0x01, 0x02, 0x4E, 0xD1, 0xA7, 0x08, 0x00];
        // Offset pushes computed year beyond maxValidYear tunable (9999).
        let err_limit = ParserEngine::parse_binary_seconds_or_millis(
            &bytes_year_limit,
            &props,
            DfdlSimpleType::DateTime,
            ByteOrder::BigEndian,
        )
        .unwrap_err();
        // Assert tunable limit diagnostic is emitted.
        assert!(err_limit
            .to_string()
            .contains("Tunable Limit Exceeded Error"));

        // Case 3: Upper bound millis exceeded (0x028D46FBFCAE62E9) triggers arithmetic overflow guard.
        let bytes_upper_bound: [u8; 8] = [0x02, 0x8D, 0x46, 0xFB, 0xFC, 0xAE, 0x62, 0xE9];
        // Extreme 64-bit value exceeds safe millisecond-to-nanosecond/day conversion bounds.
        let err_upper = ParserEngine::parse_binary_seconds_or_millis(
            &bytes_upper_bound,
            &props,
            DfdlSimpleType::DateTime,
            ByteOrder::BigEndian,
        )
        .unwrap_err();
        // Assert explicit upper-bounds overflow diagnostic is emitted.
        assert!(err_upper
            .to_string()
            .contains("millis value greater than upper bounds"));
    }

    /// Verifies that `SequenceKind::Unordered` parses sequence members arriving out of
    /// schema order and reorders the resulting infoset children into schema declaration
    /// order.
    ///
    /// # Schema vs. Wire Order
    ///
    /// ```text
    /// Schema order:  root -> seq (Unordered, sep=",", Infix) -> [a (init="a:"), b (init="b:")]
    /// Wire input:    "b:second,a:first"
    /// Infoset order: root.children = [a="first", b="second"]
    /// ```
    ///
    /// # Execution & Assertions
    ///
    /// - `SequenceKind::Unordered` parses members in wire order using their initiators
    ///   (`"b:"` then `"a:"`), separated by infix `","`.
    /// - Asserts `root.children.len() == 2` with `root.children[0]` named `"a"` and
    ///   `root.children[1]` named `"b"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) — Sequence Groups
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) — Unordered Sequences (`sequenceKind="unordered"`)
    #[test]
    fn test_unordered_sequence_parsing_and_reordering() {
        let mut builder = SchemaBuilder::new();

        // Member 0 in schema order: `a` initiated by "a:", delimited by sequence separator.
        let elem_a = CompiledElement {
            name: dfdl_core::types::QName::local("a"),
            // Text string value following the "a:" initiator.
            type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
            // Required once within the unordered sequence.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Initiator "a:" identifies member `a` regardless of physical wire order.
        let props_a = ResolvedProperties {
            initiator_prop: Some("a:".into()),
            // Delimited length scans until the enclosing infix separator "," or EOF.
            length_kind: dfdl_core::schema::types::LengthKind::Delimited,
            ..Default::default()
        };
        // Register member `a` and obtain its NodeId for the unordered sequence.
        let a_id = builder
            .add_term_with_props(
                dfdl_core::types::QName::local("a"),
                TermKind::Element(elem_a),
                props_a,
            )
            .unwrap();

        // Member 1 in schema order: `b` initiated by "b:", delimited by sequence separator.
        let elem_b = CompiledElement {
            name: dfdl_core::types::QName::local("b"),
            // Text string value following the "b:" initiator.
            type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
            // Required once within the unordered sequence.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Initiator "b:" distinguishes member `b` when parsed before `a`.
        let props_b = ResolvedProperties {
            initiator_prop: Some("b:".into()),
            // Delimited length scans until the enclosing infix separator "," or EOF.
            length_kind: dfdl_core::schema::types::LengthKind::Delimited,
            ..Default::default()
        };
        // Register member `b` and obtain its NodeId for the unordered sequence.
        let b_id = builder
            .add_term_with_props(
                dfdl_core::types::QName::local("b"),
                TermKind::Element(elem_b),
                props_b,
            )
            .unwrap();

        // Unordered sequence `[a, b]` with infix comma separator.
        // Members may arrive in any permutation on the wire.
        let seq = dfdl_hir::ir::CompiledSequence {
            // Schema declaration order puts `a` at index 0 and `b` at index 1.
            members: alloc::vec![a_id, b_id],
        };
        let seq_props = ResolvedProperties {
            // `SequenceKind::Unordered` instructs ParserEngine to accept any member order
            // on the wire and sort child infoset nodes back into `[a, b]` order afterward.
            sequence_kind: dfdl_core::schema::types::SequenceKind::Unordered,
            separator_prop: Some(",".into()),
            separator_position: dfdl_core::schema::types::SeparatorPosition::Infix,
            ..Default::default()
        };
        // Register the unordered sequence term in SchemaBuilder.
        let seq_id = builder
            .add_term_with_props(
                dfdl_core::types::QName::local("seq"),
                TermKind::Sequence(seq),
                seq_props,
            )
            .unwrap();

        // Root element wrapping the unordered sequence as complex content.
        let root_elem = CompiledElement {
            name: dfdl_core::types::QName::local("root"),
            type_ir: dfdl_hir::ir::CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Register `root` with default properties (inherits framing from BitReader).
        let root_id = builder
            .add_term_with_props(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(root_elem),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Mark `root` as the document root and validate semantic invariants.
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Data has `b` first, then `a`: parser must accept wire order and reorder infoset.
        let data = b"b:second,a:first";
        // Wrap wire bytes in MSB-first BigEndian BitReader.
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Execute full document parse starting at `root`.
        let mut engine = ParserEngine::new(&schema, &mut reader);
        let doc = engine.parse_document().unwrap();
        let root = doc.root.unwrap();
        assert_eq!(root.name.local_name, "root");
        // Verify Infoset reordering: 'a' must appear at index 0 before 'b' at index 1!
        assert_eq!(root.children.len(), 2);
        // Inspect child 0 and child 1 QNames to confirm schema-declaration ordering.
        let c0_is_a = matches!(root.children.first(), Some(dfdl_core::infoset::tree::InfosetNode::Element(c)) if c.name.local_name == "a");
        let c1_is_b = matches!(root.children.get(1), Some(dfdl_core::infoset::tree::InfosetNode::Element(c)) if c.name.local_name == "b");
        assert!(c0_is_a);
        assert!(c1_is_b);
    }

    /// Verifies that an element with `dfdl:inputValueCalc` has no physical wire
    /// representation and does not expect or consume a sequence separator.
    ///
    /// # Schema vs. Wire Mapping
    ///
    /// ```text
    /// Schema:  root -> seq (sep=",", Infix)
    ///                    ├── a    (xs:int, Delimited)
    ///                    ├── calc (xs:int, inputValueCalc="{ ../a * 2 }")  <-- 0 wire bits
    ///                    └── b    (xs:int, Delimited)
    /// Wire:    "21,50" (only 1 separator between physical elements `a` and `b`)
    /// Infoset: [a=21, calc=42, b=50]
    /// ```
    ///
    /// # Assertions
    ///
    /// - Asserts `root.children.len() == 3` (`a`, `calc`, `b`).
    /// - Verifies `calc` evaluates to `ElementState::Value(DfdlValue::Int(42))` while
    ///   `b` receives `"50"` cleanly without expecting an extra comma separator.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — Separator placement for elements with zero representation
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:inputValueCalc` has no physical representation
    #[test]
    fn test_input_value_calc_bypasses_sequence_separators() {
        let mut builder = SchemaBuilder::new();

        // Physical element `a` (xs:int, delimited): parsed before the first comma.
        let elem_a = CompiledElement {
            name: dfdl_core::types::QName::local("a"),
            type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let props_a = ResolvedProperties {
            length_kind: dfdl_core::schema::types::LengthKind::Delimited,
            ..Default::default()
        };
        let a_id = builder
            .add_term_with_props(
                dfdl_core::types::QName::local("a"),
                TermKind::Element(elem_a),
                props_a,
            )
            .unwrap();

        // Calculated element `calc`: references sibling `../a * 2` and consumes 0 bits/delimiters.
        // Note: `../a` walks up from `calc` (whose parent in InfosetPath is `root`) to sibling `a`.
        let elem_calc = CompiledElement {
            name: dfdl_core::types::QName::local("calc"),
            type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Setting `input_value_calc_prop` marks `calc` as non-represented.
        let props_calc = ResolvedProperties {
            input_value_calc_prop: Some(dfdl_core::schema::types::DfdlProp::parse_str("../a * 2").unwrap()),
            ..Default::default()
        };
        let calc_id = builder
            .add_term_with_props(
                dfdl_core::types::QName::local("calc"),
                TermKind::Element(elem_calc),
                props_calc,
            )
            .unwrap();

        // Physical element `b` (xs:int, delimited): parsed immediately after the single comma.
        let elem_b = CompiledElement {
            name: dfdl_core::types::QName::local("b"),
            type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let props_b = ResolvedProperties {
            length_kind: dfdl_core::schema::types::LengthKind::Delimited,
            ..Default::default()
        };
        let b_id = builder
            .add_term_with_props(
                dfdl_core::types::QName::local("b"),
                TermKind::Element(elem_b),
                props_b,
            )
            .unwrap();

        // Sequence `[a, calc, b]` with infix comma separator.
        // Only physical members (`a` and `b`) are separated by `,`.
        let seq = dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![a_id, calc_id, b_id],
        };
        let seq_props = ResolvedProperties {
            separator_prop: Some(",".into()),
            separator_position: dfdl_core::schema::types::SeparatorPosition::Infix,
            ..Default::default()
        };
        let seq_id = builder
            .add_term_with_props(
                dfdl_core::types::QName::local("seq"),
                TermKind::Sequence(seq),
                seq_props,
            )
            .unwrap();

        // Document root element `root` wrapping the sequence.
        let root_elem = CompiledElement {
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
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Data contains ONLY `a` ("21") and `b` ("50") separated by a single comma;
        // `calc` has zero physical representation on the wire!
        let data = b"21,50";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        let doc = engine.parse_document().unwrap();
        let root = doc.root.unwrap();
        // Assert: all 3 infoset elements exist (`a`, `calc`, `b`) and `calc` equals 21 * 2 = 42.
        assert_eq!(root.children.len(), 3);
        let c0_is_a = matches!(root.children.first(), Some(dfdl_core::infoset::tree::InfosetNode::Element(c)) if c.name.local_name == "a");
        let c1_is_calc = matches!(root.children.get(1), Some(dfdl_core::infoset::tree::InfosetNode::Element(c)) if c.name.local_name == "calc" && c.state == dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(42)));
        let c2_is_b = matches!(root.children.get(2), Some(dfdl_core::infoset::tree::InfosetNode::Element(c)) if c.name.local_name == "b");
        assert!(c0_is_a);
        assert!(c1_is_calc);
        assert!(c2_is_b);
    }

    /// Verifies that changing `dfdl:bitOrder` mid-byte (not on an 8-bit byte boundary)
    /// is rejected by the parser.
    ///
    /// # Bit Alignment Diagram
    ///
    /// ```text
    /// Byte 0: [ bit 0 | bit 1  bit 2  bit 3  bit 4  bit 5  bit 6  bit 7 ]
    ///         |<----->|<----------------------------------------------->|
    ///         `bit` (1 bit, MSBFirst)   `s` (7 bits, LSBFirst, align=1 bit)
    ///                                   ^ bitOffset = 1 (NOT byte-aligned!) -> SDE
    /// ```
    ///
    /// # Assertions
    ///
    /// - Parsing `[0b10101010]` fails with an error message containing
    ///   `"bitOrder on a byte boundary"` when transitioning from `MostSignificantBitFirst`
    ///   to `LeastSignificantBitFirst` at bit offset `1`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Framing and alignment rules
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — `dfdl:bitOrder` byte-boundary constraint
    #[test]
    fn test_bit_order_byte_boundary_enforcement() {
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_hir::builder::SchemaBuilder;
        use dfdl_hir::ir::{CompiledElement, CompiledSequence, TermKind};

        let mut builder = SchemaBuilder::new();

        // First element: 1-bit MSB-first unsigned int, leaving bit position at 1 (mid-byte).
        let mut bit_props = ResolvedProperties::default();
        // Binary representation with 1-bit explicit length measured in `Bits`.
        bit_props.representation = dfdl_core::schema::types::Representation::Binary;
        bit_props.length_kind = dfdl_core::schema::types::LengthKind::Explicit;
        bit_props.length_units = dfdl_core::schema::types::LengthUnits::Bits;
        bit_props.length = Some(1);
        // Starts byte-aligned at bit 0 in MSB-first bit order.
        bit_props.bit_order = BitOrder::MostSignificantBitFirst;

        // Unsigned 1-bit flag element `bit`.
        let bit_elem = CompiledElement {
            name: dfdl_core::types::QName::local("bit"),
            type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::UnsignedInt),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        // Second element: 7-bit LSB-first unsigned int with 1-bit alignment.
        // Because `alignment = 1 bit` does not skip to the next byte boundary,
        // `s` starts at bit offset 1 where changing `bitOrder` is illegal per DFDL §12.1.2.
        let mut s_props = ResolvedProperties::default();
        // Binary representation consuming the remaining 7 bits of byte 0.
        s_props.representation = dfdl_core::schema::types::Representation::Binary;
        s_props.length_kind = dfdl_core::schema::types::LengthKind::Explicit;
        s_props.length_units = dfdl_core::schema::types::LengthUnits::Bits;
        s_props.length = Some(7);
        // Switching bitOrder mid-byte from MSBFirst to LSBFirst triggers byte-boundary check.
        s_props.bit_order = BitOrder::LeastSignificantBitFirst;
        // Explicit 1-bit alignment suppresses implicit 8-bit byte alignment before `s`.
        s_props.alignment_units = dfdl_core::schema::types::AlignmentUnits::Bits;
        s_props.alignment = 1;

        // Unsigned 7-bit element `s` following `bit` within the same byte.
        let s_elem = CompiledElement {
            name: dfdl_core::types::QName::local("s"),
            type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::UnsignedInt),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        // Register both bit-packed elements into the schema.
        let bit_id = builder
            .add_term_with_props(
                dfdl_core::types::QName::local("bit"),
                TermKind::Element(bit_elem),
                bit_props,
            )
            .unwrap();

        // Register 7-bit LSB-first element `s` following `bit`.
        let s_id = builder
            .add_term_with_props(
                dfdl_core::types::QName::local("s"),
                TermKind::Element(s_elem),
                s_props,
            )
            .unwrap();

        // Sequence `[bit, s]` packs 1 + 7 = 8 bits into one byte.
        let seq = CompiledSequence {
            members: alloc::vec![bit_id, s_id],
        };
        // Register sequence with default properties (no extra alignment padding).
        let seq_id = builder
            .add_term_with_props(
                dfdl_core::types::QName::local("seq"),
                TermKind::Sequence(seq),
                ResolvedProperties::default(),
            )
            .unwrap();

        // Root element wrapping the bit-packed sequence.
        let root_elem = CompiledElement {
            name: dfdl_core::types::QName::local("root"),
            // Complex type wraps the 2-element bit-packed sequence.
            type_ir: dfdl_hir::ir::CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Register root element and compile semantic schema.
        let root_id = builder
            .add_term_with_props(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(root_elem),
                ResolvedProperties::default(),
            )
            .unwrap();
        builder.set_root(root_id);

        // Compile schema; byte-boundary enforcement happens dynamically at parse time.
        let schema = builder.build_semantic().unwrap();

        // Act & Assert: parsing 1 byte (0b10101010) fails when attempting to switch bitOrder at bit offset 1.
        let data = [0b10101010];
        let src = SliceByteSource::new(&data);
        // Reader starts byte-aligned at bit 0 in MSB-first mode.
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        // `bit` succeeds (1 bit read -> offset 1); `s` rejects `LeastSignificantBitFirst` at offset 1.
        let err = engine.parse_document().unwrap_err();
        assert!(err.to_string().contains("bitOrder on a byte boundary"));
    }

    /// Verifies that a `dfdl:discriminator` evaluates and resolves its enclosing Point of
    /// Uncertainty (PoU) *before* any `dfdl:assert` on the same choice branch, preventing
    /// backtracking to subsequent choice branches.
    ///
    /// # PoU Evaluation Order
    ///
    /// ```text
    /// root -> choice [PoU]
    ///           ├── br1 (len=1, discriminator="{ fn:true() }", assert="{ fn:false() }")
    ///           │     1. Parse "a" -> Ok
    ///           │     2. Evaluate discriminator -> true  => locks PoU onto br1!
    ///           │     3. Evaluate assert        -> false => fails with "ASSERT_FAIL_BR1" (NO backtrack)
    ///           └── br2 (len=1)  <-- never tried
    /// ```
    ///
    /// # Assertions
    ///
    /// - Asserts `parse_document()` returns `Err` whose formatted string contains
    ///   `"ASSERT_FAIL_BR1"`, proving `br2` was not attempted after `br1`'s discriminator
    ///   resolved the choice PoU.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) — `dfdl:assert` evaluation timing
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) — `dfdl:discriminator` locks enclosing PoU before asserts
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Points of Uncertainty resolution
    #[test]
    fn test_discrim_before_assert_does_not_backtrack() {
        use dfdl_core::schema::types::{FailureType, LengthKind, Representation, TestKind};

        let mut b = dfdl_hir::builder::SchemaBuilder::new();
        // Branch 1: discriminator={fn:true()} combined with failing assert={fn:false()}.
        // DFDL §7.4 requires evaluating the discriminator first to resolve the PoU.
        let mut br1_props = ResolvedProperties {
            // 1-byte explicit text string `br1`.
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            // Discriminator always evaluates to true, committing the choice PoU to `br1`.
            discriminator: Some(String::from("{ fn:true() }")),
            discriminator_ast: Some(alloc::boxed::Box::new(
                dfdl_core::expr::parse_expr("fn:true()").unwrap(),
            )),
            // Expression-based discriminator (as opposed to regex pattern).
            discriminator_test_kind: TestKind::Expression,
            ..Default::default()
        };
        // Attach a failing assert to branch 1; because the discriminator already locked
        // branch 1, this assert failure must not trigger backtracking to branch 2.
        br1_props.asserts.push(dfdl_core::schema::common::CompiledAssert {
            test_expr: String::from("{ fn:false() }"),
            test_ast: Some(dfdl_core::expr::parse_expr("fn:false()").unwrap()),
            compiled_regex: None,
            // Diagnostic message asserted in the test failure check below.
            message: Some(String::from("ASSERT_FAIL_BR1")),
            test_kind: TestKind::Expression,
            // ProcessingError failure becomes fatal once the discriminator resolves the PoU.
            failure_type: FailureType::ProcessingError,
        });
        // Register branch 1 element `br1` with its discriminator and failing assert.
        let br1_id = b
            .add_term_with_props(
                QName::local("br1"),
                TermKind::Element(CompiledElement {
                    name: QName::local("br1"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                br1_props,
            )
            .unwrap();
        // Branch 2: unconditional 1-byte string fallback that would match "a" if backtracking occurred.
        let br2_id = b
            .add_term_with_props(
                QName::local("br2"),
                TermKind::Element(CompiledElement {
                    name: QName::local("br2"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Explicit 1-byte text string matches input "a" whenever reached.
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        // Choice PoU enclosing `[br1, br2]`.
        let ch_id = b
            .add_term(
                QName::local("choice"),
                // Ordered branches: br1 is tried speculatively before br2.
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![br1_id, br2_id],
                }),
            )
            .unwrap();
        // Root element wrapping the choice PoU.
        let root_id = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    // Complex type delegates parsing directly to `ch_id`.
                    type_ir: CompiledType::Complex(ch_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Finalize schema so `ParserEngine` can evaluate `br1` discriminator & assert.
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        // Act & Assert: parsing "a" must surface br1's assert error without trying br2.
        let src = SliceByteSource::new(b"a");
        // Standard MSB-first BigEndian BitReader at offset 0.
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        // Parsing fails because `br1` locks the choice via discriminator before its assert fails.
        let err = engine.parse_document().unwrap_err();
        assert!(
            err.to_string().contains("ASSERT_FAIL_BR1"),
            "Discriminator before assert must lock choice branch 1, got: {err}"
        );
    }

    /// Verifies that a `dfdl:discriminator` on a sequence branch still executes even
    /// when the sequence body fails partway through, locking the enclosing choice PoU
    /// when the discriminator evaluates to `true`.
    ///
    /// # Execution Trace on `"1X"`
    ///
    /// ```text
    /// root -> choice [PoU]
    ///           ├── br1_seq (discriminator="{ ./first eq 1 }")
    ///           │     ├── first  (xs:int, len=1) -> '1' => Ok(1)
    ///           │     └── second (xs:int, len=1) -> 'X' => Err(Parse)
    ///           │     Sequence discriminator STILL runs on failed body:
    ///           │       ./first eq 1 -> true => locks PoU onto br1_seq!
    ///           │     Result: Err(Parse) propagates (NO backtrack to fallback)
    ///           └── fallback (xs:string, len=2) <-- never tried
    /// ```
    ///
    /// # Assertions
    ///
    /// - Asserts `parse_document()` fails with `DFDLErrorKind::Parse` (from `second`
    ///   failing to parse `'X'` as `xs:int`) instead of falling back to `fallback`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) — Discriminator evaluation on failing sequence/group bodies
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Points of Uncertainty resolution
    #[test]
    fn test_sequence_discriminator_runs_on_failed_body() {
        use dfdl_core::schema::types::{LengthKind, Representation, TestKind};

        let mut b = dfdl_hir::builder::SchemaBuilder::new();
        // `first`: 1-byte text integer (succeeds on '1' in "1X").
        let first_id = b
            .add_term_with_props(
                QName::local("first"),
                TermKind::Element(CompiledElement {
                    name: QName::local("first"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Explicit 1-byte text integer consumes '1' and leaves 'X' for `second`.
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        // `second`: 1-byte text integer (fails on 'X' in "1X").
        let second_id = b
            .add_term_with_props(
                QName::local("second"),
                TermKind::Element(CompiledElement {
                    name: QName::local("second"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Explicit 1-byte text integer fails decimal parsing on 'X'.
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        // Branch 1 sequence with discriminator `{ ./first eq 1 }`.
        // `./first` resolves relative to the sequence's parent context element (`root`).
        let br1_seq_id = b
            .add_term_with_props(
                QName::local("br1_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![first_id, second_id],
                }),
                ResolvedProperties {
                    // Expression evaluates true because `first` (1) was parsed before `second` failed.
                    discriminator: Some(String::from("{ ./first eq 1 }")),
                    discriminator_ast: Some(alloc::boxed::Box::new(
                        dfdl_core::expr::parse_expr("./first eq 1").unwrap(),
                    )),
                    discriminator_test_kind: TestKind::Expression,
                    ..Default::default()
                },
            )
            .unwrap();
        // Branch 2 fallback: 2-byte string that would accept "1X" if backtracking were allowed.
        let br2_str_id = b
            .add_term_with_props(
                QName::local("fallback"),
                TermKind::Element(CompiledElement {
                    name: QName::local("fallback"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Explicit 2-byte string matches "1X" if the choice ever rolled back.
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(2),
                    ..Default::default()
                },
            )
            .unwrap();
        // Choice PoU enclosing `[br1_seq, br2_str]`.
        let ch_id = b
            .add_term(
                QName::local("choice"),
                // Ordered choice tries `br1_seq` first; its discriminator locks PoU on `./first eq 1`.
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![br1_seq_id, br2_str_id],
                }),
            )
            .unwrap();
        // Root element wrapping the choice.
        let root_id = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(ch_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Finalize semantic schema for the discriminator-on-failed-body scenario.
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        // Act & Assert: `first=1` satisfies the discriminator even after `second='X'` fails,
        // so the choice does not backtrack to `fallback` and returns a Parse error.
        let src = SliceByteSource::new(b"1X");
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        let err = engine.parse_document().unwrap_err();
        // Verify the propagated error is a Parse failure (from `second` failing on 'X').
        assert_eq!(err.kind, DFDLErrorKind::Parse);
    }

    /// Verifies that `BitReader::rollback` restores the checkpointed `BitOrder` in
    /// addition to the stream's bit position.
    ///
    /// # State Transition
    ///
    /// ```text
    /// 1. cp = checkpoint()      @ BitPosition(0), BitOrder::MostSignificantBitFirst
    /// 2. set_bit_order(LSB)     + read_bits(4) -> BitPosition(4), BitOrder::LeastSignificantBitFirst
    /// 3. rollback(cp)           -> BitPosition(0), BitOrder::MostSignificantBitFirst
    /// ```
    ///
    /// # Assertions
    ///
    /// - `reader.bit_order() == BitOrder::MostSignificantBitFirst`
    /// - `reader.position().0 == 0`
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Speculative parse state restoration
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — `dfdl:bitOrder` framing state
    #[test]
    fn test_bitreader_checkpoint_restores_bit_order() {
        // Arrange: create BitReader in MSB-first mode and take checkpoint at bit 0.
        let bytes = [0xAB, 0xCD];
        let src = SliceByteSource::new(&bytes);
        // Initial reader state: BitPosition(0), MSBFirst bit order, BigEndian byte order.
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Capture checkpoint storing both position=0 and bit_order=MostSignificantBitFirst.
        let cp = reader.checkpoint();

        // Act: mutate bit order to LSB-first, advance 4 bits, then roll back.
        reader.set_bit_order(BitOrder::LeastSignificantBitFirst);
        // Consume 4 bits (low nibble of 0xAB in LSB-first mode) to advance position to 4.
        let _ = reader.read_bits(4).unwrap();
        // Roll back to checkpoint `cp`; must undo both the 4-bit advance and the bit-order change.
        reader.rollback(cp).unwrap();

        // Assert: both BitOrder and BitPosition(0) are restored.
        assert_eq!(reader.bit_order(), BitOrder::MostSignificantBitFirst);
        assert_eq!(reader.position().0, 0);
    }

    /// Verifies that backtracking out of a tentative non-element sequence branch rolls
    /// back DFDL variable mutations (`dfdl:setVariable`) executed inside that branch.
    ///
    /// # Variable Rollback Trace on `"Z"`
    ///
    /// ```text
    /// Initial: $flag = 0
    /// choice [PoU]
    ///   ├── br1Seq -> optSeq (setVariable flag = 42) -> mustInt (xs:int, len=1)
    ///   │     1. optSeq mutates $flag := 42
    ///   │     2. mustInt fails on 'Z' -> choice rolls back stream AND $flag := 0
    ///   └── br2Seq -> [ch (xs:string, len=1) = "Z", readFlag (IVC="{ $flag }") = 0]
    /// ```
    ///
    /// # Assertions
    ///
    /// - Asserts `root.children.len() == 2` (`ch` and `readFlag`).
    /// - Asserts `readFlag` evaluates to `ElementState::Value(DfdlValue::Int(0))`,
    ///   confirming `$flag := 42` from `optSeq` was rolled back.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093) — `dfdl:setVariable` scoping and PoU rollback
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Points of Uncertainty state restoration
    #[test]
    fn test_tentative_non_element_sequence_rollback_restores_variables() {
        use dfdl_core::schema::types::{LengthKind, Representation};

        let mut b = dfdl_hir::builder::SchemaBuilder::new();
        // Define variable `$flag` with initial default 0.
        b.define_variable(
            QName::local("flag"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(0)),
        );
        // Element that fails on non-digit input "Z".
        let fail_elem_id = b
            .add_term_with_props(
                QName::local("mustInt"),
                TermKind::Element(CompiledElement {
                    name: QName::local("mustInt"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Explicit 1-byte text integer; 'Z' cannot parse as xs:int.
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        // Non-element sequence mutating `$flag` to 42 prior to `mustInt`.
        // Because `optSeq` is a non-element sequence, the choice branch checkpoint must
        // still capture and restore variable mutations performed on `optSeq`.
        let mut inner_seq_props = ResolvedProperties::default();
        inner_seq_props.set_variables_compiled.push((
            QName::local("flag"),
            Some(dfdl_core::expr::parse_expr("42").unwrap()),
            String::from("42"),
        ));
        // Register `optSeq` with its `setVariable(flag = 42)` statement.
        // Because `optSeq` is a sequence (not an element), its PoU variable rollback
        // must still be captured by the enclosing choice branch checkpoint.
        let inner_seq_id = b
            .add_term_with_props(
                QName::local("optSeq"),
                // Sequence contains only `fail_elem_id`, which fails on 'Z'.
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![fail_elem_id],
                }),
                inner_seq_props,
            )
            .unwrap();
        // Outer wrapper sequence for choice branch 1 (`br1Seq`).
        let branch1_seq_id = b
            .add_term(
                QName::local("br1Seq"),
                // Wraps `optSeq` to ensure nested non-element sequence scopes roll back too.
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![inner_seq_id],
                }),
            )
            .unwrap();
        // Branch 2 member 1: consumes 1 char 'Z' so branch 2 succeeds on input "Z".
        let consume_char_id = b
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ch"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Explicit 1-byte string reads 'Z' cleanly after branch 1 rolls back to offset 0.
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        // Branch 2 member 2: `readFlag` captures `$flag` via `inputValueCalc="{ $flag }"`
        // to observe whether branch 1's mutation was properly rolled back.
        let read_flag_id = b
            .add_term_with_props(
                QName::local("readFlag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("readFlag"),
                    // Signed 32-bit int matching `$flag`'s declared type.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Reads current value of `$flag` without consuming any wire bytes.
                    input_value_calc_prop: Some(
                        dfdl_core::schema::types::DfdlProp::parse_str("{ $flag }").unwrap(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        // Sequence for choice branch 2: `[ch, readFlag]`.
        let branch2_seq_id = b
            .add_term(
                QName::local("br2Seq"),
                // Ordered sequence parses 1-byte `ch` then computes `readFlag`.
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![consume_char_id, read_flag_id],
                }),
            )
            .unwrap();
        // Choice PoU between failing `br1Seq` and fallback `br2Seq`.
        let outer_choice_id = b
            .add_term(
                QName::local("choice"),
                // Speculative choice tries `br1Seq` first, then falls back to `br2Seq`.
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![branch1_seq_id, branch2_seq_id],
                }),
            )
            .unwrap();
        // Root element wrapping the choice.
        let root_id = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    // Complex type hosts `outer_choice_id`.
                    type_ir: CompiledType::Complex(outer_choice_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        // Act & Assert: branch 1 fails on 'Z' and rolls back `$flag`, so branch 2 observes `0`.
        let src = SliceByteSource::new(b"Z");
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        let doc = engine.parse_document().unwrap();
        let root = doc.root.unwrap();
        // Expect 2 children: `ch` ("Z") and `readFlag` (0).
        assert_eq!(root.children.len(), 2);
        let InfosetNode::Element(e) = &root.children[1];
        assert_eq!(e.state, dfdl_core::infoset::ElementState::Value(DfdlValue::Int(0)));
    }

    /// Verifies that XPath 2.0 `div` (which produces `xs:decimal` even for exact integer
    /// quotients like `4.0`) coerces cleanly to non-negative integer counts in
    /// `dfdl:occursCount` and `dfdl:length` expressions.
    ///
    /// # Schema and Wire Calculation
    ///
    /// ```text
    /// root -> seq
    ///           ├── len   (1-byte uint)                  = 6
    ///           ├── entry (1-byte uint, occursCount="{ ../len div 3 }") -> 2.0 -> [10, 20]
    ///           └── tail  (string,      length="{ ../len div 2 }")      -> 3.0 -> "ABC"
    ///
    /// Wire: [6, 10, 20, b'A', b'B', b'C']
    /// ```
    ///
    /// # Cases Covered
    ///
    /// 1. Direct unit checks on `dfdl_core::util::parse_non_neg_integral_decimal`: accepts
    ///    `"4"`, `"4.0"`, `"+12.00"`, `"0.0"` and rejects `"-1"`, `"4.5"`, `""`, `"."`.
    /// 2. End-to-end parse with `occursCount="{ ../len div 3 }"` and
    ///    `length="{ ../len div 2 }"`.
    ///
    /// # Assertions
    ///
    /// - Verifies `root.children.len() == 4` (`len`, two `entry` elements, and `tail`).
    /// - Verifies `tail` equals `ElementState::Value(DfdlValue::String("ABC"))`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `dfdl:occursCount` expression semantics
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) — Arithmetic operators (`div` vs `idiv`)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/) — `op:numeric-divide` returns `xs:decimal` for integer operands
    #[test]
    fn test_decimal_div_in_occurs_count_and_length() {
        use dfdl_core::schema::types::{DfdlProp, LengthKind, LengthUnits, OccursCountKind, Representation};

        // 1. Direct helper unit checks:
        // Integral decimals (with optional '+' and trailing '.0'/'.00') parse to usize.
        assert_eq!(dfdl_core::util::parse_non_neg_integral_decimal("4"), Some(4));
        assert_eq!(dfdl_core::util::parse_non_neg_integral_decimal("4.0"), Some(4));
        assert_eq!(dfdl_core::util::parse_non_neg_integral_decimal("+12.00"), Some(12));
        assert_eq!(dfdl_core::util::parse_non_neg_integral_decimal("0.0"), Some(0));
        // Negative, non-integral fractional, empty, and bare-dot strings are rejected.
        assert_eq!(dfdl_core::util::parse_non_neg_integral_decimal("-1"), None);
        assert_eq!(dfdl_core::util::parse_non_neg_integral_decimal("4.5"), None);
        assert_eq!(dfdl_core::util::parse_non_neg_integral_decimal(""), None);
        assert_eq!(dfdl_core::util::parse_non_neg_integral_decimal("."), None);

        // 2. occursCount="{ ../len div 3 }" + length="{ ../len div 2 }" (XPath 2.0 integer div -> Decimal)
        let mut b = dfdl_hir::builder::SchemaBuilder::new();
        // `len`: 1-byte unsigned integer header (`len = 6` in test input).
        let len_id = b
            .add_term_with_props(
                QName::local("len"),
                TermKind::Element(CompiledElement {
                    name: QName::local("len"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // 1-byte big-endian binary unsigned integer.
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        // `entry`: array of 1-byte unsigned bytes with expression occursCount.
        // Unbounded (`min_occurs=0, max_occurs=None`); actual count comes from `../len div 3`.
        let entry_id = b
            .add_term_with_props(
                QName::local("entry"),
                TermKind::Element(CompiledElement {
                    name: QName::local("entry"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Each occurrence reads 1 binary byte.
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    // `OccursCountKind::Expression` evaluates `../len div 3` -> Decimal("2.0") -> 2.
                    occurs_count_kind: OccursCountKind::Expression,
                    occurs_count_prop: Some(DfdlProp::expression(
                        "{ ../len div 3 }",
                        dfdl_core::expr::parse_expr("../len div 3").unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        // `tail`: explicit-length text string whose byte length comes from `../len div 2`.
        let tail_id = b
            .add_term_with_props(
                QName::local("tail"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tail"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text string with dynamic byte length `../len div 2` -> Decimal("3.0") -> 3.
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length_prop: Some(DfdlProp::expression(
                        "{ ../len div 2 }",
                        dfdl_core::expr::parse_expr("../len div 2").unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        // Sequence `[len, entry*, tail]` and wrapping root element.
        let seq_id = b
            .add_term(
                QName::local("seq"),
                // Ordered members: header `len`, dynamic-count `entry`, dynamic-length `tail`.
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![len_id, entry_id, tail_id],
                }),
            )
            .unwrap();
        // Root element wrapping the sequence.
        let root_id = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Build semantic schema with root element `root`.
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        // Act: parse wire bytes `[6, 10, 20, 'A', 'B', 'C']`.
        // len=6 => occursCount = 6 div 3 = 2 entries (10, 20), tail length = 6 div 2 = 3 ("ABC").
        let data = [6u8, 10u8, 20u8, b'A', b'B', b'C'];
        // MSB-first BigEndian BitReader starts at byte 0.
        let mut reader = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&schema, &mut reader).parse_document().unwrap();
        let root = doc.root.unwrap();
        // Assert: children are `[len=6, entry=10, entry=20, tail="ABC"]`.
        assert_eq!(root.children.len(), 4);
        // Extract child index 3 (`tail`) and verify its decoded string equals "ABC".
        let InfosetNode::Element(ref tail_elem) = root.children[3];
        assert_eq!(
            tail_elem.state,
            dfdl_core::infoset::ElementState::Value(DfdlValue::String(String::from("ABC")))
        );
    }

    /// Verifies Point of Uncertainty (PoU) statement ordering, error classification,
    /// backtracking rollback, and compile-time constant folding across five scenarios.
    ///
    /// # Sub-Test Architectures
    ///
    /// ```text
    /// Part 1 (Runtime PoU Backtracking on "abc"):
    ///   ch -> [ivc_bad(xs:boolean('bad')), assert_rec_err(1 idiv 0), setv_err(xs:int(.)), ok]
    ///      => first 3 fail and backtrack; `ok` matches "abc"
    ///
    /// Part 2 (Missing Optional Sibling in Assert on "hi"):
    ///   s -> [opt(0..1, init="X:"), ch -> [b1(assert="../opt eq 1"), b2]]
    ///      => ProcessingError -> fatal SchemaDefinition; RecoverableError -> backtracks to b2
    ///
    /// Part 3 (`setVariable` before dynamic `encoding` on [0x00, b'A']):
    ///   seq(setVariable(enc='UTF-16BE'), encoding="{ $enc }") -> u(UTF-16BE, 2 bytes) = "A"
    ///
    /// Part 4 (Failing `newVariableInstance` encoding rollback on ",ok"):
    ///   seq(sep=",") -> [bad(0..1, UTF-16BE, NVI=1 idiv 0), after(UTF-8)]
    ///      => bad fails & rolls back, leaving outer `delim_encoding == EncodingKind::Utf8`
    ///
    /// Part 5 (Compile-time constant folding):
    ///   root(setVariable(c = xs:int('BEEEP'))) -> SchemaDefinition at schema build time
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) — `dfdl:assert` `failureType` (`processingError` vs `recoverableError`)
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — `dfdl:newVariableInstance` and `dfdl:setVariable` execution order
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Points of Uncertainty and backtracking
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) — Dynamic `dfdl:encoding` evaluation
    ///
    /// # Assertions Summary
    ///
    /// - Part 1: root child 0 is `ok` with value `"abc"`.
    /// - Part 2: `ProcessingError` yields `DFDLErrorKind::SchemaDefinition`;
    ///   `RecoverableError` yields root child 0 named `"b2"`.
    /// - Part 3: child `u` decodes `[0x00, b'A']` as `DfdlValue::String("A")`.
    /// - Part 4: `p23.delim_encoding == EncodingKind::Utf8` after NVI rollback.
    /// - Part 5: static `xs:int('BEEEP')` yields `DFDLErrorKind::SchemaDefinition`.
    #[test]
    fn test_wave_pu13_pou_statements_and_backtracking() {
        use dfdl_core::infoset::ElementState;
        use dfdl_core::schema::common::{CompiledAssert};
        use dfdl_core::schema::types::{FailureType, LengthKind, LengthUnits, Representation, TestKind};
        use dfdl_hir::ir::{CompiledChoice, CompiledElement, CompiledSequence, CompiledType};

        // Part 1: runtime IVC conversion error, assert recoverableError eval error,
        // assert missing-path error, and runtime setVariable conversion error all backtrack cleanly.
        let mut b = SchemaBuilder::new();
        // Define global variable `$v` (`xs:int`) initialized to `0` so branch 3 can target it.
        b.define_variable(QName::local("v"), DfdlSimpleType::Int, Some(DfdlValue::Int(0)));

        // Branch 1: IVC `{ xs:boolean('bad') }` -> runtime Parse error backtracks to Branch 2.
        // Because `'bad'` is not a valid xs:boolean lexical token ("true"/"false"/"1"/"0"),
        // evaluating inputValueCalc raises a runtime conversion error inside the choice PoU.
        let ivc_bad = b
            .add_term_with_props(
                QName::local("ivc_bad"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ivc_bad"),
                    // Target simple type forces boolean coercion on the IVC expression result.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
                    // Required single occurrence inside choice branch 1.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable with no default value.
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // InputValueCalc expression bypasses physical parsing and converts `'bad'`.
                    input_value_calc_prop: Some(
                        dfdl_core::schema::types::DfdlProp::parse_str("{ xs:boolean('bad') }").unwrap(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        // Branch 2: 1-byte string with RecoverableError assert performing integer division by zero.
        // Because failureType is RecoverableError, the runtime evaluation error (`1 idiv 0`)
        // must backtrack to Branch 3 rather than aborting the entire parse.
        let assert_rec_err = b
            .add_term_with_props(
                QName::local("assert_rec_err"),
                TermKind::Element(CompiledElement {
                    name: QName::local("assert_rec_err"),
                    // Consumes 1 byte ("a") from the stream before evaluating the failing assert;
                    // choice rollback must rewind the BitReader back to byte 0.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text string of explicit length 1 byte ("a").
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    // Both `length_prop` and pre-resolved `length` set to 1 byte.
                    length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(1)),
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    asserts: vec![CompiledAssert {
                        // Integer division by zero throws an XPath dynamic error during assert evaluation.
                        test_expr: "{ 1 idiv 0 eq 0 }".into(),
                        test_ast: Some(dfdl_core::expr::parse_expr("1 idiv 0 eq 0").unwrap()),
                        // Expression assert does not use a compiled regex pattern.
                        compiled_regex: None,
                        test_kind: TestKind::Expression,
                        // No custom error message required when failure backtracks.
                        message: None,
                        // `RecoverableError` allows PoU backtracking on assertion/eval failure.
                        failure_type: FailureType::RecoverableError,
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
        // Branch 3: 3-byte string whose setVariable coerces "." ("abc") to xs:int.
        // The runtime coercion failure must roll back both the 3 consumed bytes and any
        // partial statement state, allowing Branch 4 (`ok`) to re-parse "abc".
        let setv_props = ResolvedProperties {
            // Text string of explicit length 3 bytes ("abc").
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            // Read all 3 bytes ("abc") as the element's text value before running `setVariable`.
            length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(3)),
            length: Some(3),
            length_units: LengthUnits::Bytes,
            set_variables_compiled: vec![(
                QName::local("v"),
                // `xs:int(.)` receives `"abc"` at runtime and fails numeric conversion.
                Some(dfdl_core::expr::parse_expr("xs:int(.)").unwrap()),
                "{ xs:int(.) }".into(),
            )],
            ..Default::default()
        };
        // Register branch 3 element `setv_err`.
        let setv_err = b
            .add_term_with_props(
                QName::local("setv_err"),
                TermKind::Element(CompiledElement {
                    name: QName::local("setv_err"),
                    // Parses "abc" as string before `setVariable` fails `xs:int(.)`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                setv_props,
            )
            .unwrap();
        // Branch 4: fallback delimited string consuming "abc" from byte 0.
        let ok_b = b
            .add_term_with_props(
                QName::local("ok"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ok"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited text reads up to EOF ("abc") with no assertions or variable statements.
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        // Choice `ch` tries `[ivc_bad, assert_rec_err, setv_err, ok_b]` in order.
        let ch = b
            .add_term(
                QName::local("ch"),
                // All three leading branches fail at runtime and must roll back cleanly to `ok_b`.
                TermKind::Choice(CompiledChoice {
                    branches: vec![ivc_bad, assert_rec_err, setv_err, ok_b],
                }),
            )
            .unwrap();
        // Sequence `rseq` wraps `ch` inside the root complex element.
        let root_seq = b
            .add_term(
                QName::local("rseq"),
                // Single-member sequence holding the top-level choice PoU.
                TermKind::Sequence(CompiledSequence { members: vec![ch] }),
            )
            .unwrap();
        // Document root element `root`.
        let r = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(root_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Build semantic schema for Part 1 PoU backtracking checks.
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        // Act & Assert (Part 1): all three failing branches backtrack and branch `ok` wins.
        let mut rd = BitReader::new(
            // Byte stream "abc" is matched only by branch 4 (`ok`).
            SliceByteSource::new(b"abc"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Verify `ok` captured the entire "abc" string without consuming from failed branches.
        match &doc.root.as_ref().unwrap().children[0] {
            InfosetNode::Element(e) => {
                // Element name must be `ok` (branch 4) with full value `"abc"`.
                assert_eq!(e.name.local_name, "ok");
                assert_eq!(e.state, ElementState::Value(DfdlValue::String("abc".into())));
            }
        }

        // Part 2: assert missing optional sibling path raises fatal SDE under ProcessingError
        // (assertSDENotPE1), while missing-node eval error propagates as backtrackable PE under RecoverableError.
        // Helper closure constructs `(opt[0..1], choice(b1[assert(../opt eq 1)], b2))`
        // parameterized by the assert's `FailureType`.
        let build_bm_assert = |failure_type: FailureType| -> dfdl_core::schema::semantic::SemanticSchema {
            let mut bm = SchemaBuilder::new();
            // Optional element `opt` initiated by "X:"; absent on input "hi" (`min_occurs = 0`).
            let opt_s = bm
                .add_term_with_props(
                    QName::local("opt"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("opt"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        // Optional element: missing initiator "X:" causes 0 occurrences to be parsed.
                        min_occurs: 0,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Explicit 1-byte integer following initiator "X:".
                        representation: Representation::Text,
                        length_kind: LengthKind::Explicit,
                        length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(1)),
                        length: Some(1),
                        length_units: LengthUnits::Bytes,
                        // Initiator "X:" acts as the discriminator for `opt` presence.
                        initiator_prop: Some(dfdl_core::schema::types::DfdlProp::Constant("X:".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Choice branch 1 (`b1`): asserts `../opt eq 1`, which triggers MissingNode when `opt` is absent.
            let b_assert = bm
                .add_term_with_props(
                    QName::local("b1"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b1"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Delimited string reads "hi" before evaluating the path assertion.
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        asserts: vec![CompiledAssert {
                            // Path `../opt` fails with MissingNode because `opt` had 0 occurrences.
                            test_expr: "{ ../opt eq 1 }".into(),
                            test_ast: Some(dfdl_core::expr::parse_expr("../opt eq 1").unwrap()),
                            compiled_regex: None,
                            test_kind: TestKind::Expression,
                            message: None,
                            // Caller toggles ProcessingError (fatal SDE) vs RecoverableError (backtrack).
                            failure_type,
                        }],
                        ..Default::default()
                    },
                )
                .unwrap();
            // Choice branch 2 (`b2`): unconditional delimited fallback.
            let b_fallback = bm
                .add_term_with_props(
                    QName::local("b2"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b2"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Consumes "hi" once `b1` backtracks under RecoverableError.
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Choice between asserted branch `b1` and fallback branch `b2`.
            let ch_m = bm
                .add_term(
                    QName::local("ch"),
                    TermKind::Choice(CompiledChoice {
                        branches: vec![b_assert, b_fallback],
                    }),
                )
                .unwrap();
            // Sequence `[opt, ch]` ensures `opt` is attempted (and absent) before `ch`.
            let seq_m = bm
                .add_term(
                    QName::local("s"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![opt_s, ch_m],
                    }),
                )
                .unwrap();
            // Document root element `root`.
            let rm = bm
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq_m),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Finalize and validate Part 2 schema for the caller-specified FailureType.
            bm.set_root(rm);
            bm.build_semantic().unwrap()
        };
        // Under ProcessingError, MissingNode in assert escalates to fatal SchemaDefinition.
        let schm = build_bm_assert(FailureType::ProcessingError);
        // Input "hi" lacks initiator "X:", so `opt` has 0 occurrences and `../opt` is missing.
        let mut rdm = BitReader::new(
            SliceByteSource::new(b"hi"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert failure must NOT backtrack to `b2` under ProcessingError.
        let sde_err = ParserEngine::new(&schm, &mut rdm).parse_document().unwrap_err();
        // Verify fatal SchemaDefinitionError (assertSDENotPE1) was raised.
        assert_eq!(sde_err.kind, DFDLErrorKind::SchemaDefinition);

        // Under RecoverableError, MissingNode in assert backtracks cleanly to fallback branch `b2`.
        let schm_rec = build_bm_assert(FailureType::RecoverableError);
        // Fresh BitReader over "hi" at byte 0.
        let mut rdm2 = BitReader::new(
            SliceByteSource::new(b"hi"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parsing succeeds via fallback `b2` because MissingNode is recoverable here.
        let docm = ParserEngine::new(&schm_rec, &mut rdm2).parse_document().unwrap();
        match &docm.root.as_ref().unwrap().children[0] {
            // Confirm `b2` (not `b1`) produced the child element.
            InfosetNode::Element(e) => assert_eq!(e.name.local_name, "b2"),
        }

        // Part 3: setVariable runs before encoding="{ $enc }" on Sequence,
        // and failing NVI default expression restores outer delim_encoding.
        let mut b6 = SchemaBuilder::new();
        // Default encoding variable is "US-ASCII"; sequence overrides it to "UTF-16BE".
        b6.define_variable(
            QName::local("enc"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("US-ASCII".into())),
        );
        // 2-byte UTF-16BE element `u`: expects [0x00, b'A'] -> "A".
        let u16_leaf = b6
            .add_term_with_props(
                QName::local("u"),
                TermKind::Element(CompiledElement {
                    name: QName::local("u"),
                    // String simple type decoded using UTF-16BE character decoder.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    // Explicit UTF-16BE encoding on leaf matches the 2-byte wire payload.
                    encoding: dfdl_core::encoding::EncodingKind::Utf16Be,
                    // Explicit 2-byte length reads exactly one UTF-16BE code unit.
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(2)),
                    length: Some(2),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        // Sequence sets `$enc = 'UTF-16BE'` and evaluates `encoding="{ $enc }"`.
        // `setVariable` must execute before dynamic encoding resolution.
        let seq6_props = ResolvedProperties {
            // Dynamic `encoding="{ $enc }"` parses the resolved string into `EncodingKind`.
            encoding_prop: dfdl_core::schema::types::DfdlProp::parse_with("{ $enc }", |s| {
                dfdl_core::encoding::EncodingKind::parse_name(s).map_err(dfdl_core::encoding::encoding_error_to_dfdl)
            })
            .unwrap(),
            // Executes at sequence entry before `encoding_prop` is evaluated.
            set_variables_compiled: vec![(
                QName::local("enc"),
                Some(dfdl_core::expr::parse_expr("'UTF-16BE'").unwrap()),
                "UTF-16BE".into(),
            )],
            ..Default::default()
        };
        // Register sequence `seq` carrying the dynamic encoding and `setVariable`.
        let seq6 = b6
            .add_term_with_props(
                QName::local("seq"),
                // Wraps the single UTF-16BE leaf element `u`.
                TermKind::Sequence(CompiledSequence {
                    members: vec![u16_leaf],
                }),
                seq6_props,
            )
            .unwrap();
        // Document root element `root` wrapping `seq`.
        let r6 = b6
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq6),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile Part 3 schema.
        b6.set_root(r6);
        let sch6 = b6.build_semantic().unwrap();
        // Act & Assert (Part 3): UTF-16BE bytes [0x00, b'A'] decode to "A".
        let mut rd6 = BitReader::new(
            // 2-byte big-endian UTF-16 code unit for U+0041 ('A').
            SliceByteSource::new(&[0x00, b'A']),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc6 = ParserEngine::new(&sch6, &mut rd6).parse_document().unwrap();
        // Verify child `u` decoded `[0x00, 0x41]` as `"A"`.
        match &doc6.root.as_ref().unwrap().children[0] {
            InfosetNode::Element(e) => {
                assert_eq!(e.state, ElementState::Value(DfdlValue::String("A".into())))
            }
        }

        // Part 4: failing NVI on UTF-16BE optional element restores outer UTF-8 delim_encoding.
        let mut b23 = SchemaBuilder::new();
        // Define scoped variable `$nv` that `bad` will override via `newVariableInstance`.
        b23.define_variable(QName::local("nv"), DfdlSimpleType::Int, Some(DfdlValue::Int(0)));
        // Optional element `bad` switches encoding to Utf16Be and evaluates failing NVI `{ 1 idiv 0 }`.
        let nvi_props = ResolvedProperties {
            representation: Representation::Text,
            // Element-level encoding sets `delim_encoding` to Utf16Be while `bad` is in scope.
            encoding: dfdl_core::encoding::EncodingKind::Utf16Be,
            length_kind: LengthKind::Delimited,
            new_variable_instances_compiled: vec![(
                QName::local("nv"),
                // Division by zero fails when creating the new variable instance at occurrence 0.
                Some(dfdl_core::expr::parse_expr("1 idiv 0").unwrap()),
                Some("{ 1 idiv 0 }".into()),
            )],
            ..Default::default()
        };
        // Register optional element `bad` with its UTF-16BE encoding and failing NVI.
        let nvi_el = b23
            .add_term_with_props(
                QName::local("bad"),
                TermKind::Element(CompiledElement {
                    name: QName::local("bad"),
                    // Text string parsed only if NVI succeeds (it fails at runtime first).
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Optional element (`min_occurs = 0`) creates a PoU around occurrence 0.
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                nvi_props,
            )
            .unwrap();
        // Required element `after` following optional `bad`.
        let after_el = b23
            .add_term_with_props(
                QName::local("after"),
                TermKind::Element(CompiledElement {
                    name: QName::local("after"),
                    // Delimited string reads `"ok"` after the separator.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Uses inherited UTF-8 encoding from `seq` once `bad` rolls back.
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        // Comma-separated sequence `[bad?, after]` using default UTF-8 delimiter encoding.
        let seq23 = b23
            .add_term_with_props(
                QName::local("seq"),
                // Optional `bad` followed by required `after`.
                TermKind::Sequence(CompiledSequence {
                    members: vec![nvi_el, after_el],
                }),
                ResolvedProperties {
                    // Sequence separator "," is encoded in outer UTF-8.
                    separator_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(",".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        // Document root element `root`.
        let r23 = b23
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq23),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b23.set_root(r23);
        let sch23 = b23.build_semantic().unwrap();
        // Wire bytes ",ok" leave occurrence 0 of `bad` empty before the infix comma.
        let mut rd23 = BitReader::new(
            SliceByteSource::new(b",ok"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut p23 = ParserEngine::new(&sch23, &mut rd23);
        // `bad` fails NVI at occurrence 0 -> in-scope failure cleanly rolls back;
        // verify outer `delim_encoding` remains UTF-8 rather than leaking UTF-16BE.
        let _ = p23.parse_document();
        assert_eq!(p23.delim_encoding, dfdl_core::encoding::EncodingKind::Utf8);

        // Part 5: compile-time constant folding still catches static setVariable conversion errors.
        let mut bs_const = SchemaBuilder::new();
        // Variable `c` expects an xs:int value.
        bs_const.define_variable(QName::local("c"), DfdlSimpleType::Int, None);
        // Static expression `xs:int('BEEEP')` fails constant folding during `add_term_with_props`.
        let sc_props = ResolvedProperties {
            set_variables_compiled: vec![(
                QName::local("c"),
                // Constant-foldable invalid integer cast `'BEEEP'` must trigger SDE at compile time.
                Some(dfdl_core::expr::parse_expr("xs:int('BEEEP')").unwrap()),
                "{ xs:int('BEEEP') }".into(),
            )],
            ..Default::default()
        };
        // Attempting to register the term with the invalid static setVariable returns `Err`.
        let err_const = bs_const
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    // Arbitrary simple element hosting the invalid static `setVariable`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Scalar `[1..1]` bounds.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Properties carry `setVariable(c = xs:int('BEEEP'))`.
                sc_props,
            )
            .unwrap_err();
        // Assert static type-conversion error produces SchemaDefinitionError.
        assert_eq!(err_const.kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Differential test verifying exact behavioral parity between the fast-path
    /// expression evaluator (`force_general_expr_eval = false`) and the general XPath 2.0
    /// AST evaluator (`force_general_expr_eval = true`) for `dfdl:occursCount` and
    /// `dfdl:choiceDispatchKey`.
    ///
    /// # Differential Harness
    ///
    /// ```text
    /// data --+--> ParserEngine (force_general_expr_eval = false) --+
    ///        |                                                     |==> assert exact Ok/Err parity
    ///        +--> ParserEngine (force_general_expr_eval = true)  --+
    /// ```
    ///
    /// # Schema Topologies
    ///
    /// ```text
    /// Case 1 (Array + Prefix):
    ///   root -> seq -> [cnt(Byte), tag(UByte), item(0..*, occursCount="{ ../cnt }") -> ch(xsd:string(../tag))]
    ///
    /// Case 2 (Axes, Coercion, Namespace):
    ///   root -> seq -> [tag(UByte|Boolean), pkt -> ch(<dispatch_expr>) -> [a("1"), b_true("true")]]
    ///
    /// Case 2g (Clark Notation):
    ///   root -> seq -> [t:tag({urn:test}tag), pkt -> ch("{ ../{urn:test}tag }") -> [a("1")]]
    /// ```
    ///
    /// # Test Cases Verified
    ///
    /// - **Case 1**: `occursCount="{ ../cnt }"` combined with repeated
    ///   `choiceDispatchKey="{ xsd:string(../tag) }"` using an `xsd:` namespace prefix,
    ///   covering both valid array counts (`cnt = 2`) and negative `occursCount`
    ///   (`cnt = -1` / `0xFF`) `Parse` error parity.
    /// - **Case 2a**: Named `parent::root/tag` succeeds while mismatched
    ///   `parent::wrongRoot/tag` fails with `SchemaDefinition`.
    /// - **Case 2b**: Past-root navigation `../../tag` returns `PastRootNavigation`.
    /// - **Case 2c**: `xs:boolean` tag formats as `"true"`, never coerced to `"1"`.
    /// - **Case 2d**: `disallow_expression_result_coercion` rejects bare integer
    ///   `{ ../tag }` as `SchemaDefinition` while allowing `{ xs:string(../tag) }`.
    /// - **Case 2e**: Rebound `xs:` prefix (`urn:not-xsd`) fails as `SchemaDefinition`
    ///   instead of matching XML Schema namespace.
    /// - **Case 2f**: Named `self::pkt/../tag` succeeds while `self::wrong/../tag` fails
    ///   with `SchemaDefinition` and missing `../noSuchTag` fails with `ExpressionError`
    ///   (`MissingNode`).
    /// - **Case 2g**: Clark-notation path `../{urn:test}tag` resolves a namespaced
    ///   element under `UnqualifiedPathStepPolicy::NoNamespace`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — `dfdl:choiceDispatchKey`
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `dfdl:occursCount`
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — DFDL Expression Language and Path Navigation
    /// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220) — XML Schema `xs:`/`xsd:` Namespace Constructors
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/) — `parent::` and `self::` axis steps
    ///
    /// # Parity Assertions
    ///
    /// - Every `assert_diff_parity` call runs both evaluators from offset `0` and asserts
    ///   identical `InfosetDocument` trees on `Ok` or identical `(kind, code)` on `Err`.
    /// - Negative `occursCount` (`-1`), past-root navigation (`PastRootNavigation`),
    ///   missing-node paths (`MissingNode`), rebound `xs:` prefixes (`SchemaDefinition`),
    ///   and Clark-notation steps (`../{urn:test}tag`) must agree across both engines.
    #[test]
    fn test_differential_fast_path_vs_general_eval_choice_dispatch_and_occurs_count() {
        use dfdl_core::schema::types::{DfdlProp, LengthKind, LengthUnits, OccursCountKind, Representation};
        use dfdl_hir::ir::{CompiledChoice};
        use dfdl_core::types::UnqualifiedPathStepPolicy;

        /// Parses `data` twice against `schema`—first with fast-path expression evaluation
        /// enabled and then with `force_general_expr_eval = true`—and asserts that both
        /// runs produce identical `InfosetDocument` trees or identical error `(kind, code)`.
        ///
        /// # Arguments
        ///
        /// - `schema`: Compiled `SemanticSchema` under test.
        /// - `data`: Raw input byte slice passed to two fresh `BitReader` instances.
        ///
        /// # Returns
        ///
        /// Returns the `Result<InfosetDocument, DFDLError>` produced by the fast-path run
        /// (guaranteed to match the general evaluator's outcome).
        ///
        /// # Parity Invariants
        ///
        /// - Both evaluators receive fresh `BitReader` instances starting at bit offset `0`
        ///   with `MostSignificantBitFirst` bit order and `BigEndian` byte order.
        /// - Any divergence in `Ok` vs `Err`, `InfosetDocument` equality, `DFDLErrorKind`,
        ///   or `Option<DFDLErrorCode>` causes an immediate test panic.
        fn assert_diff_parity(schema: &dfdl_core::schema::semantic::SemanticSchema, data: &[u8]) -> Result<dfdl_core::infoset::InfosetDocument, DFDLError> {
            // Fast-path evaluation pass (`force_general_expr_eval = false`):
            // exercises compiled/specialized evaluators for simple path expressions.
            let mut r_fast = BitReader::new(
                // Wrap test payload in an in-memory byte source starting at bit 0.
                SliceByteSource::new(data),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut eng_fast = ParserEngine::new(schema, &mut r_fast);
            // Explicitly enable fast-path expression evaluation.
            eng_fast.set_force_general_expr_eval(false);
            let res_fast = eng_fast.parse_document();

            // General XPath AST evaluation pass (`force_general_expr_eval = true`):
            // bypasses fast paths to exercise the full XPath 2.0 AST interpreter.
            let mut r_gen = BitReader::new(
                // Fresh byte source ensures identical initial stream position and framing.
                SliceByteSource::new(data),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut eng_gen = ParserEngine::new(schema, &mut r_gen);
            // Force general AST evaluation for every expression in the schema.
            eng_gen.set_force_general_expr_eval(true);
            let res_gen = eng_gen.parse_document();

            // Assert exact parity on both Ok infosets and Err (kind, code) pairs.
            match (&res_fast, &res_gen) {
                // Both succeeded: full InfosetDocument trees (structure + typed values) must match.
                (Ok(df), Ok(dg)) => assert_eq!(df, dg, "differential infoset mismatch"),
                // Both failed: error classification (`kind`) and specific diagnostic (`code`) must match.
                (Err(ef), Err(eg)) => {
                    assert_eq!(ef.kind, eg.kind, "differential error kind mismatch: fast={ef:?} vs gen={eg:?}");
                    assert_eq!(ef.code, eg.code, "differential error code mismatch: fast={ef:?} vs gen={eg:?}");
                }
                // Divergence between Ok and Err indicates a semantic bug in one evaluator route.
                _ => panic!("differential Ok/Err mismatch: fast={res_fast:?} vs gen={res_gen:?}"),
            }
            res_fast
        }

        // Shared 1-byte big-endian binary property template used by scalar fields below.
        let bin_byte = ResolvedProperties {
            // Binary representation reads raw integer/boolean bits without text decoding.
            representation: Representation::Binary,
            byte_order: ByteOrder::BigEndian,
            // Explicit 1-byte width keeps every test element self-contained on the wire.
            length_kind: LengthKind::Explicit,
            length: Some(1),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };

        // Case 1: occursCount="{ ../cnt }" + repeated choiceDispatchKey="{ xsd:string(../tag) }"
        // with `xsd:` prefix namespace alias & array occurrences.
        // Bind `xsd` prefix (instead of `xs`) to XML Schema namespace URI to test prefix resolution.
        let xsd_ns = vec![
            (String::from("xsd"), String::from(dfdl_expression::functions::XSD_NS)),
        ];
        let mut b1 = dfdl_hir::builder::SchemaBuilder::new();
        // Signed 1-byte `cnt` allows testing negative `occursCount` (0xFF -> -1).
        let cnt_id = b1
            .add_term_with_props(
                QName::local("cnt"),
                TermKind::Element(CompiledElement {
                    name: QName::local("cnt"),
                    // `DfdlSimpleType::Byte` decodes 0xFF as -1 to exercise negative count error.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Byte),
                    // Required scalar header field `[1..1]`.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // 1-byte big-endian binary properties.
                bin_byte.clone(),
            )
            .unwrap();
        // Unsigned 1-byte `tag` read by choiceDispatchKey.
        let tag_id = b1
            .add_term_with_props(
                QName::local("tag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tag"),
                    // `UnsignedByte` holds tag values 1..255 used as choice branch keys.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required scalar discriminator field `[1..1]`.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // 1-byte big-endian binary properties.
                bin_byte.clone(),
            )
            .unwrap();
        // Choice branch A (`optA`): 1-byte unsigned integer selected when dispatch key == "1".
        let br_a = b1
            .add_term_with_props(
                QName::local("optA"),
                TermKind::Element(CompiledElement {
                    name: QName::local("optA"),
                    // Leaf payload byte inside each chosen `item`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Matches `{ xsd:string(../tag) }` when `tag == 1`.
                    choice_branch_key: Some(String::from("1")),
                    ..bin_byte.clone()
                },
            )
            .unwrap();
        // Choice branch B (`optB`): 1-byte unsigned integer selected when dispatch key == "2".
        let br_b = b1
            .add_term_with_props(
                QName::local("optB"),
                TermKind::Element(CompiledElement {
                    name: QName::local("optB"),
                    // Leaf payload byte inside each chosen `item`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Matches `{ xsd:string(../tag) }` when `tag == 2`.
                    choice_branch_key: Some(String::from("2")),
                    ..bin_byte.clone()
                },
            )
            .unwrap();
        // Choice dispatched via `xsd:string(../tag)` using explicit `xsd` namespace binding.
        // Path `../tag` navigates out of `item` (the complex element wrapping `ch`) to sibling `tag`.
        let ch_id = b1
            .add_term_with_props(
                QName::local("ch"),
                // Choice selects between 1-byte `optA` ("1") and 1-byte `optB` ("2").
                TermKind::Choice(CompiledChoice {
                    branches: vec![br_a, br_b],
                }),
                ResolvedProperties {
                    // Pre-parse AST and attach `xsd:` namespace scope for dispatch evaluation.
                    choice_dispatch_key: Some(String::from("{ xsd:string(../tag) }")),
                    choice_dispatch_key_ast: Some(Box::new(dfdl_core::expr::parse_expr("xsd:string(../tag)").unwrap())),
                    // Bind `xsd` to XML Schema URI so `xsd:string(...)` resolves properly.
                    in_scope_namespaces: xsd_ns.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        // Repeated `item` array element driven by `occursCount="{ ../cnt }"`.
        // `OccursCountKind::Expression` evaluates `../cnt` once before parsing the array.
        let item_id = b1
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    // Complex choice content is instantiated `cnt` times.
                    type_ir: CompiledType::Complex(ch_id),
                    // Array bounds `[0..unbounded]` defer exact count to `occursCount`.
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Expression mode evaluates `{ ../cnt }` relative to the parent `root` context.
                    occurs_count_kind: OccursCountKind::Expression,
                    // Evaluates `../cnt` relative to `item` (resolving sibling `cnt` under `root`).
                    occurs_count_prop: Some(DfdlProp::expression(
                        "{ ../cnt }",
                        dfdl_core::expr::parse_expr("../cnt").unwrap(),
                    )),
                    // Propagate `xsd` namespace bindings onto the array element as well.
                    in_scope_namespaces: xsd_ns,
                    ..Default::default()
                },
            )
            .unwrap();
        // Sequence `[cnt, tag, item*]` inside `root`.
        let seq1 = b1
            .add_term(
                QName::local("seq"),
                // Ordered wire layout: 1-byte `cnt`, 1-byte `tag`, then `cnt` occurrences of `item`.
                TermKind::Sequence(CompiledSequence {
                    members: vec![cnt_id, tag_id, item_id],
                }),
            )
            .unwrap();
        // Root element for Case 1 differential parity checks.
        let root1 = b1
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    // Root complex type hosts `seq1`.
                    type_ir: CompiledType::Complex(seq1),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile Case 1 schema and validate parity on positive & negative counts.
        b1.set_root(root1);
        let sch1 = b1.build_semantic().unwrap();

        // Repeated occurrence (`cnt = 2`, `tag = 2`, `items = [77, 88]`):
        // both evaluators must produce identical `optB` arrays `[77, 88]`.
        assert_diff_parity(&sch1, &[2, 2, 77, 88]).unwrap();
        // Negative `occursCount` (`cnt = -1 = 0xFF`) must yield identical `Parse` error on both routes.
        let neg_err = assert_diff_parity(&sch1, &[0xFF, 1, 10]).unwrap_err();
        assert_eq!(neg_err.kind, DFDLErrorKind::Parse);

        // Case 2: Named axis errors, past-root navigation, rebound `xs:` prefix, and strict coercion.
        // Closure factory builds `(root -> seq -> (tag, pkt -> choice(a["1"], b_true["true"])))`
        // parameterized by dispatch expression, namespace bindings, coercion flag, and `tag` type.
        let build_choice_schema = |dispatch_expr: &str,
                                   ns: Vec<(String, String)>,
                                   disallow_coercion: bool,
                                   tag_type: DfdlSimpleType| {
            let mut b = dfdl_hir::builder::SchemaBuilder::new();
            // Enforce strict unqualified path step matching (only unprefixed local elements match).
            b.unqualified_path_step_policy = UnqualifiedPathStepPolicy::NoNamespace;
            // Control whether bare non-string results in choiceDispatchKey are rejected.
            b.set_disallow_expression_result_coercion(disallow_coercion);
            // Configure binary boolean representations (1 -> true, 0 -> false) for Boolean tag tests.
            let mut tag_props = bin_byte.clone();
            tag_props.boolean_mut().binary_boolean_true_rep = dfdl_core::schema::types::BinaryBooleanRep::Value(1);
            tag_props.boolean_mut().binary_boolean_false_rep = dfdl_core::schema::types::BinaryBooleanRep::Value(0);
            // Element `tag` whose simple type varies per sub-test (UnsignedByte vs Boolean).
            let t = b
                .add_term_with_props(
                    QName::local("tag"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("tag"),
                        // Parameterized simple type drives value-to-string dispatch formatting.
                        type_ir: CompiledType::Simple(tag_type),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    tag_props,
                )
                .unwrap();
            // Branch `a`: selected when dispatch key string is `"1"`.
            let a = b
                .add_term_with_props(
                    QName::local("a"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("a"),
                        // Reads the 2nd wire byte (e.g., 9) when branch `"1"` is chosen.
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Exact string match for integer tag `1`.
                        choice_branch_key: Some(String::from("1")),
                        ..bin_byte.clone()
                    },
                )
                .unwrap();
            // Branch `b_true`: selected when dispatch key string is `"true"` (Boolean tag).
            let b_true = b
                .add_term_with_props(
                    QName::local("b_true"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b_true"),
                        // Reads the 2nd wire byte (e.g., 55) when branch `"true"` is chosen.
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Exact string match for Boolean tag `true` (never `"1"`).
                        choice_branch_key: Some(String::from("true")),
                        ..bin_byte.clone()
                    },
                )
                .unwrap();
            // Choice `ch` inside `pkt`: evaluates `dispatch_expr` with `ns` bindings.
            let ch = b
                .add_term_with_props(
                    QName::local("ch"),
                    TermKind::Choice(CompiledChoice {
                        branches: vec![a, b_true],
                    }),
                    ResolvedProperties {
                        // Wrap raw expression text in `{ ... }` for DFDL expression syntax.
                        choice_dispatch_key: Some(alloc::format!("{{ {dispatch_expr} }}")),
                        // Pre-parse XPath AST so general evaluator and fast path share the same AST.
                        choice_dispatch_key_ast: Some(Box::new(dfdl_core::expr::parse_expr(dispatch_expr).unwrap())),
                        // Attach caller-supplied namespace prefix map (empty or rebound `xs:`).
                        in_scope_namespaces: ns,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Complex element `pkt` providing context node `self::pkt` for path expressions in `ch`.
            let pkt = b
                .add_term(
                    QName::local("pkt"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("pkt"),
                        // Complex type wraps `ch` so `../tag` walks from `pkt` up to `root` and down to `tag`.
                        type_ir: CompiledType::Complex(ch),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Sequence `[tag, pkt]` inside `root`.
            let seq = b
                .add_term(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![t, pkt],
                    }),
                )
                .unwrap();
            // Root element `root`.
            let root = b
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Compile schema for the parameterized choice dispatch sub-test.
            b.set_root(root);
            b.build_semantic().unwrap()
        };

        // 2a. Valid `parent::root/tag` succeeds (parent of `pkt` is `root`), whereas
        // `parent::wrongRoot/tag` fails at schema/path validation with `SchemaDefinition`.
        // Wire bytes `[1, 9]`: `tag = 1` selects branch `a`, which consumes `9`.
        let sch_ok_axis = build_choice_schema("parent::root/tag", vec![], false, DfdlSimpleType::UnsignedByte);
        // Must succeed identically under both fast-path and general evaluators.
        assert_diff_parity(&sch_ok_axis, &[1, 9]).unwrap();

        // Mismatched node test `parent::wrongRoot` cannot match `root` -> SchemaDefinition.
        let sch_bad_axis = build_choice_schema("parent::wrongRoot/tag", vec![], false, DfdlSimpleType::UnsignedByte);
        // Both evaluators must reject the wrong parent name test with SchemaDefinition.
        let e_axis = assert_diff_parity(&sch_bad_axis, &[1, 9]).unwrap_err();
        assert_eq!(e_axis.kind, DFDLErrorKind::SchemaDefinition);

        // 2b. Past-root navigation `../../tag` steps above `root` and yields `PastRootNavigation`.
        let sch_past_root = build_choice_schema("../../tag", vec![], false, DfdlSimpleType::UnsignedByte);
        // Stepping above `root` from `pkt` (`..` -> `root`, `..` -> past root) fails consistently.
        let e_past = assert_diff_parity(&sch_past_root, &[1, 9]).unwrap_err();
        // Verify exact error code parity for stepping past the document root.
        assert_eq!(e_past.code, Some(dfdl_core::error::DFDLErrorCode::PastRootNavigation));

        // 2c. Boolean tag (wire byte 1 = true) must format as "true" (selecting `b_true`),
        // never coerced to integer "1" (which would erroneously select `a`).
        let sch_bool = build_choice_schema("../tag", vec![], false, DfdlSimpleType::Boolean);
        // Wire bytes `[1, 55]`: `tag = true`, `b_true = 55`.
        let doc_bool = assert_diff_parity(&sch_bool, &[1, 55]).unwrap();
        let root_children = &doc_bool.root.unwrap().children;
        // Confirm child 1 (`pkt`) selected `b_true` rather than `a`.
        assert!(matches!(
            &root_children[1],
            InfosetNode::Element(pkt_el)
                if matches!(pkt_el.children.first(), Some(InfosetNode::Element(el)) if el.name.local_name == "b_true")
        ));

        // 2d. Strict coercion (`disallow_coercion = true`) rejects bare integer `{ ../tag }`
        // as `SchemaDefinition` while allowing explicit `{ xs:string(../tag) }`.
        let sch_strict_bare = build_choice_schema("../tag", vec![], true, DfdlSimpleType::UnsignedByte);
        // Implicit integer-to-string coercion is forbidden when strict coercion is active.
        let e_strict = assert_diff_parity(&sch_strict_bare, &[1, 9]).unwrap_err();
        // Bare integer path violates strict string return-type requirement for choiceDispatchKey.
        assert_eq!(e_strict.kind, DFDLErrorKind::SchemaDefinition);

        // Explicit `xs:string(...)` constructor satisfies strict coercion check.
        let sch_strict_cast = build_choice_schema("xs:string(../tag)", vec![], true, DfdlSimpleType::UnsignedByte);
        // Explicit cast returns xs:string directly, so both evaluators accept `[1, 9]`.
        assert_diff_parity(&sch_strict_cast, &[1, 9]).unwrap();

        // 2e. Rebound `xs:` prefix (`urn:not-xsd`) fails consistently as `SchemaDefinition`
        // instead of falsely matching the XML Schema namespace.
        let rebound_ns = vec![(String::from("xs"), String::from("urn:not-xsd"))];
        let sch_rebound = build_choice_schema("xs:string(../tag)", rebound_ns, false, DfdlSimpleType::UnsignedByte);
        // Evaluating `xs:string` must consult the bound URI `urn:not-xsd`, not assume XSD.
        let e_rebound = assert_diff_parity(&sch_rebound, &[1, 9]).unwrap_err();
        // Unrecognized function `{urn:not-xsd}string` must fail identically in both evaluators.
        assert_eq!(e_rebound.kind, DFDLErrorKind::SchemaDefinition);

        // 2f. Named `self::pkt/../tag` succeeds while `self::wrong/../tag` fails with `SchemaDefinition`
        // and missing `../noSuchTag` fails identically with `ExpressionError(MissingNode)`.
        // `self::pkt` matches context element `pkt`, then `../tag` resolves sibling `tag`.
        let sch_self_ok = build_choice_schema("self::pkt/../tag", vec![], false, DfdlSimpleType::UnsignedByte);
        // Confirm named `self::` step succeeds identically on `[1, 9]`.
        assert_diff_parity(&sch_self_ok, &[1, 9]).unwrap();

        // `self::wrong` mismatches `pkt` -> fails with SchemaDefinition on both evaluators.
        let sch_self_bad = build_choice_schema("self::wrong/../tag", vec![], false, DfdlSimpleType::UnsignedByte);
        // Name test failure on `self::` axis is a schema definition error.
        let e_self_bad = assert_diff_parity(&sch_self_bad, &[1, 9]).unwrap_err();
        assert_eq!(e_self_bad.kind, DFDLErrorKind::SchemaDefinition);

        // Non-existent child `noSuchTag` under `root` raises ExpressionError(MissingNode).
        let sch_missing = build_choice_schema("../noSuchTag", vec![], false, DfdlSimpleType::UnsignedByte);
        let e_missing = assert_diff_parity(&sch_missing, &[1, 9]).unwrap_err();
        // Verify both kind (ExpressionError) and code (MissingNode).
        assert_eq!(e_missing.kind, DFDLErrorKind::ExpressionError);
        assert_eq!(e_missing.code, Some(dfdl_core::error::DFDLErrorCode::MissingNode));

        // 2g. Clark `{urn:test}tag` resolves namespaced element under `UnqualifiedPathStepPolicy::NoNamespace`.
        // Construct AST path `../{urn:test}tag` directly to exercise Clark-notation matching.
        let clark_path = dfdl_core::types::InfosetPath::from_parts(
            vec![String::from(".."), String::from("{urn:test}tag")],
            false,
        );
        let mut b_ns = dfdl_hir::builder::SchemaBuilder::new();
        // NoNamespace policy ensures unprefixed steps never match namespaced `{urn:test}tag`,
        // forcing Clark notation `{urn:test}tag` to match explicitly by namespace URI + local name.
        b_ns.unqualified_path_step_policy = UnqualifiedPathStepPolicy::NoNamespace;
        // Namespaced element `{urn:test}tag` with prefix `t`.
        let t_ns = b_ns
            .add_term_with_props(
                QName::with_namespace("urn:test", "tag", Some("t")),
                TermKind::Element(CompiledElement {
                    // Explicit namespace URI "urn:test" and local name "tag".
                    name: QName::with_namespace("urn:test", "tag", Some("t")),
                    // 1-byte unsigned integer value `1` on the wire.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // 1-byte big-endian binary properties.
                bin_byte.clone(),
            )
            .unwrap();
        // Local branch `a` matched when `{urn:test}tag` evaluates to "1".
        let a_ns = b_ns
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    // 1-byte unsigned integer payload (`42`) parsed inside chosen branch `a`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Matches `{urn:test}tag == 1` converted to string `"1"`.
                    choice_branch_key: Some(String::from("1")),
                    ..bin_byte.clone()
                },
            )
            .unwrap();
        // Choice dispatches via explicit Clark-notation AST path `../{urn:test}tag`.
        let ch_ns = b_ns
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: vec![a_ns],
                }),
                ResolvedProperties {
                    choice_dispatch_key: Some(String::from("{ ../{urn:test}tag }")),
                    // Directly supply `ExprAst::Path(clark_path)` to bypass prefix lookup.
                    choice_dispatch_key_ast: Some(Box::new(dfdl_core::expr::ExprAst::Path(clark_path))),
                    ..Default::default()
                },
            )
            .unwrap();
        // Complex element `pkt` hosting `ch_ns`.
        let pkt_ns = b_ns
            .add_term(
                QName::local("pkt"),
                TermKind::Element(CompiledElement {
                    name: QName::local("pkt"),
                    // Complex type provides the `..` parent step back to `root`.
                    type_ir: CompiledType::Complex(ch_ns),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Sequence `[t:tag, pkt]` inside `root`.
        let seq_ns = b_ns
            .add_term(
                QName::local("seq"),
                // Ordered members: namespaced `t:tag` followed by `pkt`.
                TermKind::Sequence(CompiledSequence {
                    members: vec![t_ns, pkt_ns],
                }),
            )
            .unwrap();
        // Document root element `root`.
        let root_ns = b_ns
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    // Complex type wraps `seq_ns`.
                    type_ir: CompiledType::Complex(seq_ns),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Build Case 2g semantic schema and verify parity on `[1, 42]`.
        b_ns.set_root(root_ns);
        let sch_clark = b_ns.build_semantic().unwrap();
        // Assert: tag=1 dispatches to `a` (reading 42) identically in fast-path and general eval.
        assert_diff_parity(&sch_clark, &[1, 42]).unwrap();
    }

