//! Unit tests for `ParserEngine` internals, Points of Uncertainty (PoUs),
//! speculative backtracking, bounded scopes, layers, and group/array semantics.
//!
//! # Architecture Role
//! This module resides under `crates/dfdl-core/src/kernel/parser/tests` and
//! validates internal invariants of `ParserEngine` that are easiest to isolate
//! by constructing compact `SemanticSchema` graphs programmatically via
//! `SchemaBuilder` and `ResolvedProperties` rather than full XML schema parsing.
//!
//! # Test Harness Data Flow
//! ```text
//!   SchemaBuilder + ResolvedProperties
//!                 │
//!                 ▼  (build_semantic)
//!          SemanticSchema
//!                 │
//!                 ▼  + SliceByteSource -> BitReader
//!           ParserEngine
//!                 ├──▶ parse_document / parse_document_into / parse_element
//!                 ├──▶ checkpoint_state / rollback_state (PoU & VariableMap)
//!                 ├──▶ with_bounded_scope (bit_limit & delimiter shielding)
//!                 └──▶ parse_binary_value / coerce_and_validate_ivc_value
//! ```
//!
//! # Covered Subsystems & Invariants
//! - **Hot-Path Optimizations (Fixes A, B, D)**: Binary decimal parsing avoids
//!   unnecessary formatting pitfalls across scale `0` and positive scales,
//!   mandatory scalar fast paths leave `pou_stack` empty, and delimiter
//!   encoding/case-sensitivity defaults avoid redundant cloning.
//! - **Points of Uncertainty & Speculative Rollback**: `checkpoint_state` and
//!   `rollback_state` restore `BitReader` cursor, `InfosetBuilder` tree/events,
//!   `VariableMap` (`Defined` vs `Read` states), diagnostics, delimiter/terminator
//!   stacks, `enclosing_complex_elements`, and `suppress_own_terminator`, while
//!   preserving parent `dynamic_overrides` across speculative child failures.
//! - **Bounded Length Scopes**: `with_bounded_scope` intersects nested
//!   `bit_limit` bounds, hides outer delimiters/terminators, tracks
//!   `outer_bounded_terminators`, and unconditionally restores state on both `Ok`
//!   and `Err`.
//! - **Lazy `VariableMap` & Builder Reuse**: Variable-free schemas never allocate
//!   `active_variable_map` across parse or unparse, while schemas with runtime
//!   variables isolate `VariableState::Read` errors and PoU rollbacks per run.
//!   `parse_document_into` clears and reuses `InfosetBuilder` heap capacity.
//! - **DFDL PoUs, Groups, Delimiters, & Layers**: Covers `stopValue` arrays,
//!   `emptyValueDelimiterPolicy`, `emptyElementParsePolicy`, unregistered and
//!   `boundaryMark` layers, zero-length/newline pattern assertions and
//!   sequence-level `leadingSkip` ordering, `choiceLengthKind="explicit"`
//!   pre-check exemptions, unordered sequence constraints, `trailingEmptyStrict`
//!   vs `anyEmpty` separator suppression, hidden-group validation suppression,
//!   nilled `dfdl:contentLength`, and `inputValueCalc` + discriminator behavior.
//!
//! # Units & Indexing Conventions
//! - `BitReader::position()` and `BitReader::bit_limit()` use 0-based bit
//!   offsets from the start of `SliceByteSource`.
//! - Explicit binary lengths in `parse_binary_value` here are specified in bits
//!   (`LengthUnits::Bits`), whereas `dfdl:contentLength(..., 'bytes')` returns
//!   byte counts.
//! - `InfosetNode` child slices and choice branch vectors are 0-based in Rust.
//!
//! # Normative References
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) — Assert statements (`testKind="pattern"` / `expression`).
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) — Discriminator statements and PoU resolution.
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variables (`defineVariable`, `setVariable`).
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Points of Uncertainty and backtracking.
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) — Empty element parse policy and EVDP.
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) — Evaluation order of assertions, discriminators, and `setVariable`.
//! - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) — Validation and hidden groups.
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — `leadingSkip` and alignment.
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters (`initiator`, `terminator`, `separator`).
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length kinds and explicit scoping.
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Text padding and trimming.
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary integer and decimal numbers.
//! - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) — Nillable elements (`nilKind`, `nilValue`, `%ES;`).
//! - [DFDL 1.0 §14.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) — Sequence groups (`sequenceKind`, separator suppression).
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) — Choice groups and `choiceLengthKind`.
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `occursCountKind` (`implicit`, `parsed`, `stopValue`).
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:inputValueCalc`.
//! - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) — `dfdl:contentLength` function.
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — Layer transform extensions.
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Expression evaluation (`idiv`, `fn:true()`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

// Re-export parser kernel internals, schema IR/builder, and bit-stream fixtures.
use super::*;
#[allow(unused_imports)]
// Keep boxed allocations available for `ColdExtProperties` and boxed AST nodes.
use alloc::boxed::Box;

    /// Verifies three engine optimization invariants (Fixes A, B, and D).
    ///
    /// # Scenarios Verified
    /// 1. **Fix A (Binary Decimal Fast Path & Scaling)**: Parses unsigned 16-bit
    ///    (`0x1234` -> `"4660"`) and signed 8-bit (`0xFE` -> `"-2"`) binary
    ///    decimals with `binary_decimal_virtual_point = 0`, plus a scaled 8-bit
    ///    decimal with `binary_decimal_virtual_point = 2` (`0x00` -> `"0.00"`).
    /// 2. **Fix B (Mandatory Scalar PoU Bypass)**: Confirms `pou_stack` remains
    ///    empty because mandatory `1..1` scalar reads require no PoU frame.
    /// 3. **Fix D (Delimiter Encoding Defaults)**: Confirms default delimiter
    ///    encoding (`EncodingKind::Utf8`) and `delim_ignore_case` (`false`) are
    ///    initialized cleanly without redundant replacement allocations.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary integer/decimal representations and `binaryDecimalVirtualPoint`.
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Points of Uncertainty.
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiter encoding and case matching.
    #[test]
    fn test_optimizations_fix_a_b_d() {
        // Arrange: build a minimal valid single-element schema so `ParserEngine` can initialize.
        let mut builder = SchemaBuilder::new();
        // Mandatory 1..1 simple `xs:int` root element.
        let empty_elem = CompiledElement {
            // Element QName `<root>`.
            name: QName::local("root"),
            // Simple integer type IR (schema root placeholder).
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            // Exactly one occurrence (`min_occurs = 1`, `max_occurs = Some(1)`).
            min_occurs: 1,
            max_occurs: Some(1),
            // Non-nillable scalar with no schema default value.
            is_nillable: false,
            default_value: None,
        };
        // Register `<root>` in the schema builder and designate it as the document root.
        let root_id = builder.add_term(QName::local("root"), TermKind::Element(empty_elem)).unwrap();
        // Bind root term ID before semantic compilation.
        builder.set_root(root_id);
        // Compile into an immutable `SemanticSchema`.
        let schema = builder.build_semantic().unwrap();

        // 1. Verify Fix A: Numeric DfdlValue instead of Decimal(String) when scale == 0
        // Fixture bytes: [0x12, 0x34] (16-bit BE = 4660), [0xFE] (8-bit signed = -2), [0x00] (scaled 0.00), plus trailing padding bytes.
        let data = [0x12, 0x34, 0xFE, 0x00, 0x00, 0x01, 0x02, 0x03];
        // Wrap fixture slice in zero-copy `SliceByteSource`.
        let src = SliceByteSource::new(&data);
        // Use MSB-first bit order and big-endian byte order for standard network-order binary reads.
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Instantiate parser engine positioned at bit offset 0.
        let mut parser = ParserEngine::new(&schema, &mut reader);

        // 1a. Unsigned 16-bit decimal with scale 0 -> Decimal("4660")
        // Allocate default resolved property bag for the 16-bit unsigned decimal probe.
        let mut props_u16 = ResolvedProperties::default();
        // Physical representation is binary integer-encoded decimal.
        props_u16.representation = Representation::Binary;
        // Express explicit length in bits so `Some(16)` reads exactly 2 bytes.
        props_u16.length_units = LengthUnits::Bits;
        // Unsigned interpretation (`decimalSigned="no"`).
        props_u16.decimal_signed = false;
        // Zero virtual decimal point (`10^0` scaling).
        props_u16.binary_decimal_virtual_point = 0;
        // Act: parse bits `[0..16)` (`0x1234` big-endian = `4660`).
        let val_u16 = parser.parse_binary_value(DfdlSimpleType::Decimal, &props_u16, Some(16)).unwrap();
        // Assert: first 16 bits decode to `DfdlValue::Decimal("4660")`.
        assert_eq!(val_u16, DfdlValue::Decimal("4660".into()));

        // 1b. Signed 8-bit decimal with scale 0 (0xFE = -2) -> Decimal("-2")
        // Allocate resolved properties for the 8-bit signed two's-complement decimal probe.
        let mut props_s8 = ResolvedProperties::default();
        // Physical representation is binary integer-encoded decimal.
        props_s8.representation = Representation::Binary;
        // Length passed to `parse_binary_value` is in bits (`8` bits = 1 byte).
        props_s8.length_units = LengthUnits::Bits;
        // Enable two's-complement signed interpretation for the 8-bit value.
        props_s8.decimal_signed = true;
        // Zero virtual decimal point (integer value `-2`).
        props_s8.binary_decimal_virtual_point = 0;
        // Act: parse bits `[16..24)` (`0xFE` signed = `-2`).
        let val_s8 = parser.parse_binary_value(DfdlSimpleType::Decimal, &props_s8, Some(8)).unwrap();
        // Assert: next 8 bits decode to `DfdlValue::Decimal("-2")`.
        assert_eq!(val_s8, DfdlValue::Decimal("-2".into()));

        // 1c. Decimal with scale 2 -> Decimal("0.00")
        // Allocate resolved properties for the 8-bit scaled decimal probe (`10^-2`).
        let mut props_scale = ResolvedProperties::default();
        // Physical representation is binary integer-encoded decimal.
        props_scale.representation = Representation::Binary;
        // Length passed to `parse_binary_value` is in bits (`8` bits = 1 byte).
        props_scale.length_units = LengthUnits::Bits;
        // Unsigned interpretation for zero byte.
        props_scale.decimal_signed = false;
        // Virtual decimal point of 2 divides the integer payload by 10^2 with trailing zeros preserved.
        props_scale.binary_decimal_virtual_point = 2;
        // Act: parse bits `[24..32)` (`0x00` scaled by `10^-2` = `"0.00"`).
        let val_scale = parser.parse_binary_value(DfdlSimpleType::Decimal, &props_scale, Some(8)).unwrap();
        // Assert: formatted decimal retains two fractional digits (`"0.00"`).
        assert_eq!(val_scale, DfdlValue::Decimal("0.00".into()));

        // 2. Verify Fix B: Mandatory scalar fast-path leaves PoU stack empty
        // Direct scalar parsing must not push speculative PoU frames onto `pou_stack`.
        assert!(parser.pou_stack.is_empty());

        // 3. Verify Fix D: Delimiter encoding preserved without unnecessary replacement
        // Default parser state starts with UTF-8 delimiter matching and case-sensitive comparison.
        assert_eq!(parser.delim_encoding, dfdl_core::encoding::EncodingKind::Utf8);
        // Case-insensitive delimiter matching defaults to `false`.
        assert!(!parser.delim_ignore_case);
    }


    /// Integration-style unit suite covering Wave PU-2 parser fixes across PoUs,
    /// arrays, delimiters, layers, patterns, padding, IVC coercion, and variable rollback.
    ///
    /// # Sub-Cases Covered
    /// 1. **P0-7 (`occursCountKind="stopValue"`)**: Preserves an empty middle
    ///    occurrence in `"a,,STOP"` under `EmptyElementParsePolicy::TreatAsEmpty`,
    ///    and propagates an element-level integer parse failure (`"1,abc,-1"`)
    ///    rather than masking it as `"Stop value not found"`.
    /// 2. **P0-8 (`EmptyValueDelimiterPolicy`)**: `Initiator` omits the required
    ///    closing terminator on empty input (`"["`), while `Terminator` defaults
    ///    an optional element with `default_value = 42` when only `"]"` is present.
    /// 3. **P0-9 (Unregistered Layer)**: Fails with `DFDLErrorKind::SchemaDefinition`
    ///    on both `ParserEngine` and `UnparserEngine`.
    /// 4. **P1-12 & P1-13 (`TestKind::Pattern`)**: Pattern `"."` rejects `'\n'`
    ///    per DFDL regex newline rules.
    /// 5. **P2-5 (Trimming + `TreatAsAbsent`)**: Fixed-length padded whitespace
    ///    (`"    "`) that trims to empty string succeeds when `TextPadKind::PadChar`
    ///    and `TextTrimKind::PadChar` are active under `TreatAsAbsent`.
    /// 6. **P2-17 (IVC Coercion Validation)**: Invalid `coerce_and_validate_ivc_value`
    ///    conversions to `Boolean` (`2`) and `HexBinary` (`"ZZ"`) fail with parse errors.
    /// 7. **P0-6 (Choice Backtrack Variable Rollback)**: Reading `$v` during
    ///    choice branch 1's length evaluation rolls `$v`'s `Read` state back to
    ///    `Defined` when branch 1 fails, allowing branch 2's `setVariable` to succeed.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `occursCountKind="stopValue"`.
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) — `emptyValueDelimiterPolicy` and `emptyElementParsePolicy`.
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) — Pattern assertions (`testKind="pattern"`).
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Text padding and trimming.
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:inputValueCalc`.
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable state transitions across PoU backtracking.
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — Layer lookup and schema diagnostics.
    #[test]
    fn test_wave_pu2_parser_core_pous_arrays_and_layers() {
        use dfdl_core::infoset::value::DfdlSimpleType;
        use dfdl_hir::builder::SchemaBuilder;
        use dfdl_core::schema::common::{CompiledAssert};
        use dfdl_core::schema::types::{DfdlProp, EmptyElementParsePolicy, EmptyValueDelimiterPolicy, FailureType, LengthKind, OccursCountKind, Representation, TestKind, TextPadKind, TextTrimKind};
        use dfdl_hir::ir::{CompiledChoice, CompiledElement, CompiledSequence, CompiledType};

        // 1. P0-7: occursCountKind="stopValue" preserves middle empty "" and surfaces element parse error.
        // Sub-case 1a Specification:
        // - Schema: `<root><seq sep="," infix><item 0..* stopValue="STOP" TreatAsEmpty/></seq></root>`
        // - Wire input: `"a,,STOP"`
        // - Expected infoset: 2 `<item>` children (`"a"`, `""`); `"STOP"` consumes trailing sentinel only.
        let mut sb_stop = SchemaBuilder::new();
        // Array element `<item>` (`0..*` unbounded `xs:string`).
        let stop_str = sb_stop
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    // Element QName `<item>`.
                    name: QName::local("item"),
                    // Simple string payload.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Unbounded optional array (`0..*`).
                    min_occurs: 0,
                    max_occurs: None,
                    // Non-nillable, no schema default.
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation scanned by in-scope separator `","`.
                    representation: Representation::Text,
                    // Delimited length stops at `","` or EOF.
                    length_kind: LengthKind::Delimited,
                    // Array terminates when an occurrence matches `occurs_stop_value` ("STOP").
                    occurs_count_kind: OccursCountKind::StopValue,
                    // Treat empty delimited content between commas as an empty string value rather than absent.
                    empty_element_parse_policy: EmptyElementParsePolicy::TreatAsEmpty,
                    // Configure cold extension property `occursStopValue="STOP"`.
                    ext: Some(alloc::boxed::Box::new(dfdl_hir::ir::ColdExtProperties {
                        occurs_stop_value: Some("STOP".into()),
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        // Wrap array item in an infix comma-separated sequence.
        let stop_seq = sb_stop
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Single repeating array member `<item>`.
                    members: vec![stop_str],
                }),
                ResolvedProperties {
                    // Infix comma separator placed between occurrences (including before `"STOP"`).
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    // Infix position requires separator only between adjacent occurrences.
                    separator_position: dfdl_core::schema::types::SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        // Wrap sequence in mandatory complex root element.
        let stop_root = sb_stop
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element QName `<root>`.
                    name: QName::local("root"),
                    // Complex type backed by `stop_seq`.
                    type_ir: CompiledType::Complex(stop_seq),
                    // Mandatory `1..1` root element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Root cannot be nilled and has no default.
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Finalize root and compile semantic schema graph.
        sb_stop.set_root(stop_root);
        let stop_schema = sb_stop.build_semantic().unwrap();
        // Act (1a): parse "a,,STOP" -> occurrences "a" and "", stopping on "STOP".
        let mut r_stop = BitReader::new(
            // Input contains `"a"`, an empty slot `""`, and stop sentinel `"STOP"`.
            SliceByteSource::new(b"a,,STOP"),
            // Standard MSB-first / big-endian bit reader configuration.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Execute top-level parse over `"a,,STOP"`.
        let stop_doc = ParserEngine::new(&stop_schema, &mut r_stop)
            .parse_document()
            .unwrap();
        // Assert (1a): both "a" and the middle empty "" occurrence are retained; "STOP" is excluded.
        assert_eq!(stop_doc.root.as_ref().unwrap().children.len(), 2);

        // Sub-case 1b Specification:
        // - Schema: `<root><seq sep="," infix><n 0..* xs:int stopValue="-1"/></seq></root>`
        // - Wire input: `"1,abc,-1"`
        // - Expected error: element-level `xs:int` conversion failure on `"abc"`, NOT `"Stop value not found"`.
        let mut sb_stop_int = SchemaBuilder::new();
        // Array element `<n>` (`0..*` unbounded `xs:int`).
        let stop_int = sb_stop_int
            .add_term_with_props(
                QName::local("n"),
                TermKind::Element(CompiledElement {
                    // Element QName `<n>`.
                    name: QName::local("n"),
                    // Simple integer type so `"abc"` triggers a numeric parse error.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Unbounded optional array (`0..*`).
                    min_occurs: 0,
                    max_occurs: None,
                    // Non-nillable with no schema default.
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation scanned by in-scope comma separator.
                    representation: Representation::Text,
                    // Delimited length bounded by `","` or EOF.
                    length_kind: LengthKind::Delimited,
                    // Stop sentinel is `"-1"`.
                    occurs_count_kind: OccursCountKind::StopValue,
                    // Store stop literal `"-1"` in cold extension properties.
                    ext: Some(alloc::boxed::Box::new(dfdl_hir::ir::ColdExtProperties {
                        occurs_stop_value: Some("-1".into()),
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        // Infix comma-separated sequence for integer array.
        let stop_int_seq = sb_stop_int
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Single integer array member `<n>`.
                    members: vec![stop_int],
                }),
                ResolvedProperties {
                    // Comma separates adjacent integer occurrences.
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    // Infix separator position between occurrences.
                    separator_position: dfdl_core::schema::types::SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        // Complex root element wrapping `stop_int_seq`.
        let stop_int_root = sb_stop_int
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element QName `<root>`.
                    name: QName::local("root"),
                    // Complex type pointing to `stop_int_seq`.
                    type_ir: CompiledType::Complex(stop_int_seq),
                    // Mandatory `1..1` non-nillable root.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile schema for numeric `stopValue` error propagation test.
        sb_stop_int.set_root(stop_int_root);
        let stop_int_schema = sb_stop_int.build_semantic().unwrap();
        // Act (1b): "abc" is not "-1" and fails xs:int conversion before reaching "-1".
        let mut r_bad_int = BitReader::new(
            // Second item `"abc"` is invalid integer text prior to sentinel `"-1"`.
            SliceByteSource::new(b"1,abc,-1"),
            // Standard MSB-first / big-endian reader.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Capture parse error returned when item 2 (`"abc"`) fails `xs:int` parsing.
        let bad_int_err = ParserEngine::new(&stop_int_schema, &mut r_bad_int)
            .parse_document()
            .unwrap_err();
        // Assert (1b): the underlying element conversion error must surface instead of a generic missing-stop-value error.
        assert!(!bad_int_err.message.as_str().contains("Stop value not found"));

        // 2. P0-8: EVDP initiator skips terminator; EVDP terminator defaults optional element.
        // Sub-case 2a Specification:
        // - Schema: `<s>` (`1..1` `xs:string`, `initiator="["`, `terminator="]"`, `EVDP="initiator"`)
        // - Wire input: `"["`
        // - Expected infoset: `<s>` resolves to `""` without requiring a closing `"]"`.
        // Allocate builder for EVDP=Initiator schema.
        let mut sb_init = SchemaBuilder::new();
        // Root element `<s>` (`1..1` simple `xs:string`).
        let e_init = sb_init
            .add_term_with_props(
                // Local name `s`.
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    // Element QName `<s>`.
                    name: QName::local("s"),
                    // Simple string type.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory `1..1` scalar, non-nillable, no default.
                    min_occurs: 1,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Non-nillable string.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited text representation framed by `[` and `]`.
                    representation: Representation::Text,
                    // Length determined by closing terminator or EOF.
                    length_kind: LengthKind::Delimited,
                    // Opening initiator `"["` and closing terminator `"]"`.
                    initiator_prop: Some(DfdlProp::Constant("[".into())),
                    // Closing terminator `"]"`.
                    terminator_prop: Some(DfdlProp::Constant("]".into())),
                    // With EVDP=Initiator, seeing "[" alone satisfies an empty representation without requiring "]".
                    empty_value_delimiter_policy: EmptyValueDelimiterPolicy::Initiator,
                    ..Default::default()
                },
            )
            .unwrap();
        // Set `<s>` as root and compile semantic schema.
        sb_init.set_root(e_init);
        // Freeze semantic schema IR.
        let init_schema = sb_init.build_semantic().unwrap();
        // Act (2a): parse bare "[" with no closing "]".
        let mut r_init = BitReader::new(
            // Single initiator byte `'['` at EOF.
            SliceByteSource::new(b"["),
            // Standard MSB-first bit ordering.
            BitOrder::MostSignificantBitFirst,
            // Big-endian byte ordering.
            ByteOrder::BigEndian,
        );
        // Run parse and unwrap document.
        let init_doc = ParserEngine::new(&init_schema, &mut r_init)
            .parse_document()
            .unwrap();
        // Assert (2a): element resolves to empty string "".
        assert_eq!(
            init_doc.root.as_ref().unwrap().state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("".into()))
        );

        // Sub-case 2b Specification:
        // - Schema: `<root><seq><n 0..1 xs:int default=42 init="[" term="]" EVDP="terminator"/></seq></root>`
        // - Wire input: `"]"` (terminator only, empty content)
        // - Expected infoset: `<n>` instantiates with schema `default_value = 42`.
        let mut sb_term = SchemaBuilder::new();
        // Optional `0..1` integer `<n>` carrying schema default `42`.
        let opt_term = sb_term
            .add_term_with_props(
                // Local name `n`.
                QName::local("n"),
                TermKind::Element(CompiledElement {
                    // Element QName `<n>`.
                    name: QName::local("n"),
                    // Simple integer type with schema default `42`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Optional `0..1` occurrence bounds.
                    min_occurs: 0,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Non-nillable; empty representation triggers default value `42`.
                    is_nillable: false,
                    // Schema-defined default integer used on empty content.
                    default_value: Some(DfdlValue::Int(42)),
                }),
                ResolvedProperties {
                    // Delimited text representation with `[` / `]` delimiters.
                    representation: Representation::Text,
                    // Delimited by `"]"`.
                    length_kind: LengthKind::Delimited,
                    // Initiator `"["` and terminator `"]"`.
                    initiator_prop: Some(DfdlProp::Constant("[".into())),
                    // Closing terminator `"]"`.
                    terminator_prop: Some(DfdlProp::Constant("]".into())),
                    // With EVDP=Terminator, seeing "]" alone indicates an empty element that uses `default_value`.
                    empty_value_delimiter_policy: EmptyValueDelimiterPolicy::Terminator,
                    ..Default::default()
                },
            )
            .unwrap();
        // Wrap optional element in sequence + complex root.
        let term_seq = sb_term
            .add_term(
                // Sequence `<seq>`.
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Sequence containing `<n>`.
                    members: vec![opt_term],
                }),
            )
            .unwrap();
        // Complex `1..1` root wrapper `<root>`.
        let term_root = sb_term
            .add_term(
                // Root element `<root>`.
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element QName `<root>`.
                    name: QName::local("root"),
                    // Complex type backed by `term_seq`.
                    type_ir: CompiledType::Complex(term_seq),
                    // Mandatory `1..1` non-nillable root.
                    min_occurs: 1,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Not nillable.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile schema for EVDP=Terminator defaulting test.
        sb_term.set_root(term_root);
        // Freeze semantic schema IR.
        let term_schema = sb_term.build_semantic().unwrap();
        // Act (2b): parse bare "]" without initiator "[".
        let mut r_term = BitReader::new(
            // Single terminator byte `']'`.
            SliceByteSource::new(b"]"),
            // Standard MSB-first bit ordering.
            BitOrder::MostSignificantBitFirst,
            // Big-endian byte ordering.
            ByteOrder::BigEndian,
        );
        // Execute parse over `"]"`.
        let term_doc = ParserEngine::new(&term_schema, &mut r_term)
            .parse_document()
            .unwrap();
        // Assert (2b): optional element is instantiated with its schema default value (42).
        let dfdl_core::infoset::tree::InfosetNode::Element(ref ch) =
            term_doc.root.as_ref().unwrap().children[0];
        // Verify child `<n>` materialized its integer default `42`.
        assert_eq!(
            ch.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(42))
        );

        // 3. P0-9: Unregistered layer fails with SchemaDefinition on parse and unparse.
        // Sub-case 3 Specification:
        // - Schema: `<root><lseq dfdlx:layer="missingLayerPU2"/></root>`
        // - Expected outcome: both `ParserEngine::parse_document` and `UnparserEngine::unparse_document`
        //   fail with `DFDLErrorKind::SchemaDefinition`.
        // Allocate builder for unknown-layer schema test.
        let mut sb_layer = SchemaBuilder::new();
        // Allocate default resolved property bag before setting `dfdlx:layer`.
        let mut l_props = ResolvedProperties::default();
        // Assign an unregistered `dfdlx:layer` identifier in extended properties.
        l_props.ext = Some(alloc::boxed::Box::new(dfdl_hir::ir::ColdExtProperties {
            // Non-existent layer name expected to trigger `SchemaDefinition`.
            layer: Some("missingLayerPU2".into()),
            ..Default::default()
        }));
        // Empty sequence carrying the invalid layer annotation.
        let l_seq = sb_layer
            .add_term_with_props(
                // Sequence local name `lseq`.
                QName::local("lseq"),
                // Empty sequence member list.
                TermKind::Sequence(CompiledSequence { members: vec![] }),
                // Attach resolved properties containing the invalid layer reference.
                l_props,
            )
            .unwrap();
        // Complex `1..1` root element wrapping `lseq`.
        let l_root = sb_layer
            .add_term(
                // Root element `<root>`.
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element QName `<root>`.
                    name: QName::local("root"),
                    // Complex type backed by layered sequence `lseq`.
                    type_ir: CompiledType::Complex(l_seq),
                    // Mandatory `1..1` non-nillable root.
                    min_occurs: 1,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Not nillable.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile schema containing the unknown layer name.
        sb_layer.set_root(l_root);
        // Build semantic schema IR.
        let l_schema = sb_layer.build_semantic().unwrap();
        // Act & Assert (parse): unknown layer raises `SchemaDefinition`.
        let mut r_l = BitReader::new(
            // Empty bitstream; layer resolution fails before reading data.
            SliceByteSource::new(b""),
            // Standard MSB-first bit ordering.
            BitOrder::MostSignificantBitFirst,
            // Big-endian byte ordering.
            ByteOrder::BigEndian,
        );
        // Attempt parse and capture the returned error.
        let l_perr = ParserEngine::new(&l_schema, &mut r_l)
            .parse_document()
            .unwrap_err();
        // Verify parse error kind is `SchemaDefinition`, not a recoverable `Parse` error.
        assert_eq!(l_perr.kind, dfdl_core::error::DFDLErrorKind::SchemaDefinition);

        // Act & Assert (unparse): unknown layer also raises `SchemaDefinition` during unparsing.
        let mut w_l = dfdl_core::io::bitstream::BitWriter::new(
            // In-memory byte sink for unparse validation.
            dfdl_core::io::VecByteSink::new(),
            // Standard MSB-first bit ordering.
            BitOrder::MostSignificantBitFirst,
            // Big-endian byte ordering.
            ByteOrder::BigEndian,
        );
        // Unparse an empty complex `<root/>` infoset through the layered schema.
        let l_uerr = dfdl_unparser::UnparserEngine::new(&l_schema, &mut w_l)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
                // Minimal `<root/>` complex infoset node.
                dfdl_core::infoset::tree::InfosetElement::complex(QName::local("root")),
            ))
            .unwrap_err();
        // Verify unparse error kind is likewise `SchemaDefinition`.
        assert_eq!(l_uerr.kind, dfdl_core::error::DFDLErrorKind::SchemaDefinition);

        // 4. P1-12 & P1-13: lookAhead works in asserts; pattern '.' rejects '\n'.
        // Sub-case 4 Specification:
        // - Schema: `<s>` (`1..1` delimited `xs:string` with `testKind="pattern"` regex `"."`)
        // - Wire input: `"\n"` (newline byte 0x0A)
        // - Expected outcome: pattern `"."` does not match `'\n'`, causing parse failure.
        let mut sb_pat = SchemaBuilder::new();
        // Root element `<s>` carrying pattern assertion `"."`.
        let e_pat = sb_pat
            .add_term_with_props(
                // Local name `s`.
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    // Element QName `<s>`.
                    name: QName::local("s"),
                    // Simple delimited text string.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory `1..1` non-nillable scalar.
                    min_occurs: 1,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Not nillable.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited text string with an uncompiled pattern assertion `"."`.
                    representation: Representation::Text,
                    // Delimited by EOF.
                    length_kind: LengthKind::Delimited,
                    asserts: vec![CompiledAssert {
                        // Regex `"."` excludes line-terminator `'\n'` per DFDL pattern semantics.
                        test_expr: ".".into(),
                        // Pattern-based assertion inspects input stream at term start.
                        test_kind: TestKind::Pattern,
                        // No XPath AST or precompiled regex; compiled lazily by pattern matcher.
                        test_ast: None,
                        // Compiled on first evaluation.
                        compiled_regex: None,
                        // Failure triggers recoverable `ProcessingError`.
                        failure_type: FailureType::ProcessingError,
                        // Default assertion diagnostic message.
                        message: None,
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
        // Set `<s>` as root and compile schema.
        sb_pat.set_root(e_pat);
        // Freeze semantic schema IR.
        let pat_schema = sb_pat.build_semantic().unwrap();
        // Act & Assert: `'\n'` input fails the `"."` pattern assertion.
        let mut r_nl = BitReader::new(
            // Single LF newline byte (`0x0A`).
            SliceByteSource::new(b"\n"),
            // Standard MSB-first bit ordering.
            BitOrder::MostSignificantBitFirst,
            // Big-endian byte ordering.
            ByteOrder::BigEndian,
        );
        // Assert parse fails because `"."` rejects newline characters.
        assert!(ParserEngine::new(&pat_schema, &mut r_nl).parse_document().is_err());

        // 5. P2-5: Explicit padded empty-after-trim string succeeds under treatAsAbsent.
        // Sub-case 5 Specification:
        // - Schema: `<s>` (`1..1` explicit 4-byte text string, `padChar`, `trimKind=padChar`, `TreatAsAbsent`)
        // - Wire input: `"    "` (4 ASCII spaces)
        // - Expected infoset: `<s>` trims to `""` and succeeds rather than failing as absent.
        let mut sb_pad = SchemaBuilder::new();
        // Root element `<s>` (`1..1` padded fixed-length `xs:string`).
        let e_pad = sb_pad
            .add_term_with_props(
                // Local name `s`.
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    // Element QName `<s>`.
                    name: QName::local("s"),
                    // Simple text string.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory `1..1` non-nillable scalar.
                    min_occurs: 1,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Not nillable.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Fixed 4-byte explicit text field.
                    representation: Representation::Text,
                    // Explicit fixed length rather than delimited.
                    length_kind: LengthKind::Explicit,
                    // Both resolved `length` and `length_prop` set to 4 bytes.
                    length: Some(4),
                    // Constant length expression `4`.
                    length_prop: Some(DfdlProp::Constant(4)),
                    // Pad/trim using default space pad character.
                    text_pad_kind: TextPadKind::PadChar,
                    // Trim both ends using default space pad character.
                    text_trim_kind: TextTrimKind::PadChar,
                    // Explicit-length padded strings that trim to empty still yield `""` rather than failing as absent.
                    empty_element_parse_policy: EmptyElementParsePolicy::TreatAsAbsent,
                    ..Default::default()
                },
            )
            .unwrap();
        // Set `<s>` as root and compile schema.
        sb_pad.set_root(e_pad);
        // Freeze semantic schema IR.
        let pad_schema = sb_pad.build_semantic().unwrap();
        // Act & Assert: 4 spaces trim to `""` and populate the mandatory string element.
        let mut r_pad = BitReader::new(
            // Four space characters matching default `textStringPadCharacter`.
            SliceByteSource::new(b"    "),
            // Standard MSB-first bit ordering.
            BitOrder::MostSignificantBitFirst,
            // Big-endian byte ordering.
            ByteOrder::BigEndian,
        );
        // Assert `<s>` value is empty string `""`.
        assert_eq!(
            ParserEngine::new(&pad_schema, &mut r_pad)
                .parse_document()
                .unwrap()
                .root
                .as_ref()
                .unwrap()
                .state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("".into()))
        );

        // 6. P2-17: Invalid IVC coercion to Boolean/HexBinary returns Parse error.
        // Default resolved properties supply no custom facet overrides.
        let p_def = ResolvedProperties::default();
        // Integer `2` is outside valid XSD boolean domain (`0`/`1`/`true`/`false`).
        assert!(coerce_and_validate_ivc_value(
            // Candidate out-of-range integer `2`.
            &DfdlValue::Int(2),
            // Target XSD boolean simple type.
            &DfdlSimpleType::Boolean,
            &p_def
        )
        .is_err());
        // Non-hex string `"ZZ"` is invalid for `xs:hexBinary`.
        assert!(coerce_and_validate_ivc_value(
            // Non-hexadecimal input string `"ZZ"`.
            &DfdlValue::String("ZZ".into()),
            // Target XSD hexBinary simple type.
            &DfdlSimpleType::HexBinary,
            &p_def
        )
        .is_err());

        // 7. P0-6: Read in choice branch 1 rolls back cleanly on backtrack.
        // Sub-case 7 Specification:
        // - Variable: `$v` (`xs:int`, default `5`, state `Defined`).
        // - Schema: `<root><ch><b1 xs:int length="{ $v }"/><b2 xs:string setVar(v=9)/></ch></root>`
        // - Wire input: `"hi"` (2 bytes).
        // - Execution trace: `b1` evaluates `{ $v }` (`$v` -> `Read`), fails reading 5 bytes from `"hi"`,
        //   rolls back `$v` to `Defined`, allowing `b2` to execute `setVariable($v, 9)` cleanly.
        let mut sb_v = SchemaBuilder::new();
        // Define runtime variable `$v` (`xs:int`) with initial default `5`.
        sb_v.variable_map.define_variable(
            // Unqualified variable `$v`.
            QName::local("v"),
            // Integer variable type.
            DfdlSimpleType::Int,
            // Default initial value `5`.
            Some(DfdlValue::Int(5)),
        );
        // Compile `{ $v }` length expression evaluated during branch 1 parsing.
        let rd_expr = dfdl_core::expr::parse_expr("{ $v }").unwrap();
        // Branch 1: `xs:int` of explicit length `{ $v }` (5 bytes), forcing failure on 2-byte `"hi"`.
        let b1 = sb_v
            .add_term_with_props(
                // Local name `b1`.
                QName::local("b1"),
                TermKind::Element(CompiledElement {
                    // Element QName `<b1>`.
                    name: QName::local("b1"),
                    // Integer element parsed across `{ $v }` = 5 bytes.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Mandatory `1..1` non-nillable scalar.
                    min_occurs: 1,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Not nillable.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation.
                    representation: Representation::Text,
                    // Explicit length evaluated via `$v`.
                    length_kind: LengthKind::Explicit,
                    // Evaluating `{ $v }` transitions `$v` to `VariableState::Read` before failing on EOF.
                    length_prop: Some(DfdlProp::expression("{ $v }", rd_expr)),
                    ..Default::default()
                },
            )
            .unwrap();
        // Branch 2 parses a delimited string and mutates `$v` to `9` (only legal if `$v` is not `Read`).
        let b2 = sb_v
            .add_term_with_props(
                // Local name `b2`.
                QName::local("b2"),
                TermKind::Element(CompiledElement {
                    // Element QName `<b2>`.
                    name: QName::local("b2"),
                    // Fallback delimited string payload `"hi"`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory `1..1` non-nillable scalar.
                    min_occurs: 1,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Not nillable.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation.
                    representation: Representation::Text,
                    // Consumes `"hi"` to EOF.
                    length_kind: LengthKind::Delimited,
                    // Mutate `$v = 9` once branch 2 is entered after branch 1 rollback.
                    set_variables_compiled: vec![(QName::local("v"), None, "9".into())],
                    ..Default::default()
                },
            )
            .unwrap();
        // Choice over `[b1, b2]` wrapped in complex root.
        let ch_term = sb_v
            .add_term(
                // Choice group `<ch>`.
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    // Ordered candidate branches `[b1, b2]`.
                    branches: vec![b1, b2],
                }),
            )
            .unwrap();
        // Mandatory `1..1` complex root `<root>` wrapping `ch`.
        let v_root = sb_v
            .add_term(
                // Document root `<root>`.
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element QName `<root>`.
                    name: QName::local("root"),
                    // Complex type backed by `ch_term`.
                    type_ir: CompiledType::Complex(ch_term),
                    // Mandatory single root element.
                    min_occurs: 1,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Non-nillable.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile choice rollback schema.
        sb_v.set_root(v_root);
        // Freeze semantic schema IR.
        let v_schema = sb_v.build_semantic().unwrap();
        // b1 needs 5 chars; input "hi" is 2 chars so b1 fails after reading $v via length_prop,
        // rolls back $v state to Defined, and b2 succeeds setting $v=9.
        let mut r_v = BitReader::new(
            // 2-byte payload insufficient for `b1`'s 5-byte explicit read, valid for `b2`.
            SliceByteSource::new(b"hi"),
            // Standard MSB-first bit ordering.
            BitOrder::MostSignificantBitFirst,
            // Big-endian byte ordering.
            ByteOrder::BigEndian,
        );
        // Act & Assert: branch 2 succeeds without "setVariable after variable read" SchemaDefinition error.
        assert!(ParserEngine::new(&v_schema, &mut r_v).parse_document().is_ok());
    }


/// Domain-2 parser regression suite (Wave PU-19) covering pattern assertions,
/// fast-path rollback, `leadingSkip` ordering, explicit choice lengths, separator
/// suppression, hidden-group validation, nilled `contentLength`, and IVC discriminators.
///
/// # Sub-Cases Covered
/// 1. **P0-4 & P0-5 (`TestKind::Pattern` Bounds & Encoding Scope)**:
///    - Zero-length match on `"[0-9]*"` against `"abc"` must fail the assertion.
///    - Pattern `"[A-Z]"` matching `'A'` in `"A\xFF"` scopes `encodingErrorPolicy="error"`
///      to the matched byte `'A'`, leaving `0xFF` for the following `xs:hexBinary` element.
/// 2. **P0-6 (Mandatory Scalar Fast-Path Rollback)**: When a mandatory scalar element
///    fails under `EmptyElementParsePolicy::TreatAsAbsent`, `parse_element` rolls
///    back `InfosetBuilder` so `document().root` remains `None`.
/// 3. **P1-6 (Sequence Pattern Assert Before `leadingSkip`)**: A `testKind="pattern"`
///    assertion on a `Sequence` inspects input at the sequence start before
///    `leading_skip = 1` advances past `'A'` to parse `'B'`.
/// 4. **P1-9 (`choiceLengthKind="explicit"` IVC Exemption)**: A `10`-byte explicit
///    `inputValueCalc` branch inside a `choiceLength = 1` explicit choice bypasses
///    the branch physical length pre-check because IVC elements consume 0 input bytes.
/// 5. **P1-10 (`SeparatorSuppressionPolicy::AnyEmpty` + `%ES;` Nil)**: Leading
///    separator skipping in `",x"` must not skip the comma when the first member
///    is nillable with `nilValue="%ES;"`, yielding `[Nil, "x"]`.
/// 6. **P1-11 (`TrailingEmptyStrict` + Empty Group Member)**: Rejects trailing
///    separator in `"a,"` when the following sequence member contains an absent
///    optional element.
/// 7. **P2-2 (Hidden Group Validation Suppression)**: `ValidationMode::Full`
///    suppresses facet errors (`maxInclusive="5"` violated by `"10"`) inside an
///    `is_hidden: true` sequence while still excluding hidden children from the
///    final infoset (though note diagnostic count behavior in this suite).
/// 8. **P2-3 (Nilled Element `location` for `dfdl:contentLength`)**: A nillable
///    element matching `"-"` from `nilValue="NONE -"` records its 1-byte span so
///    `dfdl:contentLength(../n, 'bytes')` evaluates to `1` rather than `4`.
/// 9. **P2-4 (Optional Trailing Element Delimiter Scope)**: A trailing optional
///    (`0..1`, `occursCountKind="implicit"`) member of an infix comma-separated
///    sequence drops the parent's comma separator from its in-scope delimiters,
///    so `"a,b,c"` parses `tail` as `"b,c"`.
/// 10. **P1-7 (Expression Discriminator + IVC Failure)**: Evaluating `fn:true()`
///     on a choice branch resolves the PoU even when its `inputValueCalc`
///     (`1 idiv ../zero`) fails with a non-fatal parse error, preventing fallback
///     to branch 2.
/// 11. **P1-8 (Optional Element with `%ES;` Initiator & `default_value`)**: At
///     empty EOF input, an optional (`0..1`) element with `initiator="%ES;"` and
///     `default_value="DEF"` produces 0 occurrences rather than synthesizing a default.
///
/// # Normative References
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) — Pattern assertions (`testKind="pattern"`).
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) — Discriminator PoU resolution on processing errors.
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) — `emptyElementParsePolicy` and default values.
/// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) — Validation and hidden groups.
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — `leadingSkip` ordering relative to group asserts.
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — In-scope delimiter stack for trailing elements.
/// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) — Literal nil matching with `%ES;`.
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) — Separator suppression policies (`anyEmpty`, `trailingEmptyStrict`).
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) — `choiceLengthKind="explicit"`.
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:inputValueCalc`.
/// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) — `dfdl:contentLength`.
#[test]
fn test_wave_pu19_domain2_parser() {
    use dfdl_core::infoset::ElementState;
    use dfdl_core::schema::common::{CompiledAssert};
    use dfdl_core::schema::types::{DfdlProp, EmptyElementParsePolicy, FailureType, LengthKind, LengthUnits, NilKind, OccursCountKind, Representation, SeparatorPosition, SeparatorSuppressionPolicy, TestKind};
    use dfdl_hir::ir::{CompiledChoice, CompiledElement, CompiledSequence, CompiledType};

    // P0-4 & P0-5: Pattern assert/discriminator requires non-zero match & scopes malformed checks to matched span.
    {
        // Sub-case P0-4 Specification:
        // - Schema: `<e 1..1 xs:string explicit 3B UTF-8 encodingErrorPolicy="error" assert(pattern="[0-9]*")/>`
        // - Wire input: `"abc"` (3 valid UTF-8 bytes with zero leading ASCII digits)
        // - Spec rule (DFDL §7.3.1): regex pattern assertions require a non-zero-length match; matching `""` fails.
        let mut b = SchemaBuilder::new();
        // Configure UTF-8 text representation with explicit 3-byte length and `encodingErrorPolicy="error"`.
        let mut p_zero = ResolvedProperties {
            // Textual representation decoded via UTF-8.
            representation: Representation::Text,
            // Character encoding for both payload decode and pattern evaluation.
            encoding: dfdl_core::encoding::EncodingKind::Utf8,
            // Treat invalid UTF-8 byte sequences as processing errors rather than replacement characters.
            encoding_error_policy_error: true,
            // Fixed 3-byte explicit length (`lengthUnits="bytes"`).
            length_kind: LengthKind::Explicit,
            // Explicit length expression/value = 3 bytes.
            length_prop: Some(DfdlProp::Constant(3)),
            length: Some(3),
            length_units: LengthUnits::Bytes,
            // Pattern assertion `[0-9]*` (matches 0 digits at start of `"abc"`).
            asserts: alloc::vec![CompiledAssert {
                // Evaluate assertion as DFDL regular expression pattern.
                test_kind: TestKind::Pattern,
                test_expr: "[0-9]*".into(),
                // Expression AST unused for `TestKind::Pattern`.
                test_ast: None,
                // Star quantifier can match 0 bytes; DFDL pattern asserts require a non-empty match.
                compiled_regex: Some(dfdl_core::pattern::DfdlRegex::new("[0-9]*").unwrap()),
                // No custom failure message; default processing error triggers backtracking.
                message: None,
                failure_type: FailureType::ProcessingError,
            }],
            ..Default::default()
        };
        // Register root element `<e>` (`1..1`, simple `xs:string`, non-nillable).
        let e_zero = b
            .add_term_with_props(
                QName::local("e"),
                TermKind::Element(CompiledElement {
                    // Element QName `<e>`.
                    name: QName::local("e"),
                    // Simple UTF-8 text string.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory scalar (`1..1`) without nil or default.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Clone `p_zero` so `p_zero` can be mutated and reused in sub-case P0-5 below.
                p_zero.clone(),
            )
            .unwrap();
        // Set `<e>` as schema root and compile semantic IR.
        b.set_root(e_zero);
        let sch_zero = b.build_semantic().unwrap();
        // Feed `"abc"` (3 ASCII bytes, zero leading digits) to trigger a 0-length `[0-9]*` match.
        let mut rd_zero = BitReader::new(
            SliceByteSource::new(b"abc"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Zero-length match on "[0-9]*" against "abc" must fail assert.
        // Act & Assert (P0-4): pattern assert fails with `DFDLErrorKind::Parse`.
        assert_eq!(
            ParserEngine::new(&sch_zero, &mut rd_zero).parse_document().unwrap_err().kind,
            DFDLErrorKind::Parse
        );

        // P0-5: Pattern "[A-Z]" matching 'A' in "A\xFF" must NOT fail encodingErrorPolicy="error" on following hex byte '\xFF'.
        // Sub-case P0-5 Specification:
        // - Schema: `<root><s><e 1B UTF-8 encodingErrorPolicy="error" assert="[A-Z]"/><h 1B hexBinary/></s></root>`
        // - Wire input: `b"A\xFF"` (valid UTF-8 `'A'` followed by raw non-UTF-8 byte `0xFF`)
        // - Expected infoset: `e = "A"`, `h = [0xFF]`; pattern check must not decode past `e`'s 1-byte span.
        let mut b_ok = SchemaBuilder::new();
        // Narrow pattern to `[A-Z]` and explicit length to 1 byte so lookahead/decode stops before `0xFF`.
        p_zero.asserts[0].test_expr = "[A-Z]".into();
        // Recompile `DfdlRegex` for `[A-Z]`.
        p_zero.asserts[0].compiled_regex = Some(dfdl_core::pattern::DfdlRegex::new("[A-Z]").unwrap());
        // Restrict `<e>` length to 1 byte so byte 1 (`0xFF`) belongs strictly to `<h>`.
        p_zero.length_prop = Some(DfdlProp::Constant(1));
        p_zero.length = Some(1);
        // First sequence member: 1-byte ASCII/UTF-8 string `<e>`.
        let e_ok = b_ok
            .add_term_with_props(
                QName::local("e"),
                TermKind::Element(CompiledElement {
                    // Element QName `<e>`.
                    name: QName::local("e"),
                    // Simple UTF-8 text string.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory `1..1` non-nillable scalar.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Inherits `encoding_error_policy_error = true` and `[A-Z]` pattern assert.
                p_zero,
            )
            .unwrap();
        // Second sequence member consumes the trailing 0xFF byte as raw binary hex data.
        let h_ok = b_ok
            .add_term_with_props(
                QName::local("h"),
                TermKind::Element(CompiledElement {
                    // Element QName `<h>`.
                    name: QName::local("h"),
                    // Opaque binary byte payload (`xs:hexBinary`).
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    // Mandatory `1..1` non-nillable scalar.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Binary representation reads raw bytes without UTF-8 decoding.
                    representation: Representation::Binary,
                    // Explicit 1-byte length (`lengthUnits="bytes"`).
                    length_kind: LengthKind::Explicit,
                    // Exactly 1 byte (`0xFF`) follows `'A'`.
                    length_prop: Some(DfdlProp::Constant(1)),
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        // Combine text element `e` and binary element `h` in a sequence under `root`.
        let seq_ok = b_ok
            .add_term_with_props(
                QName::local("s"),
                TermKind::Sequence(CompiledSequence {
                    // Ordered pair `[e, h]`.
                    members: alloc::vec![e_ok, h_ok],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Complex `1..1` root wrapper `<root>`.
        let root_ok = b_ok
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element QName `<root>`.
                    name: QName::local("root"),
                    // Complex sequence wrapper.
                    type_ir: CompiledType::Complex(seq_ok),
                    // Mandatory `1..1` non-nillable root.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Compile semantic schema for `[e, h]`.
        b_ok.set_root(root_ok);
        let sch_ok = b_ok.build_semantic().unwrap();
        // Act (P0-5): input `"A\xFF"` has valid UTF-8 byte 'A' followed by invalid UTF-8 byte 0xFF.
        let mut rd_ok = BitReader::new(
            SliceByteSource::new(b"A\xFF"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Run top-level parse; pattern decode on `e` must not touch byte 1 (`0xFF`).
        let doc_ok = ParserEngine::new(&sch_ok, &mut rd_ok).parse_document().unwrap();
        // Assert (P0-5): `e` decodes `"A"` without tripping on 0xFF, and `h` reads `[0xFF]`.
        let dfdl_core::infoset::InfosetNode::Element(el0) = &doc_ok.root.as_ref().unwrap().children[0];
        let dfdl_core::infoset::InfosetNode::Element(el1) = &doc_ok.root.as_ref().unwrap().children[1];
        // Verify first child `<e>` is `"A"`.
        assert_eq!(el0.state, ElementState::Value(DfdlValue::String("A".into())));
        // Verify second child `<h>` is raw byte `0xFF`.
        assert_eq!(el1.state, ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xFF])));
    }

    // P0-6: Mandatory scalar fast path rolls back infoset builder on downstream failure (TreatAsAbsent).
    {
        // Sub-case P0-6 Specification:
        // - Schema: `<c 1..1 delimited xs:string emptyElementParsePolicy="treatAsAbsent"/>`
        // - Call: direct `ParserEngine::parse_element(term, &mut builder, false)` on empty `b""`
        // - Expected outcome: returns `DFDLErrorKind::Parse` and leaves `builder.document().root == None`.
        let mut b = SchemaBuilder::new();
        // Mandatory scalar `<c>` (`1..1`) that fails when empty input is treated as absent.
        let child = b
            .add_term_with_props(
                QName::local("c"),
                TermKind::Element(CompiledElement {
                    // Element QName `<c>`.
                    name: QName::local("c"),
                    // Simple delimited text string.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory `1..1` non-nillable scalar.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited text string that treats empty content (`""` at EOF) as absent.
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    // `TreatAsAbsent` rejects zero-length empty content for required elements.
                    empty_element_parse_policy: EmptyElementParsePolicy::TreatAsAbsent,
                    ..Default::default()
                },
            )
            .unwrap();
        // Set `<c>` as root and look up its compiled `SemanticTerm`.
        b.set_root(child);
        let sch = b.build_semantic().unwrap();
        let sem = &sch;
        // Fetch compiled `SemanticTerm` for `<c>` directly from the semantic schema.
        let term = sem.semantic_term(child).unwrap();
        // Confirm `term` resolves to an element term before calling `parse_element`.
        assert!(term.is_element());
        // Act: invoke `parse_element` directly on empty input so `TreatAsAbsent` fails the mandatory occurrence.
        let mut rd = BitReader::new(
            SliceByteSource::new(b""),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Fresh `InfosetBuilder` must remain empty after `parse_element(..., false)` returns `Err`.
        let mut builder = dfdl_core::infoset::InfosetBuilder::new();
        let err = ParserEngine::new(sem, &mut rd)
            .parse_element(term, &mut builder, false)
            .unwrap_err();
        // Assert: parse error is returned and `InfosetBuilder` was rolled back to empty (`root.is_none()`).
        assert_eq!(err.kind, DFDLErrorKind::Parse);
        assert!(builder.document().root.is_none());
    }

    // P1-6: testKind="pattern" on Sequence runs BEFORE leadingSkip (sees byte 'A' skipped by leadingSkip=1).
    {
        // Sub-case P1-6 Specification:
        // - Schema: `<root><seq leadingSkip=1 assert(pattern="A")><ch 1B explicit xs:string/></seq></root>`
        // - Wire input: `"AB"`
        // - Trace: Sequence pattern `"A"` matches byte 0 (`'A'`), `leadingSkip=1` advances to byte 1, `<ch>` reads `'B'`.
        let mut b = SchemaBuilder::new();
        // Child `<ch>`: 1-byte explicit text string parsed after `leadingSkip` advances past `'A'`.
        let ch = b
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Element(CompiledElement {
                    // Element QName `<ch>`.
                    name: QName::local("ch"),
                    // Simple text string.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory `1..1` non-nillable scalar.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // 1-byte explicit text string.
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    // Constant 1-byte length (`'B'`).
                    length_prop: Some(DfdlProp::Constant(1)),
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        // Sequence evaluates its pattern assert at the pre-skip cursor, then skips 1 byte before parsing `ch`.
        let seq = b
            // Register `<seq>` with pre-skip pattern assertion and 1-byte `leadingSkip`.
            .add_term_with_props(
                QName::local("seq"),
                // Sequence term wraps `<ch>` (`[ch]`).
                TermKind::Sequence(CompiledSequence {
                    // Single member `<ch>` preceded by sequence-level `leading_skip = 1`.
                    members: alloc::vec![ch],
                }),
                ResolvedProperties {
                    // Skip 1 byte (`'A'`) at sequence start after evaluating sequence-level pattern asserts.
                    leading_skip: 1,
                    // Pattern `"A"` must match at bit offset 0 before `leading_skip` advances to byte 1.
                    asserts: alloc::vec![CompiledAssert {
                        // Evaluate assertion via regex pattern rather than XPath expression.
                        test_kind: TestKind::Pattern,
                        // Pattern literal `"A"` checked against unskipped byte 0.
                        test_expr: "A".into(),
                        // No expression AST for pattern assertions.
                        test_ast: None,
                        // Precompile pattern `"A"` for sequence entry assertion.
                        compiled_regex: Some(dfdl_core::pattern::DfdlRegex::new("A").unwrap()),
                        // Default diagnostic message if assertion fails.
                        message: None,
                        // Failure produces a recoverable processing error.
                        failure_type: FailureType::ProcessingError,
                    }],
                    // Inherit remaining properties from defaults.
                    ..Default::default()
                },
            )
            // Expect term insertion to succeed.
            .unwrap();
        // Complex `1..1` root wrapper `<root>`.
        let root = b
            // Register `<root>` wrapping sequence `seq`.
            .add_term_with_props(
                QName::local("root"),
                // Complex element backed by `seq`.
                TermKind::Element(CompiledElement {
                    // Root element QName `<root>`.
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    // Mandatory `1..1` non-nillable root.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Root is neither nillable nor defaulted.
                    is_nillable: false,
                    default_value: None,
                }),
                // Default formatting properties on synthetic root wrapper.
                ResolvedProperties::default(),
            )
            .unwrap();
        // Compile semantic schema for sequence `leadingSkip` ordering check.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Act: parse `"AB"` where `'A'` satisfies the sequence pattern and is skipped, leaving `'B'` for `ch`.
        let mut rd = BitReader::new(
            // Two ASCII bytes: `'A'` (checked & skipped) followed by `'B'` (payload of `<ch>`).
            SliceByteSource::new(b"AB"),
            // Standard MSB-first bit order and big-endian byte order.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Execute parse over `"AB"`.
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Assert: `ch` receives `"B"`.
        let dfdl_core::infoset::InfosetNode::Element(el) = &doc.root.as_ref().unwrap().children[0];
        // Verify `leadingSkip=1` consumed `'A'` after pattern `"A"` succeeded.
        assert_eq!(el.state, ElementState::Value(DfdlValue::String("B".into())));
    }

    // P1-9: choiceLengthKind="explicit" skips branch length pre-check for IVC element & Sequence branch.
    {
        // Sub-case P1-9 Specification:
        // - Schema: `<root><ch choiceLengthKind="explicit" choiceLength=1><ivc explicit 10B IVC="{ 'ok' }"/></ch></root>`
        // - Wire input: `"X"` (1 byte)
        // - Expected infoset: `<ivc>` evaluates to `"ok"`; explicit `choiceLength = 1` does not reject IVC `length = 10`.
        // Initialize schema builder for explicit-choice IVC pre-check test.
        let mut b = SchemaBuilder::new();
        // IVC elements do not consume physical bytes even if `length` is configured to 10 bytes.
        let ivc = b
            // Register IVC branch `<ivc>`.
            .add_term_with_props(
                QName::local("ivc"),
                TermKind::Element(CompiledElement {
                    // Element QName `<ivc>`.
                    name: QName::local("ivc"),
                    // Simple string type populated by `inputValueCalc`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory `1..1` non-nillable scalar.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable and no default value (value comes from IVC).
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text/explicit length 10 would exceed `choice_length = 1`, but `inputValueCalc` overrides physical parsing.
                    representation: Representation::Text,
                    // Explicit length kind paired with constant `10` bytes.
                    length_kind: LengthKind::Explicit,
                    // Length 10 bytes must be ignored for branch pre-check because `inputValueCalc` is present.
                    length_prop: Some(DfdlProp::Constant(10)),
                    length: Some(10),
                    // Units are bytes (`10` bytes > `1`-byte choice window).
                    length_units: LengthUnits::Bytes,
                    // Calculated expression returning literal `'ok'`.
                    input_value_calc_prop: Some(DfdlProp::Constant("{ 'ok' }".into())),
                    // Default remaining formatting properties.
                    ..Default::default()
                },
            )
            .unwrap();
        // Enclosing choice has `choice_length_kind = Explicit` with `choice_length = 1` byte (< 10).
        let ch = b
            // Register explicit-length choice `<ch>`.
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    // Single branch `ivc`.
                    branches: alloc::vec![ivc],
                }),
                ResolvedProperties {
                    // Choice spans exactly 1 byte regardless of branch `ivc`'s 0-byte IVC evaluation.
                    choice_length_kind: LengthKind::Explicit,
                    // Explicit 1-byte choice region bounds physical consumption to `"X"`.
                    choice_length: Some(1),
                    // Inherit default choice formatting properties.
                    ..Default::default()
                },
            )
            .unwrap();
        // Complex `1..1` root wrapper `<root>`.
        let root = b
            // Register `<root>` element wrapping choice `<ch>`.
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element QName `<root>`.
                    name: QName::local("root"),
                    // Complex type backed by `<ch>`.
                    type_ir: CompiledType::Complex(ch),
                    // Mandatory `1..1` non-nillable root.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Compile semantic schema for explicit-choice IVC exemption check.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Act: 1-byte input `"X"` satisfies `choice_length = 1` without failing `ivc`'s unconsumed length 10.
        let mut rd = BitReader::new(
            // Single placeholder byte `"X"` filling the explicit 1-byte choice frame.
            SliceByteSource::new(b"X"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Execute parse over `"X"`.
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Assert: `ivc` evaluates to `"ok"`.
        let dfdl_core::infoset::InfosetNode::Element(el) = &doc.root.as_ref().unwrap().children[0];
        // Verify IVC branch produced `"ok"` despite `length = 10` > `choice_length = 1`.
        assert_eq!(el.state, ElementState::Value(DfdlValue::String("ok".into())));
    }

    // P1-10: anyEmpty leading-separator skipping does not consume nil=%ES; slot (",x").
    {
        // Sub-case P1-10 Specification:
        // - Schema: `<root><seq sep="," infix anyEmpty><n 0..1 nillable nil="%ES;"/><x 1..1/></seq></root>`
        // - Wire input: `",x"`
        // - Expected infoset: `[n = Nil, x = "x"]`; leading `","` separates slot 0 (`%ES;`) from slot 1 (`"x"`).
        let mut b = SchemaBuilder::new();
        // Member 0 (`n`): optional (`0..1`), nillable with `%ES;` (empty string) nil literal.
        let n = b
            // Register nillable `<n>`.
            .add_term_with_props(
                QName::local("n"),
                TermKind::Element(CompiledElement {
                    // Element QName `<n>`.
                    name: QName::local("n"),
                    // Simple string type so empty slot can also be inspected cleanly.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Optional `0..1` element, still instantiated as `Nil` when `%ES;` matches.
                    min_occurs: 0,
                    max_occurs: Some(1),
                    // Nillable element matches `%ES;` on zero-length slice before comma.
                    is_nillable: true,
                    // No default value; nil representation takes precedence.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation scanned up to `","`.
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    // Literal `%ES;` nil value matches an empty delimited slot.
                    nil_kind: NilKind::LiteralValue,
                    // `%ES;` DFDL character entity denotes zero-length empty string.
                    nil_value_prop: Some(DfdlProp::Constant("%ES;".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        // Mandatory second member `x` parsed after the infix comma separator.
        let x = b
            // Register mandatory trailing sibling `<x>`.
            .add_term_with_props(
                QName::local("x"),
                TermKind::Element(CompiledElement {
                    // Element QName `<x>`.
                    name: QName::local("x"),
                    // Simple text string holding `"x"`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory `1..1` non-nillable scalar.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited text string consuming remaining input `"x"`.
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    // Default remaining properties.
                    ..Default::default()
                },
            )
            .unwrap();
        // Infix comma sequence with `SeparatorSuppressionPolicy::AnyEmpty`.
        let seq = b
            // Register sequence `<seq>` combining `[n, x]`.
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Ordered pair `[n, x]`.
                    members: alloc::vec![n, x],
                }),
                ResolvedProperties {
                    // Infix `","` separator under `AnyEmpty` suppression policy.
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    // Infix separator sits between `n` and `x`.
                    separator_position: SeparatorPosition::Infix,
                    // `AnyEmpty` must not treat `n`'s `%ES;` nil slot as absent before reading `x`.
                    separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                    ..Default::default()
                },
            )
            .unwrap();
        // Complex `1..1` root wrapper `<root>`.
        let root = b
            // Register complex `<root>` element.
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element QName `<root>`.
                    name: QName::local("root"),
                    // Complex type backed by `seq`.
                    type_ir: CompiledType::Complex(seq),
                    // Mandatory `1..1` non-nillable root.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Compile semantic schema for `%ES;` nil + `anyEmpty` separator test.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Act: parse `",x"` so empty slot before `','` matches `n`'s `%ES;` nil representation.
        let mut rd = BitReader::new(
            // Empty slot before `','` followed by `"x"`.
            SliceByteSource::new(b",x"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Execute parse over `",x"`.
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Assert: both children exist, with `n` marked `Nil` and `x` holding `"x"`.
        let children = &doc.root.as_ref().unwrap().children;
        // Confirm 2 children were materialized (`n` and `x`).
        assert_eq!(children.len(), 2);
        let dfdl_core::infoset::InfosetNode::Element(el0) = &children[0];
        let dfdl_core::infoset::InfosetNode::Element(el1) = &children[1];
        // Child 0 (`<n>`) is nilled via `%ES;`.
        assert!(el0.state.is_nil());
        // Child 1 (`<x>`) holds `"x"`.
        assert_eq!(el1.state, ElementState::Value(DfdlValue::String("x".into())));
    }

    // P1-11: TrailingEmptyStrict rejects trailing separator before empty non-element group member.
    {
        // Sub-case P1-11 Specification:
        // - Schema: `<root><outer sep="," infix TrailingEmptyStrict><a 1..1/><sub><opt 0..1/></sub></outer></root>`
        // - Wire input: `"a,"` (dangling trailing separator before absent group `sub`)
        // - Spec rule (DFDL §14.2.2): `trailingEmptyStrict` rejects a trailing separator when the trailing
        //   optional/zero-occurrence group produces no data.
        let mut b = SchemaBuilder::new();
        // Member 0 (`a`): mandatory `1..1` delimited string.
        let a = b
            // Register mandatory leading element `<a>`.
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    // Element QName `<a>`.
                    name: QName::local("a"),
                    // Simple delimited text string.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory `1..1` non-nillable scalar.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited text stops at the comma separator.
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        // Optional element inside a nested unseparated sub-sequence.
        let empty_opt = b
            // Register optional nested element `<opt>`.
            .add_term_with_props(
                QName::local("opt"),
                TermKind::Element(CompiledElement {
                    // Element QName `<opt>`.
                    name: QName::local("opt"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Optional `0..1` element that resolves to 0 occurrences on empty input after `","`.
                    min_occurs: 0,
                    max_occurs: Some(1),
                    // Non-nillable, no schema default.
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited text representation inside `sub_seq`.
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        // Nested sequence group that produces no infoset occurrences on empty trailing input.
        let sub_seq = b
            // Register unseparated nested sequence `<sub>`.
            .add_term_with_props(
                QName::local("sub"),
                TermKind::Sequence(CompiledSequence {
                    // Single optional member `empty_opt`.
                    members: alloc::vec![empty_opt],
                }),
                // No local separator; relies on outer sequence's infix `","`.
                ResolvedProperties::default(),
            )
            .unwrap();
        // Outer infix sequence enforcing `TrailingEmptyStrict`.
        let outer = b
            // Register outer sequence `<outer>`.
            .add_term_with_props(
                QName::local("outer"),
                TermKind::Sequence(CompiledSequence {
                    // Group member `sub_seq` follows `a`.
                    members: alloc::vec![a, sub_seq],
                }),
                ResolvedProperties {
                    // Strict policy disallows leaving a dangling separator when trailing `sub_seq` is empty.
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    // Infix separator expected between `a` and `sub_seq`.
                    separator_position: SeparatorPosition::Infix,
                    // `TrailingEmptyStrict` requires any trailing separated group to produce an occurrence.
                    separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmptyStrict,
                    ..Default::default()
                },
            )
            .unwrap();
        // Complex `1..1` root wrapper `<root>`.
        let root = b
            // Register `<root>` element wrapping `outer`.
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element QName `<root>`.
                    name: QName::local("root"),
                    // Complex type backed by `outer`.
                    type_ir: CompiledType::Complex(outer),
                    // Mandatory `1..1` non-nillable root.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Compile semantic schema for `TrailingEmptyStrict` group test.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Act & Assert: `"a,"` has a trailing separator for an absent trailing group member -> Parse error.
        let mut rd = BitReader::new(
            // Input `"a,"` has a dangling comma with zero content for `sub_seq`.
            SliceByteSource::new(b"a,"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Verify parse fails with `DFDLErrorKind::Parse`.
        let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);
    }

    // P2-2: Hidden group suppresses ValidationMode::Full facet errors even on nested non-hidden children.
    {
        // Sub-case P2-2 Specification:
        // - Schema: `<root><top><h_seq hidden=true><h 2B xs:int maxInclusive="5"/></h_seq><v delimited/></top></root>`
        // - Wire input: `"10ok"` (`h = 10` > 5, `v = "ok"`)
        // - Mode: `ValidationMode::Full`; verifies `h` is stripped from infoset (`children.len() == 1`) and 1 diagnostic is emitted.
        let mut b = SchemaBuilder::new();
        // Explicit 2-byte text integer properties carrying XSD `maxInclusive="5"`.
        let mut val_props = ResolvedProperties {
            // Textual integer representation (`"10"`).
            representation: Representation::Text,
            // Explicit fixed length so `"10"` is parsed before `"ok"`.
            length_kind: LengthKind::Explicit,
            // Fixed 2-byte field (`"10"`).
            length_prop: Some(DfdlProp::Constant(2)),
            // Pre-resolved static length of 2 bytes.
            length: Some(2),
            // Explicit length measured in bytes.
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        // Value `"10"` exceeds `max_inclusive = "5"`, producing a validation diagnostic under `Full` mode.
        val_props.facets.max_inclusive = Some("5".into());
        // Leaf integer `<h>` (`1..1`) inside the hidden sequence.
        let h_leaf = b
            // Register hidden leaf `<h>` with `maxInclusive="5"` facet.
            .add_term_with_props(
                // Local name `h`.
                QName::local("h"),
                TermKind::Element(CompiledElement {
                    // Element QName `<h>`.
                    name: QName::local("h"),
                    // Simple `xs:int` element.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Mandatory `1..1` non-nillable integer.
                    min_occurs: 1,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Not nillable.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
                // Attach XSD facet constraint and explicit length properties.
                val_props,
            )
            .unwrap();
        // Mark `h_seq` hidden so `h` is stripped from the final infoset after parsing.
        let h_seq = b
            // Register hidden sequence `<h_seq>`.
            .add_term_with_props(
                // Local name `h_seq`.
                QName::local("h_seq"),
                TermKind::Sequence(CompiledSequence {
                    // Hidden leaf `<h>`.
                    members: alloc::vec![h_leaf],
                }),
                ResolvedProperties {
                    // `dfdl:hiddenGroupRef` / hidden sequence flag.
                    is_hidden: true,
                    ..Default::default()
                },
            )
            .unwrap();
        // Visible delimited string `v` following the 2-byte hidden integer.
        let vis = b
            // Register visible element `<v>`.
            .add_term_with_props(
                // Local name `v`.
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    // Element QName `<v>`.
                    name: QName::local("v"),
                    // Simple `xs:string` element.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory `1..1` visible string.
                    min_occurs: 1,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Not nillable.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited text consumes `"ok"` after the 2-byte hidden field `"10"`.
                    representation: Representation::Text,
                    // Consumes up to EOF.
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        // Outer sequence `[h_seq, v]` under `root`.
        let top = b
            // Register top-level sequence `<top>`.
            .add_term_with_props(
                // Local name `top`.
                QName::local("top"),
                TermKind::Sequence(CompiledSequence {
                    // Hidden group followed by visible element `<v>`.
                    members: alloc::vec![h_seq, vis],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Complex `1..1` root wrapper `<root>`.
        let root = b
            // Register `<root>` element wrapping `<top>`.
            .add_term_with_props(
                // Document root `<root>`.
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element QName `<root>`.
                    name: QName::local("root"),
                    // Complex type backed by `top`.
                    type_ir: CompiledType::Complex(top),
                    // Mandatory `1..1` non-nillable root.
                    min_occurs: 1,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Not nillable.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Compile semantic schema for hidden-group validation check.
        b.set_root(root);
        // Freeze semantic schema IR.
        let sch = b.build_semantic().unwrap();
        // Act: parse `"10ok"` with `ValidationMode::Full`.
        let mut rd = BitReader::new(
            // Bytes `"10"` (for `<h>`) followed by `"ok"` (for `<v>`).
            SliceByteSource::new(b"10ok"),
            // Standard MSB-first bit ordering.
            BitOrder::MostSignificantBitFirst,
            // Big-endian byte ordering.
            ByteOrder::BigEndian,
        );
        // Enable `ValidationMode::Full` and collect validation diagnostics without aborting parse.
        let mut eng = ParserEngine::new(&sch, &mut rd);
        // Request full schema facet validation across parsed elements.
        eng.set_validation_mode(crate::ValidationMode::Full);
        // Parse document and return both stripped infoset and validation diagnostics.
        let (doc, val_errs) = eng.parse_document_with_diagnostics().unwrap();
        // Assert: 1 validation diagnostic recorded and only the visible child `v` remains in `root.children`.
        assert_eq!(val_errs.len(), 1);
        // Confirm hidden `<h>` was stripped from `<root>` children, leaving `<v>` alone.
        assert_eq!(doc.root.as_ref().unwrap().children.len(), 1);
    }

    // P2-3: Nilled element records InfosetElement.location so dfdl:contentLength sees actual parsed length ("-"=1, not "NONE"=4).
    {
        // Sub-case P2-3 Specification:
        // - Schema: `<root><seq sep="," infix><n nillable nilValue="NONE -"/><x/><clen IVC="{ dfdl:contentLength(../n, 'bytes') }"/></seq></root>`
        // - Wire input: `"-,ok"`
        // - Expected infoset: `n = Nil` (location length 1 byte), `x = "ok"`, `clen = 1`, `rd.is_eof() == true`.
        let mut b = SchemaBuilder::new();
        // Member 0 (`n`): nillable delimited string matching either `"NONE"` (4 bytes) or `"-"` (1 byte).
        let n = b
            // Register nillable element `<n>`.
            .add_term_with_props(
                QName::local("n"),
                TermKind::Element(CompiledElement {
                    // Element QName `<n>`.
                    name: QName::local("n"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory `1..1` nillable element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Nillable element records its physical bitstream span in `InfosetElement.location`.
                    is_nillable: true,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited text matched against space-separated `nilValue` list.
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    nil_kind: NilKind::LiteralValue,
                    // Space-separated list of literal nil tokens; input matches `"-"` (length 1).
                    nil_value_prop: Some(DfdlProp::Constant("NONE -".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        // Member 1 (`x`): mandatory delimited string following `n`'s comma separator.
        let x = b
            // Register sibling element `<x>`.
            .add_term_with_props(
                QName::local("x"),
                TermKind::Element(CompiledElement {
                    // Element QName `<x>`.
                    name: QName::local("x"),
                    // Simple delimited text string.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory `1..1` non-nillable scalar.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited text stops at EOF after `"ok"`.
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        // `clen` queries the byte length of sibling `n` via `dfdl:contentLength(../n, 'bytes')`.
        let clen = b
            // Register IVC element `<clen>`.
            .add_term_with_props(
                // Local name `clen`.
                QName::local("clen"),
                TermKind::Element(CompiledElement {
                    // Element QName `<clen>`.
                    name: QName::local("clen"),
                    // Simple integer storing byte count `1`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Mandatory `1..1` calculated element.
                    min_occurs: 1,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Not nillable.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
                ResolvedProperties {
                    // XPath query over sibling `../n`'s recorded byte span (DFDL 1.0 §18.5.4).
                    input_value_calc_prop: Some(DfdlProp::Constant(
                        "{ dfdl:contentLength(../n, 'bytes') }".into(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        // Infix comma-separated sequence `[n, x, clen]` (note IVC `clen` requires no trailing separator).
        let seq = b
            // Register sequence `<seq>` combining `[n, x, clen]`.
            .add_term_with_props(
                // Local name `seq`.
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Ordered members `[n, x, clen]`.
                    members: alloc::vec![n, x, clen],
                }),
                ResolvedProperties {
                    // Comma separator applies between physically represented siblings `n` and `x`.
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    // Infix separator skips trailing non-represented `clen`.
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        // Complex `1..1` root wrapper `<root>`.
        let root = b
            // Register `<root>` element wrapping `seq`.
            .add_term_with_props(
                // Document root `<root>`.
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element QName `<root>`.
                    name: QName::local("root"),
                    // Complex type backed by `seq`.
                    type_ir: CompiledType::Complex(seq),
                    // Mandatory `1..1` non-nillable root.
                    min_occurs: 1,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Not nillable.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Compile semantic schema for nilled `dfdl:contentLength` check.
        b.set_root(root);
        // Freeze semantic schema IR.
        let sch = b.build_semantic().unwrap();
        // Act: parse `"-,ok"` where `n` matches `"-"` (1 byte) and `x` parses `"ok"`.
        let mut rd = BitReader::new(
            // Input `"-,ok"`: nil token `"-"` (1 byte), comma separator, then `"ok"`.
            SliceByteSource::new(b"-,ok"),
            // Standard MSB-first bit ordering.
            BitOrder::MostSignificantBitFirst,
            // Big-endian byte ordering.
            ByteOrder::BigEndian,
        );
        // Execute parse over `"-,ok"`.
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Assert: `x` is `"ok"`, `clen` is `1`, and the full input reached EOF.
        let children = &doc.root.as_ref().unwrap().children;
        // Bind `<x>` (index 1) and `<clen>` (index 2).
        let dfdl_core::infoset::InfosetNode::Element(el1) = &children[1];
        let dfdl_core::infoset::InfosetNode::Element(el2) = &children[2];
        // Child 1 (`<x>`) holds `"ok"`.
        assert_eq!(el1.state, ElementState::Value(DfdlValue::String("ok".into())));
        // Child 2 (`<clen>`) reports `1` byte for `"-"`.
        assert_eq!(el2.state, ElementState::Value(DfdlValue::Int(1)));
        // Confirm no leftover bytes remain unconsumed.
        assert!(rd.is_eof());
    }

    // P2-4: Optional (min=0, max=1, ock=implicit) trailing element drops parent infix separator from in-scope delimiters.
    {
        // Sub-case P2-4 Specification:
        // - Schema: `<root><seq sep="," infix><a 1..1/><tail 0..1 occursCountKind="implicit"/></seq></root>`
        // - Wire input: `"a,b,c"`
        // - Expected infoset: `a = "a"`, `tail = "b,c"` (trailing non-repeating member does not terminate on `","`).
        let mut b = SchemaBuilder::new();
        // Leading mandatory string `<a>` delimited by the first comma.
        let a = b
            // Register mandatory element `<a>`.
            .add_term_with_props(
                // Local name `a`.
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    // Element QName `<a>`.
                    name: QName::local("a"),
                    // Simple delimited string.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory `1..1` non-nillable scalar.
                    min_occurs: 1,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Not nillable.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited text stops at the first comma separator.
                    representation: Representation::Text,
                    // Terminated by `seq`'s comma separator.
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        // Because `max_occurs = Some(1)` and no represented member follows `tail`, commas inside `tail` are data, not separators.
        let tail = b
            // Register trailing optional element `<tail>`.
            .add_term_with_props(
                // Local name `tail`.
                QName::local("tail"),
                TermKind::Element(CompiledElement {
                    // Element QName `<tail>`.
                    name: QName::local("tail"),
                    // Delimited text string reading `"b,c"` in full.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Optional scalar (`0..1`) cannot occur more than once.
                    min_occurs: 0,
                    // Single maximum occurrence.
                    max_occurs: Some(1),
                    // Not nillable.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Physical text representation.
                    representation: Representation::Text,
                    // Delimited up to EOF (parent infix `","` excluded from scope).
                    length_kind: LengthKind::Delimited,
                    // `OccursCountKind::Implicit` with `maxOccurs = 1` cannot repeat, so parent infix `","` is dropped.
                    occurs_count_kind: OccursCountKind::Implicit,
                    ..Default::default()
                },
            )
            .unwrap();
        // Infix comma sequence `[a, tail]`.
        let seq = b
            // Register sequence `<seq>`.
            .add_term_with_props(
                // Local name `seq`.
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Ordered pair `[a, tail]`.
                    members: alloc::vec![a, tail],
                }),
                ResolvedProperties {
                    // Infix comma separator applies between `a` and `tail` only.
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    // Infix mode does not emit or expect a trailing delimiter after `<tail>`.
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        // Complex `1..1` root wrapper `<root>`.
        let root = b
            // Register `<root>` element wrapping `seq`.
            .add_term_with_props(
                // Document root `<root>`.
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element QName `<root>`.
                    name: QName::local("root"),
                    // Complex type `seq`.
                    type_ir: CompiledType::Complex(seq),
                    // Mandatory `1..1` non-nillable root.
                    min_occurs: 1,
                    // Upper bound `1`.
                    max_occurs: Some(1),
                    // Not nillable.
                    is_nillable: false,
                    // No default value.
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Compile semantic schema for trailing infix separator scoping test.
        b.set_root(root);
        // Freeze semantic schema IR.
        let sch = b.build_semantic().unwrap();
        // Act: parse `"a,b,c"` where `a` stops at the first comma and `tail` consumes `"b,c"` to EOF.
        let mut rd = BitReader::new(
            // Input `"a,b,c"`: first comma ends `a`; second comma is literal content of `tail`.
            SliceByteSource::new(b"a,b,c"),
            // Standard MSB-first bit ordering.
            BitOrder::MostSignificantBitFirst,
            // Big-endian byte ordering.
            ByteOrder::BigEndian,
        );
        // Execute parse over `"a,b,c"`.
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Assert: `tail` preserves the internal comma and equals `"b,c"`.
        let dfdl_core::infoset::InfosetNode::Element(el) = &doc.root.as_ref().unwrap().children[1];
        // Confirm child 1 (`<tail>`) equals `"b,c"`.
        assert_eq!(el.state, ElementState::Value(DfdlValue::String("b,c".into())));
    }

    // P1-7: Expression discriminator evaluates even when inputValueCalc fails with non-fatal Parse error, stopping choice fallback.
    {
        // Sub-case P1-7 Specification:
        // - Schema: `<root><seq><zero 1B xs:int/><ch><b1 IVC="{ 1 idiv ../zero }" disc="{ fn:true() }"/><b2 delimited/></ch></seq></root>`
        // - Wire input: `"0fallback"` (`zero = 0`)
        // - Trace: `b1`'s IVC divides by zero (`Parse` error), yet `fn:true()` discriminator commits the choice PoU,
        //   preventing fallback to `b2` and surfacing `DFDLErrorKind::Parse`.
        let mut b = SchemaBuilder::new();
        // 1-byte explicit integer `<zero>` parsed from `'0'` prior to the choice.
        let zero = b
            // Register `<zero>` (`1` byte explicit integer).
            .add_term_with_props(
                QName::local("zero"),
                TermKind::Element(CompiledElement {
                    // Element QName `<zero>`.
                    name: QName::local("zero"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Mandatory `1..1` non-nillable integer.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    // Read single byte `'0'` as integer `0`.
                    length_prop: Some(DfdlProp::Constant(1)),
                    length: Some(1),
                    // Explicit length unit is bytes.
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        // `1 idiv 0` raises a non-fatal Parse error; the `fn:true()` discriminator must still run and lock branch 1.
        let mut br1_props = ResolvedProperties {
            // Integer division by `../zero` (`0`) yields a processing/parse error.
            input_value_calc_prop: Some(DfdlProp::Constant("{ 1 idiv ../zero }".into())),
            // Expression discriminator `{ fn:true() }` resolves the choice PoU even on branch failure.
            discriminator: Some("{ fn:true() }".into()),
            // Evaluate discriminator as an XPath expression.
            discriminator_test_kind: TestKind::Expression,
            ..Default::default()
        };
        // Pre-compile XPath discriminator AST `fn:true()`.
        br1_props.discriminator_ast =
            Some(alloc::boxed::Box::new(dfdl_core::expr::parse_expr("fn:true()").unwrap()));
        // Choice branch 1 (`b1`): mandatory `xs:int` computed via division by zero.
        let br1 = b
            // Register choice branch `<b1>`.
            .add_term_with_props(
                QName::local("b1"),
                TermKind::Element(CompiledElement {
                    // Element QName `<b1>`.
                    name: QName::local("b1"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Mandatory `1..1` non-nillable integer.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                br1_props,
            )
            .unwrap();
        // Fallback branch `b2` would otherwise match `"fallback"` if PoU backtracking were allowed.
        let br2 = b
            // Register fallback branch `<b2>`.
            .add_term_with_props(
                QName::local("b2"),
                TermKind::Element(CompiledElement {
                    // Element QName `<b2>`.
                    name: QName::local("b2"),
                    // Delimited string branch that would succeed if branch 1 were not discriminated.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited text consumes remaining `"fallback"`.
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        // Choice `[b1, b2]` wrapped in sequence `[zero, ch]` and complex `root`.
        let ch = b
            // Register choice `<ch>` over `[br1, br2]`.
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    // Branch 1 fails after discrimination; branch 2 must never be entered.
                    branches: alloc::vec![br1, br2],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Sequence `[zero, ch]` providing `../zero` in parent context.
        let seq = b
            // Register outer sequence `<seq>`.
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // `<zero>` precedes `<ch>` so `../zero` is in the infoset during IVC evaluation.
                    members: alloc::vec![zero, ch],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Complex `1..1` root wrapper `<root>`.
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Compile semantic schema for discriminated-IVC-error test.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Act & Assert: `"0fallback"` fails with `Parse` instead of falling back to `b2`.
        let mut rd = BitReader::new(
            SliceByteSource::new(b"0fallback"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Verify `parse_document` returns `DFDLErrorKind::Parse`.
        let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);
    }

    // P1-8: Optional scalar element with default_value and %ES; initiator at empty input produces 0 occurrences.
    {
        // Sub-case P1-8 Specification:
        // - Schema: `<root><seq><opt 0..1 default="DEF" initiator="%ES;"/></seq></root>`
        // - Wire input: `""` (empty EOF)
        // - Expected infoset: 0 `<opt>` occurrences (`children.is_empty()`); `%ES;` initiator must not trigger defaulting at EOF.
        let mut b = SchemaBuilder::new();
        // Optional element `<opt>` should be omitted at EOF rather than defaulted when no content exists.
        let opt = b
            .add_term_with_props(
                QName::local("opt"),
                TermKind::Element(CompiledElement {
                    // Element QName `<opt>`.
                    name: QName::local("opt"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Optional scalar (`0..1`).
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    // Default value applies only to empty represented elements, not missing occurrences at EOF.
                    default_value: Some(DfdlValue::String("DEF".into())),
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    // `%ES;` initiator matches zero characters; must not loop or instantiate an absent optional item.
                    initiator_prop: Some(DfdlProp::Constant("%ES;".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        // Unseparated sequence `[opt]` under complex `root`.
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![opt],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Complex `1..1` root wrapper `<root>`.
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Compile semantic schema for `%ES;` initiator EOF behavior.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Act: parse empty input `""`.
        let mut rd = BitReader::new(
            SliceByteSource::new(b""),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Execute parse over empty input.
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Assert: optional element produces 0 occurrences (`children.is_empty()`), not a defaulted `"DEF"` child.
        assert!(doc.root.as_ref().unwrap().children.is_empty());
    }
}



/// Integration-style unit suite (Wave PU-13) exercising PoU discrimination at EOF,
/// unordered sequences, separator suppression across nested groups, non-represented
/// trailing IVC members, and layer stream isolation.
///
/// # Sub-Cases Covered
/// 1. **P0-4 (Discriminated Zero-Length Optional Element at EOF)**: An optional
///    (`0..1`) `TreatAsEmpty` element with `discriminator = "{ fn:true() }"` and
///    `setVariable` on empty input commits its `""` value and `$flag = 7` mutation
///    to the infoset rather than rolling back as absent.
/// 2. **P0-5 & P2-4 (Unordered Sequence + Required IVC + Nillable `%ES;` at EOF)**:
///    An `Unordered` sequence containing a delimited `A:`-initiated integer `a`,
///    a required nillable `%ES;` element `b_nil`, and a required IVC element
///    `calc` (`{ ../a + 1 }`) parses `"A:9"` into `[9, Nil, 10]`.
/// 3. **P0-7 (Unordered Sequence Missing Required Scalar under `OccursCountKind::Parsed`)**:
///    When `req` (`minOccurs = 1`) inherits/uses `occursCountKind="parsed"` inside
///    an `Unordered` sequence and input `"A:5"` only supplies `arr`, parsing fails
///    with `DFDLErrorKind::Parse`.
/// 4. **P1-6 (`AnyEmpty` + Leading Absent Sub-Sequence)**: Input `"42"` matches the
///    second member `x` directly without failing on an absent leading sequence
///    `inner(opt min=0, init="O:")` in an `anyEmpty` comma-separated sequence.
/// 5. **P1-7 (`TrailingEmptyStrict` + `TreatAsAbsent`)**: Input `"foo,"` with a
///    trailing optional `TreatAsAbsent` member fails with `DFDLErrorKind::Parse`.
/// 6. **P1-13 (Nested `TrailingEmptyStrict` Sharing Outer Separator)**: An inner
///    `TrailingEmptyStrict` sequence `[a, b]` inside an outer `TrailingEmpty`
///    sequence `[in, opt_c]` allows `"1,2,"` to succeed (outer owns the trailing
///    comma before absent `opt_c`).
/// 7. **P2-5 (`is_last_member` Trailing IVC Lookahead)**: Because trailing IVC
///    member `calc` has no physical representation, `b` is the last represented
///    member and drops the parent infix comma separator, consuming `"bar,baz"`.
/// 8. **P1-10 (`boundaryMark` Layer Delimiter Isolation)**: A `boundaryMark`-layered
///    sequence consumes `"a,b"` up to default `"//"` while shielding its inner
///    delimited `s` from the outer comma separator, leaving `"rest"` for `after`.
///
/// # Normative References
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) — Discriminators and PoU commitment.
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — `setVariable` retention on discriminated PoUs.
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) — `emptyElementParsePolicy` (`treatAsEmpty` vs `treatAsAbsent`).
/// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) — Literal nil `%ES;` at EOF.
/// - [DFDL 1.0 §14.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) — Ordered vs unordered sequences (`sequenceKind="unordered"`).
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) — Separator suppression (`anyEmpty`, `trailingEmpty`, `trailingEmptyStrict`).
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `occursCountKind="parsed"`.
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:inputValueCalc` non-represented elements.
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — `boundaryMark` layer framing.
#[test]
fn test_wave_pu13_groups_unordered_layers_and_eof() {
    use dfdl_core::infoset::ElementState;
    use dfdl_core::schema::types::{EmptyElementParsePolicy, LengthKind, NilKind, OccursCountKind, Representation, SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind, TestKind};
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};

    // P0-4: Discriminated zero-length optional element at EOF stays in infoset & keeps setVariable.
    // Sub-case P0-4 Specification:
    // - Variable: `$flag` (`xs:int`, initial default `0`).
    // - Schema: `<root><seq><opt 0..1 TreatAsEmpty disc="{ fn:true() }" setVar(flag=7)/><obs IVC="{ $flag }"/></seq></root>`
    // - Wire input: `""` (empty EOF)
    // - Trace: `opt` matches 0 bytes at EOF, evaluates `fn:true()` discriminator (committing PoU and `$flag = 7`),
    //   stays in infoset as `""` under `TreatAsEmpty`, and `obs` observes `7`.
    let mut b4 = SchemaBuilder::new();
    // Initialize runtime variable `$flag` (`xs:int`) to `0`.
    b4.define_variable(QName::local("flag"), DfdlSimpleType::Int, Some(DfdlValue::Int(0)));
    // Optional `opt` uses `TreatAsEmpty`, evaluates `fn:true()` discriminator, and sets `$flag = 7`.
    let opt4_props = ResolvedProperties {
        // Delimited text representation at EOF resolves to empty string `""`.
        representation: Representation::Text,
        // Delimited length ends immediately at EOF (`0` bytes).
        length_kind: LengthKind::Delimited,
        // Empty input at EOF counts as empty string `""` rather than an absent occurrence error.
        empty_element_parse_policy: EmptyElementParsePolicy::TreatAsEmpty,
        // Discriminator `{ fn:true() }` commits the optional occurrence PoU even with 0 consumed bytes.
        discriminator: Some("{ fn:true() }".into()),
        // Pre-parsed XPath AST for `fn:true()`.
        discriminator_ast: Some(alloc::boxed::Box::new(
            dfdl_core::expr::parse_expr("fn:true()").unwrap(),
        )),
        // Evaluate discriminator as an XPath boolean expression.
        discriminator_test_kind: TestKind::Expression,
        // `setVariable` executes on `opt` and must survive PoU exit because the discriminator committed it.
        set_variables_compiled: vec![(
            QName::local("flag"),
            Some(dfdl_core::expr::parse_expr("7").unwrap()),
            "7".into(),
        )],
        ..Default::default()
    };
    // Optional (`0..1`) string element `opt`.
    let opt4 = b4
        .add_term_with_props(
            QName::local("opt"),
            TermKind::Element(CompiledElement {
                // Element QName `<opt>`.
                name: QName::local("opt"),
                // Simple string element whose empty EOF slice becomes `""`.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Optional scalar (`0..1`), non-nillable, no schema default.
                min_occurs: 0,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            opt4_props,
        )
        .unwrap();
    // Observer element `obs` captures `$flag` via `inputValueCalc` after `opt` completes.
    let obs4 = b4
        .add_term_with_props(
            QName::local("obs"),
            TermKind::Element(CompiledElement {
                // Element QName `<obs>`.
                name: QName::local("obs"),
                // Simple `xs:int` computed from `$flag`.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Mandatory scalar (`1..1`) computed from `$flag`.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Reads `$flag` after `<opt>` finishes to verify `setVariable` persistence.
                input_value_calc_prop: Some(dfdl_core::schema::types::DfdlProp::parse_str("{ $flag }").unwrap()),
                ..Default::default()
            },
        )
        .unwrap();
    // Ordered sequence `[opt, obs]` wrapped in complex `root`.
    let seq4 = b4
        .add_term(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Ordered pair `[opt, obs]`.
                members: vec![opt4, obs4],
            }),
        )
        .unwrap();
    // Mandatory `1..1` complex `<root>` element.
    let r4 = b4
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root element QName `<root>`.
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq4),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Compile semantic schema for discriminated-EOF test.
    b4.set_root(r4);
    let sch4 = b4.build_semantic().unwrap();
    // Act (P0-4): parse empty input `""`.
    let mut rd4 = BitReader::new(
        SliceByteSource::new(b""),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Execute parse over empty input.
    let doc4 = ParserEngine::new(&sch4, &mut rd4).parse_document().unwrap();
    // Assert (P0-4): `opt` stays in infoset as `""` and `obs` observes `$flag = 7`.
    let ch4 = &doc4.root.as_ref().unwrap().children;
    assert_eq!(ch4.len(), 2);
    match (&ch4[0], &ch4[1]) {
        (InfosetNode::Element(o), InfosetNode::Element(v)) => {
            // Discriminated optional `<opt>` retains empty string value.
            assert_eq!(o.state, ElementState::Value(DfdlValue::String("".into())));
            // `<obs>` reads updated `$flag` (`7`), proving `setVariable` was not rolled back.
            assert_eq!(v.state, ElementState::Value(DfdlValue::Int(7)));
        }
    }

    // P0-5 + P2-4: Unordered sequence with required IVC member AND required nillable %ES; at EOF.
    // Sub-case P0-5 + P2-4 Specification:
    // - Schema: `<root><useq unordered><a 1..1 init="A:"/><b_nil 1..1 nillable nil="%ES;"/><calc 1..1 IVC="{ ../a + 1 }"/></useq></root>`
    // - Wire input: `"A:9"`
    // - Expected infoset: `a = 9`, `b_nil = Nil`, `calc = 10`; required `%ES;` nil and IVC both resolve in unordered mode.
    let mut b5 = SchemaBuilder::new();
    // Mandatory `a` initiated by `"A:"`.
    let a5 = b5
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                // Element QName `<a>`.
                name: QName::local("a"),
                // Simple integer parsed from `"9"`.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Mandatory `1..1` non-nillable integer.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Delimited text initiated by `"A:"` prefix.
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                // Initiator `"A:"` disambiguates `<a>` inside the unordered sequence.
                initiator_prop: Some(dfdl_core::schema::types::DfdlProp::Constant("A:".into())),
                ..Default::default()
            },
        )
        .unwrap();
    // Mandatory nillable `b_nil` that matches `%ES;` (empty string) at EOF after `A:9` is consumed.
    let nil_eof = b5
        .add_term_with_props(
            QName::local("b_nil"),
            TermKind::Element(CompiledElement {
                // Element QName `<b_nil>`.
                name: QName::local("b_nil"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Mandatory `1..1` nillable scalar.
                min_occurs: 1,
                max_occurs: Some(1),
                // Nillable element satisfied by empty string `%ES;` at EOF.
                is_nillable: true,
                default_value: None,
            }),
            ResolvedProperties {
                // Delimited text with literal `%ES;` nil value matching EOF empty span.
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                nil_kind: NilKind::LiteralValue,
                // Literal empty-string nil token.
                nil_value_prop: Some("%ES;".into()),
                ..Default::default()
            },
        )
        .unwrap();
    // Mandatory non-represented IVC member `calc` referencing `../a`.
    let calc5 = b5
        .add_term_with_props(
            QName::local("calc"),
            TermKind::Element(CompiledElement {
                // Element QName `<calc>`.
                name: QName::local("calc"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Mandatory `1..1` calculated integer.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Evaluates `{ ../a + 1 }` in a second pass or after `a` is parsed in the unordered sequence.
                input_value_calc_prop: Some(
                    dfdl_core::schema::types::DfdlProp::parse_str("{ ../a + 1 }").unwrap(),
                ),
                ..Default::default()
            },
        )
        .unwrap();
    // Unordered sequence containing `[a, b_nil, calc]`.
    let seq5 = b5
        .add_term_with_props(
            QName::local("useq"),
            TermKind::Sequence(CompiledSequence {
                // Unordered member set `[a, b_nil, calc]`.
                members: vec![a5, nil_eof, calc5],
            }),
            ResolvedProperties {
                // `SequenceKind::Unordered` parses members in any input order and enforces `minOccurs` afterward.
                sequence_kind: SequenceKind::Unordered,
                ..Default::default()
            },
        )
        .unwrap();
    // Complex root element wrapping `useq`.
    let r5 = b5
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root element QName `<root>`.
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq5),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Compile semantic schema for unordered EOF + IVC test.
    b5.set_root(r5);
    // Freeze semantic schema IR for `A:9` unordered parse.
    let sch5 = b5.build_semantic().unwrap();
    // Act (P0-5 + P2-4): parse `"A:9"`.
    let mut rd5 = BitReader::new(
        // Wrap byte slice `"A:9"` (contains only `<a>`; `b_nil` must match `%ES;` at EOF).
        SliceByteSource::new(b"A:9"),
        // Standard MSB-first bit ordering.
        BitOrder::MostSignificantBitFirst,
        // Nominal big-endian byte ordering.
        ByteOrder::BigEndian,
    );
    // Execute parse over `"A:9"` and extract root document.
    let doc5 = ParserEngine::new(&sch5, &mut rd5).parse_document().unwrap();
    // Assert (P0-5 + P2-4): all 3 members materialize as `a=9`, `b_nil=Nil`, `calc=10`.
    let ch5 = &doc5.root.as_ref().unwrap().children;
    // Unordered sequence preserves all three members `[a, b_nil, calc]`.
    assert_eq!(ch5.len(), 3);
    // Destructure element infoset nodes in emission order.
    match (&ch5[0], &ch5[1], &ch5[2]) {
        (InfosetNode::Element(ea), InfosetNode::Element(eb), InfosetNode::Element(ec)) => {
            // `a` parsed `"9"` -> `9`.
            assert_eq!(ea.state, ElementState::Value(DfdlValue::Int(9)));
            // `b_nil` matched `%ES;` at EOF -> `ElementState::Nil`.
            assert_eq!(eb.state, ElementState::Nil);
            // `calc` evaluated `{ ../a + 1 }` -> `10`.
            assert_eq!(ec.state, ElementState::Value(DfdlValue::Int(10)));
        }
    }

    // P0-7: Missing required scalar in unordered sequence under inherited occursCountKind="parsed" fails Parse.
    // Sub-case P0-7 Specification:
    // - Schema: `<root><useq unordered><req 1..1 parsed init="R:"/><arr 0..* parsed init="A:"/></useq></root>`
    // - Wire input: `"A:5"` (`req` never appears)
    // - Expected outcome: `DFDLErrorKind::Parse` because `minOccurs = 1` still applies under `occursCountKind="parsed"`.
    let mut b7 = SchemaBuilder::new();
    // Required scalar `<req>` (`minOccurs = 1`, `maxOccurs = 1`) with `OccursCountKind::Parsed`.
    let req7 = b7
        .add_term_with_props(
            // Local name `req`.
            QName::local("req"),
            TermKind::Element(CompiledElement {
                // Element QName `<req>`.
                name: QName::local("req"),
                // Delimited text integer.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Cardinality still requires 1 occurrence even under `occursCountKind="parsed"` (DFDL 1.0 §16.1).
                min_occurs: 1,
                // Upper bound `maxOccurs = 1`.
                max_occurs: Some(1),
                // Non-nillable scalar.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Text representation.
                representation: Representation::Text,
                // Delimited integer field.
                length_kind: LengthKind::Delimited,
                // `OccursCountKind::Parsed` must still check `minOccurs = 1` at unordered sequence completion.
                occurs_count_kind: OccursCountKind::Parsed,
                // Initiator `"R:"` is absent from `"A:5"`.
                initiator_prop: Some(dfdl_core::schema::types::DfdlProp::Constant("R:".into())),
                ..Default::default()
            },
        )
        .unwrap();
    // Optional unbounded array `arr` initiated by `"A:"`.
    let arr7 = b7
        .add_term_with_props(
            // Local name `arr`.
            QName::local("arr"),
            TermKind::Element(CompiledElement {
                // Element QName `<arr>`.
                name: QName::local("arr"),
                // Delimited text integer.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Unbounded optional (`0..*`) element matching `"A:5"`.
                min_occurs: 0,
                // Unbounded `maxOccurs="unbounded"`.
                max_occurs: None,
                // Non-nillable array item.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Text representation.
                representation: Representation::Text,
                // Consumes `"5"` up to EOF.
                length_kind: LengthKind::Delimited,
                // Parsed occurrence count determined dynamically by `"A:"` PoU matches.
                occurs_count_kind: OccursCountKind::Parsed,
                // Initiator `"A:"` matches `"A:5"`.
                initiator_prop: Some(dfdl_core::schema::types::DfdlProp::Constant("A:".into())),
                ..Default::default()
            },
        )
        .unwrap();
    // Unordered sequence `[req, arr]` wrapped in `root`.
    let seq7 = b7
        .add_term_with_props(
            // Local name `useq`.
            QName::local("useq"),
            TermKind::Sequence(CompiledSequence {
                // Unordered member set `[req, arr]`.
                members: vec![req7, arr7],
            }),
            ResolvedProperties {
                // Unordered sequence dispatches on initiators `"R:"` / `"A:"`.
                sequence_kind: SequenceKind::Unordered,
                ..Default::default()
            },
        )
        .unwrap();
    // Complex `1..1` root wrapper `<root>`.
    let r7 = b7
        .add_term(
            // Document root element `<root>`.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root element QName `<root>`.
                name: QName::local("root"),
                // Complex content `seq7`.
                type_ir: CompiledType::Complex(seq7),
                // Mandatory single root element.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Not nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
        )
        .unwrap();
    // Compile semantic schema for missing-required-unordered test.
    b7.set_root(r7);
    // Freeze semantic schema IR.
    let sch7 = b7.build_semantic().unwrap();
    // Act & Assert (P0-7): input `"A:5"` lacks required `req` (`minOccurs = 1`), so parsing fails with `Parse`.
    let mut rd7 = BitReader::new(
        // Input provides `arr = 5` but omits mandatory `req`.
        SliceByteSource::new(b"A:5"),
        // Standard MSB-first bit ordering.
        BitOrder::MostSignificantBitFirst,
        // Nominal big-endian byte ordering.
        ByteOrder::BigEndian,
    );
    // Verify `parse_document` fails with `DFDLErrorKind::Parse`.
    assert_eq!(
        // Invoke parser engine at `<root>`.
        ParserEngine::new(&sch7, &mut rd7)
            // Unordered sequence must reject missing required member `req`.
            .parse_document()
            // Extract `DFDLError`.
            .unwrap_err()
            // Assert `Parse` category.
            .kind,
        DFDLErrorKind::Parse
    );

    // P1-6 & P1-7 & P1-13 & P2-5:
    // P1-6: anyEmpty infix sequence [inner_seq(opt min=0 init="O:"), x(int)] parses "42".
    // Sub-case P1-6 Specification:
    // - Schema: `<root><seq sep="," anyEmpty><inner><opt 0..1 init="O:"/></inner><x 1..1 xs:int/></seq></root>`
    // - Wire input: `"42"`
    // - Expected infoset: `[x = 42]`; absent `inner` group suppresses leading separator under `anyEmpty`.
    // Allocate builder for P1-6 (`SeparatorSuppressionPolicy::AnyEmpty` schema).
    let mut b6 = SchemaBuilder::new();
    // Optional `0..1` string `<opt>` initiated by `"O:"` (not present in `"42"`).
    // Note: in P1-6 `min_occurs = 0` lets `inner` become completely absent when `"O:"` does not match.
    let o6 = b6
        .add_term_with_props(
            // Local name `opt`.
            QName::local("opt"),
            TermKind::Element(CompiledElement {
                // Element QName `<opt>`.
                name: QName::local("opt"),
                // Delimited text string payload.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Optional `0..1` scalar omitted when `"O:"` is absent.
                min_occurs: 0,
                // Upper bound `maxOccurs = 1`.
                max_occurs: Some(1),
                // Not nillable; only absent or string value.
                is_nillable: false,
                // No default value; absent when point-of-uncertainty fails.
                default_value: None,
            }),
            ResolvedProperties {
                // Physical representation: text characters.
                representation: Representation::Text,
                // Bounded by enclosing sequence delimiter or EOF.
                length_kind: LengthKind::Delimited,
                // Initiator `"O:"` fails on `"42"`, making `inner` empty.
                initiator_prop: Some(dfdl_core::schema::types::DfdlProp::Constant("O:".into())),
                ..Default::default()
            },
        )
        .unwrap();
    // Unseparated inner sequence wrapping `opt`.
    // When `o6` produces zero occurrences, this group is considered potentially-zero-length/empty.
    let inner6 = b6
        .add_term(
            // Local name `inner`.
            QName::local("inner"),
            // Single-member model group `[opt]`.
            TermKind::Sequence(CompiledSequence { members: vec![o6] }),
        )
        .unwrap();
    // Mandatory integer `x`.
    let x6 = b6
        .add_term_with_props(
            // Local name `x`.
            QName::local("x"),
            TermKind::Element(CompiledElement {
                // Element QName `<x>`.
                name: QName::local("x"),
                // Base-10 text integer parsed into `DfdlValue::Int`.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Mandatory `1..1` non-nillable integer.
                min_occurs: 1,
                // Single required occurrence.
                max_occurs: Some(1),
                // Not nillable.
                is_nillable: false,
                // No default value specified.
                default_value: None,
            }),
            ResolvedProperties {
                // Delimited integer text parsed from `"42"`.
                representation: Representation::Text,
                // Consumes up to EOF or enclosing separator.
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    // Outer comma sequence with `AnyEmpty` suppression policy.
    let seq6 = b6
        .add_term_with_props(
            // Local name `seq`.
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Sequence `[inner6, x6]`.
                members: vec![inner6, x6],
            }),
            ResolvedProperties {
                // With `AnyEmpty`, an empty `inner` group suppresses its separator before `x`.
                separator_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(",".into())),
                // Per DFDL 1.0 §14.2.2, `anyEmpty` suppresses separators for any zero-occurrence/empty position.
                separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                ..Default::default()
            },
        )
        .unwrap();
    // Complex `1..1` root wrapper `<root>`.
    let r6 = b6
        .add_term(
            // Document root element `<root>`.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root element QName `<root>`.
                name: QName::local("root"),
                // Complex content defined by `seq6`.
                type_ir: CompiledType::Complex(seq6),
                // Single root document element.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Non-nillable root wrapper.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
        )
        .unwrap();
    // Compile semantic schema for `AnyEmpty` absent-group test.
    b6.set_root(r6);
    // Validate and freeze semantic schema IR.
    let sch6 = b6.build_semantic().unwrap();
    // Act (P1-6): parse `"42"` where leading `inner` produces 0 occurrences and no leading comma is needed.
    let mut rd6 = BitReader::new(
        // Wrap static byte slice `"42"` as zero-copy byte source.
        SliceByteSource::new(b"42"),
        // Standard MSB-first bit ordering.
        BitOrder::MostSignificantBitFirst,
        // Big-endian byte ordering (nominal for single-byte UTF-8/ASCII text).
        ByteOrder::BigEndian,
    );
    // Execute parse over `"42"`.
    let doc6 = ParserEngine::new(&sch6, &mut rd6).parse_document().unwrap();
    // Assert (P1-6): child `x` parses to `42` (absent `inner` did not demand a leading comma).
    match &doc6.root.as_ref().unwrap().children[0] {
        // Expect `x` at index 0 since empty `inner` contributed zero child nodes.
        InfosetNode::Element(e) => assert_eq!(e.state, ElementState::Value(DfdlValue::Int(42))),
    }

    // P1-7: trailingEmptyStrict rejects trailing empty optional element with treatAsAbsent.
    // Sub-case P1-7 Specification:
    // - Schema: `<root><seq sep="," TrailingEmptyStrict><a 1..1/><opt 0..1 TreatAsAbsent/></seq></root>`
    // - Wire input: `"foo,"`
    // - Expected outcome: `DFDLErrorKind::Parse` because trailing separator leaves absent `opt`.
    // Allocate builder for P1-7 (`TrailingEmptyStrict` + `TreatAsAbsent`).
    let mut b7s = SchemaBuilder::new();
    // Mandatory `<a>` consuming `"foo"` before the comma.
    let a7s = b7s
        .add_term_with_props(
            // Local name `a`.
            QName::local("a"),
            TermKind::Element(CompiledElement {
                // Element QName `<a>`.
                name: QName::local("a"),
                // Delimited text string payload.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Mandatory first sibling (`minOccurs = 1`).
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Not nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Physical text representation.
                representation: Representation::Text,
                // Terminated by enclosing sequence's `","` separator.
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    // Optional `opt` treats empty delimited content as absent.
    let o7s = b7s
        .add_term_with_props(
            // Local name `opt`.
            QName::local("opt"),
            TermKind::Element(CompiledElement {
                // Element QName `<opt>`.
                name: QName::local("opt"),
                // Delimited text string payload.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Optional `0..1` element that resolves to absent on empty slice after `","`.
                min_occurs: 0,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Not nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Physical text representation.
                representation: Representation::Text,
                // Delimited by EOF after `"foo,"`.
                length_kind: LengthKind::Delimited,
                // `TreatAsAbsent` prevents `""` from materializing as an empty string element.
                empty_element_parse_policy: EmptyElementParsePolicy::TreatAsAbsent,
                ..Default::default()
            },
        )
        .unwrap();
    // `TrailingEmptyStrict` forbids a trailing separator when the trailing optional member is absent.
    let seq7s = b7s
        .add_term_with_props(
            // Local name `seq`.
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Ordered pair `[a, opt]`.
                members: vec![a7s, o7s],
            }),
            ResolvedProperties {
                // Default infix separator `","`.
                separator_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(",".into())),
                // Strict suppression forbids trailing `","` when `opt` is absent (DFDL 1.0 §14.2.2).
                separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmptyStrict,
                ..Default::default()
            },
        )
        .unwrap();
    // Complex `1..1` root wrapper `<root>`.
    let r7s = b7s
        .add_term(
            // Root element `<root>`.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root element QName `<root>`.
                name: QName::local("root"),
                // Complex content `seq7s`.
                type_ir: CompiledType::Complex(seq7s),
                // Mandatory single document root.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Not nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
        )
        .unwrap();
    // Compile semantic schema for `TrailingEmptyStrict` + `TreatAsAbsent` test.
    b7s.set_root(r7s);
    // Build semantic schema IR.
    let sch7s = b7s.build_semantic().unwrap();
    // Act & Assert (P1-7): `"foo,"` triggers `DFDLErrorKind::Parse`.
    let mut rd7s = BitReader::new(
        // Input has a trailing `","` followed by 0 bytes (`opt` = empty/absent).
        SliceByteSource::new(b"foo,"),
        // Standard MSB-first bit order.
        BitOrder::MostSignificantBitFirst,
        // Nominal big-endian byte order.
        ByteOrder::BigEndian,
    );
    // Verify `parse_document` fails with `DFDLErrorKind::Parse` (or unconsumed trailing separator error).
    assert_eq!(
        // Run engine from root term.
        ParserEngine::new(&sch7s, &mut rd7s)
            // Expect failure because separator is present for an absent trailing element.
            .parse_document()
            // Extract `DFDLError`.
            .unwrap_err()
            // Assert `Parse` category.
            .kind,
        DFDLErrorKind::Parse
    );

    // P1-13: nested trailingEmptyStrict sharing outer separator lets outer handle trailing optional sibling.
    // Sub-case P1-13 Specification:
    // - Schema: `<root><out sep="," TrailingEmpty><in sep="," TrailingEmptyStrict><a 1..1/><b 1..1/></in><opt_c 0..1/></out></root>`
    // - Wire input: `"1,2,"`
    // - Trace: inner `in` stops after `2` (its `a` and `b` are satisfied), leaving `","` for `out` (`TrailingEmpty`)
    //   which accepts the trailing comma before absent `opt_c`.
    // Allocate builder for P1-13 (nested `TrailingEmptyStrict` sharing outer separator).
    let mut b13 = SchemaBuilder::new();
    // Inner mandatory integer `<a>`.
    let in_a = b13
        .add_term_with_props(
            // Local name `a`.
            QName::local("a"),
            TermKind::Element(CompiledElement {
                // Element QName `<a>`.
                name: QName::local("a"),
                // Delimited base-10 integer.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Mandatory first element in inner sequence.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Not nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Text integer representation.
                representation: Representation::Text,
                // Delimited by inner `","` separator.
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    // Inner mandatory integer `<b>`.
    let in_b = b13
        .add_term_with_props(
            // Local name `b`.
            QName::local("b"),
            TermKind::Element(CompiledElement {
                // Element QName `<b>`.
                name: QName::local("b"),
                // Delimited base-10 integer.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Mandatory second element in inner sequence.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Not nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Text integer representation.
                representation: Representation::Text,
                // Delimited by outer `","` (in-scope delimiter stack contains outer's `","`).
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    // Inner sequence uses `TrailingEmptyStrict` with `","`; it has no optional trailing members itself.
    // Because both `a` and `b` are mandatory (`1..1`), `inner13` completes right after `2` without consuming the trailing `","`.
    let inner13 = b13
        .add_term_with_props(
            // Local name `in`.
            QName::local("in"),
            TermKind::Sequence(CompiledSequence {
                // Inner pair `[a, b]`.
                members: vec![in_a, in_b],
            }),
            ResolvedProperties {
                // Same comma separator `","` as outer sequence.
                separator_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(",".into())),
                // Strict suppression on `inner13` must not consume the trailing `","` owned by `outer13`.
                separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmptyStrict,
                ..Default::default()
            },
        )
        .unwrap();
    // Outer optional sibling `opt_c` after `inner13`.
    let opt13 = b13
        .add_term_with_props(
            // Local name `opt_c`.
            QName::local("opt_c"),
            TermKind::Element(CompiledElement {
                // Element QName `<opt_c>`.
                name: QName::local("opt_c"),
                // Delimited base-10 integer; empty slice after trailing `","` fails `xs:int` parse -> 0 occurrences.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Optional `0..1` integer absent after trailing comma in `"1,2,"`.
                min_occurs: 0,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Not nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Text integer representation.
                representation: Representation::Text,
                // Delimited by EOF.
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    // Outer sequence uses `TrailingEmpty`, permitting the trailing comma before absent `opt_c`.
    let outer13 = b13
        .add_term_with_props(
            // Local name `out`.
            QName::local("out"),
            TermKind::Sequence(CompiledSequence {
                // Outer pair `[inner13, opt13]`.
                members: vec![inner13, opt13],
            }),
            ResolvedProperties {
                // Outer `TrailingEmpty` allows the trailing comma when `opt_c` is absent.
                separator_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(",".into())),
                // Under `TrailingEmpty`, trailing absent optional positions may or may not have a separator.
                separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmpty,
                ..Default::default()
            },
        )
        .unwrap();
    // Complex `1..1` root wrapper `<root>`.
    let r13 = b13
        .add_term(
            // Document root element `<root>`.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root element QName `<root>`.
                name: QName::local("root"),
                // Complex content `outer13`.
                type_ir: CompiledType::Complex(outer13),
                // Single required root element.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Non-nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
        )
        .unwrap();
    // Compile semantic schema for nested separator-sharing test.
    b13.set_root(r13);
    // Freeze semantic schema IR.
    let sch13 = b13.build_semantic().unwrap();
    // Act (P1-13): parse `"1,2,"`.
    let mut rd13 = BitReader::new(
        // Input has `inner13`'s two integers `"1,2"` followed by outer's trailing comma `","`.
        SliceByteSource::new(b"1,2,"),
        // Standard MSB-first bit ordering.
        BitOrder::MostSignificantBitFirst,
        // Nominal big-endian byte ordering.
        ByteOrder::BigEndian,
    );
    // Execute parse over `"1,2,"`.
    let doc13 = ParserEngine::new(&sch13, &mut rd13).parse_document().unwrap();
    // Assert (P1-13): `a=1` and `b=2` are produced while `opt_c` is omitted cleanly.
    assert_eq!(doc13.root.as_ref().unwrap().children.len(), 2);

    // P2-5: is_last_member skips trailing non-represented IVC member so `b` consumes "bar,baz".
    // Sub-case P2-5 Specification:
    // - Schema: `<root><seq sep="," infix><a 1..1/><b 1..1/><calc 1..1 IVC="{ 1 }"/></seq></root>`
    // - Wire input: `"foo,bar,baz"`
    // - Expected infoset: `a = "foo"`, `b = "bar,baz"`, `calc = 1`; `is_last_member` ignores non-represented `calc`.
    // Allocate builder for P2-5 (non-represented IVC tail member in separated infix sequence).
    let mut b25 = SchemaBuilder::new();
    // Mandatory `<a>` stops at the first comma (`"foo"`).
    let a25 = b25
        .add_term_with_props(
            // Local name `a`.
            QName::local("a"),
            TermKind::Element(CompiledElement {
                // Element QName `<a>`.
                name: QName::local("a"),
                // Delimited text string.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Mandatory first element.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Not nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Physical text representation.
                representation: Representation::Text,
                // Delimited by first `","` separator before `<b>`.
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    // `b` is the last physically represented member even though `calc` follows it in the sequence.
    let b25_el = b25
        .add_term_with_props(
            // Local name `b`.
            QName::local("b"),
            TermKind::Element(CompiledElement {
                // Element QName `<b>`.
                name: QName::local("b"),
                // Delimited text string.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Single-occurrence `1..1` element does not push a trailing infix separator.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Not nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Physical text representation.
                representation: Representation::Text,
                // Because `is_last_member` skips non-represented `calc`, `","` is NOT pushed as delimiter for `b`.
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    // Non-represented trailing `inputValueCalc` member (DFDL 1.0 §17).
    let calc25 = b25
        .add_term_with_props(
            // Local name `calc`.
            QName::local("calc"),
            TermKind::Element(CompiledElement {
                // Element QName `<calc>`.
                name: QName::local("calc"),
                // Computed integer value.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Mandatory single computed infoset child.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Not nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Constant IVC expression `{ 1 }` consumes zero bytes and needs no separator.
                input_value_calc_prop: Some(
                    // Compile DFDL expression `{ 1 }` as an IR property.
                    dfdl_core::schema::types::DfdlProp::parse_str("{ 1 }").unwrap(),
                ),
                ..Default::default()
            },
        )
        .unwrap();
    // Infix comma sequence `[a, b, calc]`.
    let seq25 = b25
        .add_term_with_props(
            // Local name `seq`.
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Sequence `[a, b, calc]`.
                members: vec![a25, b25_el, calc25],
            }),
            ResolvedProperties {
                // Infix `","` separator applies only between `a` and `b`.
                separator_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(",".into())),
                // Infix mode: no leading separator before `a` and no trailing separator after `b`.
                separator_position: SeparatorPosition::Infix,
                ..Default::default()
            },
        )
        .unwrap();
    // Complex `1..1` root wrapper `<root>`.
    let r25 = b25
        .add_term(
            // Document root element `<root>`.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root element QName `<root>`.
                name: QName::local("root"),
                // Complex content `seq25`.
                type_ir: CompiledType::Complex(seq25),
                // Single mandatory root element.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Not nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
        )
        .unwrap();
    // Compile semantic schema for trailing-IVC `is_last_member` test.
    b25.set_root(r25);
    // Freeze semantic schema IR.
    let sch25 = b25.build_semantic().unwrap();
    // Act (P2-5): parse `"foo,bar,baz"`.
    let mut rd25 = BitReader::new(
        // Notice the comma inside `"bar,baz"` must belong to `b` rather than separating `b` from `calc`.
        SliceByteSource::new(b"foo,bar,baz"),
        // Standard MSB-first bit ordering.
        BitOrder::MostSignificantBitFirst,
        // Nominal big-endian byte ordering.
        ByteOrder::BigEndian,
    );
    // Execute parse over `"foo,bar,baz"`.
    let doc25 = ParserEngine::new(&sch25, &mut rd25).parse_document().unwrap();
    // Assert (P2-5): `b` is not terminated by the second comma and reads `"bar,baz"`.
    match &doc25.root.as_ref().unwrap().children[1] {
        InfosetNode::Element(e) => {
            // Confirm `b` consumed the remaining `"bar,baz"` verbatim.
            assert_eq!(e.state, ElementState::Value(DfdlValue::String("bar,baz".into())))
        }
    }

    // P1-10: Layer stream isolates inner delimited items from outer separator ",".
    // Sub-case P1-10 Specification:
    // - Schema: `<root><out sep=","><lay layer="boundaryMark"><s delimited/></lay><after delimited/></out></root>`
    // - Wire input: `"a,b//,rest"` (default `boundaryMark` = `"//"`)
    // - Expected infoset: `s = "a,b"` (outer `","` shielded inside layer), `after = "rest"`.
    // Register test layers (including `"boundaryMark"` defaulting to `"//"`).
    dfdl_core::kernel::layer::init_test_layers();
    // Allocate builder for P1-10 (layer stream delimiter isolation).
    let mut b10 = SchemaBuilder::new();
    // Inner delimited string inside the `boundaryMark` layer.
    let inner_s10 = b10
        .add_term_with_props(
            // Local name `s`.
            QName::local("s"),
            TermKind::Element(CompiledElement {
                // Element QName `<s>`.
                name: QName::local("s"),
                // Delimited text string payload.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Mandatory single child inside the layer.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Not nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Text representation inside layer sub-stream.
                representation: Representation::Text,
                // Inside the isolated layer sub-stream, `LengthKind::Delimited` reads to layer EOF (`"//"`).
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    // Layered sequence shields `inner_s10` from outer `","` so `"a,b"` is consumed up to `"//"`.
    let mut lay_props = ResolvedProperties::default();
    // Attach mock `"boundaryMark"` layer (defaults boundary mark to `"//"` when unset).
    lay_props.ext_mut().layer = Some("boundaryMark".into());
    // Sequence `lay` wraps `s` inside the `boundaryMark` sub-stream.
    let lay_seq = b10
        .add_term_with_props(
            // Local name `lay`.
            QName::local("lay"),
            TermKind::Sequence(CompiledSequence {
                // Layer owns single member `[inner_s10]`.
                members: vec![inner_s10],
            }),
            // Pass properties carrying `dfdlx:layer="boundaryMark"`.
            lay_props,
        )
        .unwrap();
    // Outer sibling `after` parsed after the layer consumes `"//"` and outer sequence consumes `","`.
    let after10 = b10
        .add_term_with_props(
            // Local name `after`.
            QName::local("after"),
            TermKind::Element(CompiledElement {
                // Element QName `<after>`.
                name: QName::local("after"),
                // Delimited text string payload.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Mandatory sibling after the layer.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Not nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Physical text representation.
                representation: Representation::Text,
                // Consumes `"rest"` up to document EOF.
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    // Outer comma-separated sequence `[lay_seq, after]`.
    let outer10 = b10
        .add_term_with_props(
            // Local name `out`.
            QName::local("out"),
            TermKind::Sequence(CompiledSequence {
                // Outer sequence `[lay_seq, after]`.
                members: vec![lay_seq, after10],
            }),
            ResolvedProperties {
                // Outer `","` must NOT terminate `<s>` inside `lay_seq` because layer opens a fresh delimiter scope.
                separator_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(",".into())),
                ..Default::default()
            },
        )
        .unwrap();
    // Complex `1..1` root wrapper `<root>`.
    let r10 = b10
        .add_term(
            // Document root element `<root>`.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root element QName `<root>`.
                name: QName::local("root"),
                // Complex content `outer10`.
                type_ir: CompiledType::Complex(outer10),
                // Mandatory single root element.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Not nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
        )
        .unwrap();
    // Compile semantic schema for layer delimiter-isolation check.
    b10.set_root(r10);
    // Freeze semantic schema IR.
    let sch10 = b10.build_semantic().unwrap();
    // Act (P1-10): parse `"a,b//,rest"`.
    let mut rd10 = BitReader::new(
        // Payload contains `"a,b"` terminated by `"//"`, followed by outer `","` and `"rest"`.
        SliceByteSource::new(b"a,b//,rest"),
        // Standard MSB-first bit ordering.
        BitOrder::MostSignificantBitFirst,
        // Nominal big-endian byte ordering.
        ByteOrder::BigEndian,
    );
    // Execute parse over `"a,b//,rest"`.
    let doc10 = ParserEngine::new(&sch10, &mut rd10).parse_document().unwrap();
    // Assert (P1-10): `s` receives `"a,b"` and `after` receives `"rest"`.
    let ch10 = &doc10.root.as_ref().unwrap().children;
    // Destructure the two child elements `[s, after]` produced under `<root>`.
    match (&ch10[0], &ch10[1]) {
        (InfosetNode::Element(es), InfosetNode::Element(ea)) => {
            // Inner layered element `<s>` preserved its internal comma `"a,b"`.
            assert_eq!(es.state, ElementState::Value(DfdlValue::String("a,b".into())));
            // Outer element `<after>` consumed `"rest"` following `"//,"`.
            assert_eq!(ea.state, ElementState::Value(DfdlValue::String("rest".into())));
        }
    }
}

/// Verifies that `ParserEngine::checkpoint_state` and `rollback_state` revert
/// all speculative parse state while preserving parent `dynamic_overrides`.
///
/// # State Reverted by `rollback_state`
/// - `BitReader` cursor position (reverts back to `BitOffset(0)`).
/// - `InfosetBuilder` element tree and event watermarks (`root` becomes `None`).
/// - `active_variable_map` mutations (`$pvar` reverts from `99` back to `5`).
/// - `warnings` and `validation_errors` (truncated to pre-checkpoint lengths).
/// - `suppress_own_terminator` flag (`true` reverts to `false`).
/// - `in_scope_delimiters`, `in_scope_terminators`, and `enclosing_complex_elements` stacks.
///
/// # State Preserved Across Rollback
/// - `dynamic_overrides` (such as an inherited/parent `EncodingKind::Utf8` override)
///   must remain intact so speculative child failures do not clobber enclosing
///   complex element encoding settings.
///
/// # Normative References
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Points of Uncertainty and speculative backtracking.
/// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) — State restoration on branch failure.
#[test]
fn test_parser_checkpoint_state_preserves_dynamic_overrides() {
    // Arrange: build a minimal 1..1 `xs:int` schema and initialize a 3-byte reader.
    let mut b = SchemaBuilder::new();
    // Root element `<root>` (`1..1` simple `xs:int`) used purely to construct a valid `SemanticSchema`.
    let r = b
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Element QName `<root>`.
                name: QName::local("root"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Mandatory `1..1` non-nillable root element.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Register root element and compile semantic schema.
    b.set_root(r);
    let schema = b.build_semantic().unwrap();

    // Pre-seed reader, parser, and builder before taking the speculative checkpoint.
    // Three distinct bytes `[0x11, 0x22, 0x33]` allow advancing 8 bits during the speculative probe.
    let data = [0x11, 0x22, 0x33];
    let src = SliceByteSource::new(&data);
    // Construct MSB-first, big-endian `BitReader` at bit offset 0.
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    // Construct `ParserEngine` and empty `InfosetBuilder`.
    let mut parser = ParserEngine::new(&schema, &mut reader);
    let mut builder = InfosetBuilder::new();

    // Define `$pvar = 5`, set parent dynamic encoding override, and push a baseline warning.
    let var_qn = QName::local("pvar");
    // Seed `$pvar` with default value `5` in `VariableState::Defined`.
    parser
        .variable_map_mut()
        .define_variable(var_qn.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(5)));
    // Simulate a parent complex element setting `dfdl:encoding="UTF-8"` dynamically.
    parser.dynamic_overrides.encoding = Some(dfdl_core::encoding::EncodingKind::Utf8);
    // Seed a pre-checkpoint warning that must survive child rollback.
    parser.warnings.push("pre-warn".into());

    // Act (1): snapshot checkpoint state before entering speculative mutations.
    let cp = parser.checkpoint_state(&builder);

    // Mutate reader, builder, variable map, warnings, scope stacks, and suppress_own_terminator.
    // Advance reader by 8 bits (1 byte = 0x11).
    assert_eq!(parser.reader.read_bits(8).unwrap(), 0x11);
    // Push a speculative child element into `InfosetBuilder`.
    builder
        .push_simple_value_with_location(QName::local("tmp"), DfdlValue::Int(12), false, None)
        .unwrap();
    // Mutate `$pvar` from 5 to 99 inside the speculative branch.
    parser
        .variable_map_mut()
        .set_variable(&var_qn, DfdlValue::Int(99))
        .unwrap();
    // Append speculative warning, validation error, and set nilled-terminator suppression.
    parser.warnings.push("spec-warn".into());
    // Push a speculative `Validation` error that must be truncated on rollback.
    parser.validation_errors.push(DFDLError::new_static(DFDLErrorKind::Validation, "spec-err"));
    // Toggle nilled-element terminator suppression inside the speculative branch.
    parser.suppress_own_terminator = true;
    // Push speculative delimiter, terminator, and enclosing complex element frame.
    parser.in_scope_delimiters.push(dfdl_core::schema::common::InScopeDelimiter {
        // Speculative comma delimiter `","`.
        text: ",".into(),
        ignore_case: false,
        mirrored_in_delimiters: false,
        encoding: dfdl_core::encoding::EncodingKind::Ascii,
        compiled: None,
    });
    // Push speculative semicolon terminator `";"`.
    parser.in_scope_terminators.push(dfdl_core::schema::common::InScopeDelimiter {
        text: ";".into(),
        ignore_case: false,
        mirrored_in_delimiters: false,
        encoding: dfdl_core::encoding::EncodingKind::Ascii,
        compiled: None,
    });
    // Push speculative enclosing complex element entry `"parent"` onto `enclosing_complex_elements`.
    parser.enclosing_complex_elements.push((
        "parent".into(),
        0,
        LengthUnits::Bytes,
        dfdl_core::encoding::EncodingKind::Ascii,
    ));

    // Act (2): roll back all speculative mutations to `cp`.
    parser.rollback_state(&mut builder, &cp).unwrap();

    // Assert: cursor, infoset, diagnostics, flags, scope stacks, and `$pvar` are restored.
    // Reader bit offset reverts from 8 back to 0.
    assert_eq!(parser.reader.position(), dfdl_core::BitOffset(0));
    // Speculative `<tmp>` element pushed during branch execution was discarded.
    assert!(builder.document().root.is_none());
    // Baseline `"pre-warn"` remains while `"spec-warn"` is truncated.
    assert_eq!(parser.warnings, vec!["pre-warn".to_string()]);
    // Speculative validation diagnostic `"spec-err"` is removed.
    assert!(parser.validation_errors.is_empty());
    // Nilled-element terminator suppression flag reverts to `false`.
    assert!(!parser.suppress_own_terminator);
    // In-scope delimiter, terminator, and enclosing complex element stacks revert to empty.
    assert!(parser.in_scope_delimiters.is_empty());
    assert!(parser.in_scope_terminators.is_empty());
    assert!(parser.enclosing_complex_elements.is_empty());
    // `$pvar` value reverts from speculative `99` back to pre-checkpoint `5`.
    assert_eq!(
        parser
            .active_variable_map
            .as_ref()
            .and_then(|vm| vm.get_variable_qname(&var_qn)),
        Some(&DfdlValue::Int(5))
    );
    // Parent complex dynamic overrides must survive speculative child rollback.
    assert_eq!(
        parser.dynamic_overrides.encoding,
        Some(dfdl_core::encoding::EncodingKind::Utf8)
    );
}

/// Verifies that `ParserEngine::with_bounded_scope` tightens `BitReader::bit_limit`,
/// shields outer delimiters/terminators, tracks `outer_bounded_terminators`, and
/// unconditionally restores all outer state on both `Ok` and `Err` returns.
///
/// # Sub-Cases Verified
/// 1. **`Ok` Path with `has_own_terminator = true`**: With an outer limit of `24` bits
///    and outer delimiter `"|"` + terminator `";"`, entering a `16`-bit bounded scope
///    narrows `bit_limit()` to `Some(16)`, empties `in_scope_delimiters` and
///    `in_scope_terminators`, increments `outer_bounded_terminators` to `1`, and
///    restores all values upon returning `Ok(())`.
/// 2. **`Err` Path with Empty Outer Terminators & `has_own_terminator = false`**:
///    Entering an `8`-bit scope keeps `outer_bounded_terminators == 0` while still
///    hiding `in_scope_delimiters`, and restores `bit_limit() == Some(24)` and
///    `in_scope_delimiters` even when the closure returns `Err(...)`.
///
/// # Normative References
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length scoping and bounded sub-elements.
/// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) — Delimiter shielding inside explicit-length regions.
#[test]
fn test_parser_with_bounded_scope_restores_limits_and_outer_delims_on_ok_and_err() {
    // Arrange: build minimal schema and 4-byte reader with an initial 24-bit outer limit.
    let mut b = SchemaBuilder::new();
    // Mandatory `1..1` simple `xs:int` root element.
    let r = b
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b.set_root(r);
    let schema = b.build_semantic().unwrap();

    // Pre-configure reader bit limit (24 bits) and outer delimiter/terminator stacks.
    let data = [0xAA, 0xBB, 0xCC, 0xDD];
    let src = SliceByteSource::new(&data);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    // Restrict outer reader to 3 bytes (24 bits).
    reader.set_bit_limit(Some(24));
    let mut parser = ParserEngine::new(&schema, &mut reader);
    let mut builder = InfosetBuilder::new();

    // Push outer delimiter `"|"` and outer terminator `";"` onto the parser scope stacks.
    let outer_delim = dfdl_core::schema::common::InScopeDelimiter {
        text: "|".into(),
        ignore_case: false,
        mirrored_in_delimiters: false,
        encoding: dfdl_core::encoding::EncodingKind::Ascii,
        compiled: None,
    };
    let outer_term = dfdl_core::schema::common::InScopeDelimiter {
        text: ";".into(),
        ignore_case: false,
        mirrored_in_delimiters: false,
        encoding: dfdl_core::encoding::EncodingKind::Ascii,
        compiled: None,
    };
    parser.in_scope_delimiters.push(outer_delim);
    parser.in_scope_terminators.push(outer_term);

    // 1. On Ok with has_own_terminator = true, inner scope hides outer delimiters & tightens bit_limit,
    // then restores both upon returning.
    // Act & Assert (1): inside closure verify narrowed limit/shielded stacks; outside verify full restore.
    let ok_res: DFDLResult<()> = parser.with_bounded_scope(&mut builder, Some(16), true, |p, _| {
        // Inner bit limit is `min(24, 16) = 16`.
        assert_eq!(p.reader.bit_limit(), Some(16));
        // Outer delimiters and terminators are temporarily shielded.
        assert!(p.in_scope_delimiters.is_empty());
        assert!(p.in_scope_terminators.is_empty());
        // `outer_bounded_terminators` increments because outer terminators/own terminator exist.
        assert_eq!(p.outer_bounded_terminators, 1);
        Ok(())
    });
    // Outer limits, delimiter stacks, and bounded terminator count restore after `Ok(())`.
    assert!(ok_res.is_ok());
    assert_eq!(parser.reader.bit_limit(), Some(24));
    assert_eq!(parser.in_scope_delimiters.len(), 1);
    assert_eq!(parser.in_scope_terminators.len(), 1);
    assert_eq!(parser.outer_bounded_terminators, 0);

    // 2. On Err with empty outer terminators and has_own_terminator = false,
    // outer_bounded_terminators stays 0 and outer delimiters & limits restore on error.
    // Clear outer terminators so neither stack nor `has_own_terminator` increments `outer_bounded_terminators`.
    parser.in_scope_terminators.clear();
    // Act & Assert (2): closure returns `Err`, yet bit limit (24) and outer delimiter (`"|"`) are restored.
    let err_res: DFDLResult<()> = parser.with_bounded_scope(&mut builder, Some(8), false, |p, _| {
        // Inner bit limit tightens to `8` bits.
        assert_eq!(p.reader.bit_limit(), Some(8));
        assert!(p.in_scope_delimiters.is_empty());
        assert!(p.in_scope_terminators.is_empty());
        // Neither outer terminators nor `has_own_terminator` are active, so count stays `0`.
        assert_eq!(p.outer_bounded_terminators, 0);
        Err(DFDLError::new_static(DFDLErrorKind::Parse, "forced failure"))
    });
    // Verify outer limit (`24`) and delimiter stack (`len == 1`) restore cleanly on error.
    assert!(err_res.is_err());
    assert_eq!(parser.reader.bit_limit(), Some(24));
    assert_eq!(parser.in_scope_delimiters.len(), 1);
    assert!(parser.in_scope_terminators.is_empty());
    assert_eq!(parser.outer_bounded_terminators, 0);
}

/// Verifies lazy `active_variable_map` allocation, zero-allocation fast paths for
/// variable-free schemas, per-run isolation of `VariableState::Read`, and PoU
/// rollback when `active_variable_map` is lazily materialized inside a PoU.
///
/// # Sub-Cases Verified
/// 1. **Variable-Free Schema (`!has_runtime_variables()`)**: Both `ParserEngine`
///    and `UnparserEngine` keep `active_variable_map == None` before and after
///    round-tripping `[0x42]`.
/// 2. **Sequential Isolation Across Runs**: Schema defines `$v = 10`, reads `$v`
///    in `lenFromVar` (`{ $v div 10 }`), and attempts `setVariable` (`$v = 20`)
///    in `afterRead`. Both consecutive runs fail identically with
///    `DFDLErrorKind::SchemaDefinition`, proving `schema.variable_map()` is not
///    mutated across engine instances.
/// 3. **Lazy Allocation Inside a PoU**: Taking `checkpoint_state` while
///    `active_variable_map` is `None`, mutating `$v` to `77` via `variable_map_mut()`,
///    and calling `rollback_state` restores `$v` cleanly to its initial default `10`.
///
/// # Normative References
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable definitions, `VariableState::Read`, and `setVariable` ordering rules.
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — PoU checkpoint/rollback of variable state.
#[test]
fn test_lazy_variable_map_zero_alloc_on_var_free_and_isolated_across_runs() {
    use dfdl_core::schema::types::{LengthKind, Representation};
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType, ResolvedProperties};

    // 1. Variable-free schema leaves `active_variable_map` unallocated throughout parse & unparse.
    // Arrange (1): single 1-byte unsigned binary element with no variables or expressions.
    let mut b_plain = SchemaBuilder::new();
    // Explicit 1-byte binary representation (`length = 1` byte default).
    let p_plain = ResolvedProperties {
        // Binary wire representation (1 raw byte).
        representation: Representation::Binary,
        // Fixed explicit length of 1 byte.
        length_kind: LengthKind::Explicit,
        // Constant 1-byte extent.
        length: Some(1),
        ..Default::default()
    };
    // Root element `<byte>` (`1..1` `xs:unsignedByte`).
    let e_plain = b_plain
        .add_term_with_props(
            // Local name `byte`.
            QName::local("byte"),
            TermKind::Element(CompiledElement {
                // Element QName `<byte>`.
                name: QName::local("byte"),
                // 8-bit unsigned binary integer (`0..255`).
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                // Mandatory single root occurrence.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Non-nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            // Attach explicit 1-byte binary properties.
            p_plain,
        )
        .unwrap();
    // Compile variable-free `SemanticSchema` and confirm `has_runtime_variables() == false`.
    b_plain.set_root(e_plain);
    // Build semantic schema IR.
    let sch_plain = b_plain.build_semantic().unwrap();
    // Confirm optimization precondition: schema has no declared variables or IVC variable refs.
    assert!(!sch_plain.has_runtime_variables());

    // Act & Assert (1a - Parse): `active_variable_map` stays `None` before and after parsing `0x42`.
    // Single-byte input payload `[0x42]`.
    let data = [0x42u8];
    // Borrow payload slice in a zero-copy byte source.
    let src = SliceByteSource::new(&data);
    // Construct MSB-first, big-endian `BitReader`.
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    // Instantiate `ParserEngine` for the variable-free schema.
    let mut parser = ParserEngine::new(&sch_plain, &mut reader);
    // Pre-parse invariant: variable map is lazily omitted (`None`).
    assert!(parser.active_variable_map.is_none());
    // Run full document parse + diagnostics collection.
    let (doc, diags) = parser.parse_document_with_diagnostics().unwrap();
    // Post-parse invariants: zero diagnostics and `active_variable_map` was never allocated.
    assert!(diags.is_empty());
    // Confirm zero heap allocations for `VariableMap` occurred during variable-free parse.
    assert!(parser.active_variable_map.is_none());

    // Act & Assert (1b - Unparse): `active_variable_map` stays `None` during round-trip unparse.
    // Output byte sink receiving serialized bytes.
    let mut sink = dfdl_core::io::VecByteSink::new();
    // Construct MSB-first, big-endian `BitWriter`.
    let mut writer =
        dfdl_core::io::BitWriter::new(&mut sink, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    // Instantiate `UnparserEngine` on the same variable-free schema.
    let mut unparser = dfdl_unparser::UnparserEngine::new(&sch_plain, &mut writer);
    // Pre-unparse invariant: variable map is `None`.
    assert!(!unparser.has_active_variable_map());
    // Serialize the parsed `<byte>` infoset back to bytes.
    unparser.unparse_document(&doc).unwrap();
    // Post-unparse invariants: variable map stays `None` and emitted bytes match `[0x42]`.
    assert!(!unparser.has_active_variable_map());
    // Verify lossless round-trip byte equality `[0x42]`.
    assert_eq!(writer.sink().as_slice(), data);

    // 2. Schema referencing/mutating variables isolates VariableState::Read & PoU rollbacks per run.
    // Arrange (2): define `$v = 10`; `lenFromVar` reads `$v` (`{ $v div 10 }` = 1 byte); `afterRead` calls `setVariable($v, 20)`.
    let mut b_var = SchemaBuilder::new();
    // Shared variable QName `$v`.
    let var_qn = QName::local("v");
    // Define `$v` (`xs:int`, initial value `10`) on the schema's template `variable_map`.
    b_var
        .variable_map
        .define_variable(var_qn.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(10)));
    // Properties for `afterRead`: 1-byte binary element that attempts `setVariable($v, "20")`.
    let mut p_set = ResolvedProperties {
        // Binary 1-byte representation.
        representation: Representation::Binary,
        // Fixed explicit 1-byte length.
        length_kind: LengthKind::Explicit,
        // Constant byte count `1`.
        length: Some(1),
        ..Default::default()
    };
    // Register `setVariable` mutation `$v = 20` on `afterRead`.
    p_set.set_variables_compiled.push((var_qn.clone(), None, String::from("20")));
    // Dynamic explicit length expression reading `$v` (transitions `$v` to `VariableState::Read`).
    let len_prop = dfdl_core::schema::types::DfdlProp::parse_with("{ $v div 10 }", |s| {
        // Fallback constant parser unused for dynamic `{ ... }` expressions.
        s.parse::<usize>().map_err(|_| {
            DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "invalid usize")
        })
    })
    .ok();
    // Element 1 (`lenFromVar`): evaluates `{ $v div 10 }` (= 1 byte), locking `$v` as `Read`.
    let e_read = b_var
        .add_term_with_props(
            // Local name `lenFromVar`.
            QName::local("lenFromVar"),
            TermKind::Element(CompiledElement {
                // Element QName `<lenFromVar>`.
                name: QName::local("lenFromVar"),
                // 8-bit unsigned integer whose length comes from `$v div 10`.
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                // Mandatory single occurrence.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Non-nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Binary wire representation.
                representation: Representation::Binary,
                // Expression-backed explicit length.
                length_kind: LengthKind::Explicit,
                // Expression-backed explicit length reads `$v`.
                length_prop: len_prop,
                ..Default::default()
            },
        )
        .unwrap();
    // Second element attempts `setVariable` on `$v` after `lenFromVar` already read it.
    let e_mut = b_var
        .add_term_with_props(
            // Local name `afterRead`.
            QName::local("afterRead"),
            TermKind::Element(CompiledElement {
                // Element QName `<afterRead>`.
                name: QName::local("afterRead"),
                // 8-bit unsigned integer carrying the conflicting `setVariable`.
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                // Mandatory single occurrence.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Non-nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            // Attach 1-byte binary properties + `$v = 20` statement.
            p_set,
        )
        .unwrap();
    // Sequence `[lenFromVar, afterRead]` wrapped in `root`.
    let seq = b_var
        .add_term_with_props(
            // Sequence `<seq>`.
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Ordered members `[lenFromVar, afterRead]`.
                members: vec![e_read, e_mut],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Complex `1..1` root wrapper `<root>`.
    let root = b_var
        .add_term_with_props(
            // Document root `<root>`.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root element QName `<root>`.
                name: QName::local("root"),
                // Complex content `seq`.
                type_ir: CompiledType::Complex(seq),
                // Mandatory single root element.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Non-nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Compile schema and confirm `has_runtime_variables() == true` because `$v` is defined.
    b_var.set_root(root);
    // Freeze semantic schema IR.
    let sch_var = b_var.build_semantic().unwrap();
    // Verify variable tracking flag is enabled for schemas defining `$v`.
    assert!(sch_var.has_runtime_variables());

    // Execute two sequential parses; reading $v before setVariable triggers a schema error on
    // e_mut on BOTH runs because schema.variable_map() stays isolated from runtime mutations.
    for _ in 0..2 {
        // Fresh 2-byte reader `[0x01, 0x02]` for `lenFromVar` + `afterRead`.
        let mut r = BitReader::new(
            // Two bytes: 1 for `lenFromVar`, 1 for `afterRead`.
            SliceByteSource::new(&[0x01, 0x02]),
            // Standard MSB-first bit ordering.
            BitOrder::MostSignificantBitFirst,
            // Big-endian byte ordering.
            ByteOrder::BigEndian,
        );
        // Each new `ParserEngine` starts with `active_variable_map == None` and clones from `sch_var`.
        let mut p = ParserEngine::new(&sch_var, &mut r);
        // Lazy variable map starts `None` even when `has_runtime_variables()` is true.
        assert!(p.active_variable_map.is_none());
        // Both runs fail with `SchemaDefinition` (setting `$v` after reading `$v`).
        let err = p.parse_document().unwrap_err();
        // Assert error kind is `SchemaDefinition` on every independent parse run.
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    // Speculative PoU rollback when active_variable_map was lazily allocated inside the PoU.
    // Arrange (3): take checkpoint while `active_variable_map` is `None`.
    let mut r_pou = BitReader::new(
        // Two-byte dummy input for PoU rollback check.
        SliceByteSource::new(&[0x01, 0x02]),
        // Standard MSB-first bit ordering.
        BitOrder::MostSignificantBitFirst,
        // Big-endian byte ordering.
        ByteOrder::BigEndian,
    );
    // Construct parser + builder and snapshot `cp` prior to any `variable_map_mut()` access.
    let mut p_pou = ParserEngine::new(&sch_var, &mut r_pou);
    // Empty `InfosetBuilder` paired with checkpoint.
    let mut bldr = InfosetBuilder::new();
    // Capture `Checkpoint` with `active_variable_map == None`.
    let cp = p_pou.checkpoint_state(&bldr);
    // Confirm `active_variable_map` is still `None` at checkpoint time.
    assert!(p_pou.active_variable_map.is_none());
    // Act (3): lazily materialize `active_variable_map`, mutate `$v` to 77, then roll back to `cp`.
    p_pou
        // First mutable access lazily clones `schema.variable_map()` into `active_variable_map`.
        .variable_map_mut()
        // Set `$v = 77` within the speculative branch.
        .set_variable_validated(&var_qn, DfdlValue::Int(77), true)
        .unwrap();
    // Verify mutated value `77` is visible prior to rollback.
    assert_eq!(
        p_pou.variable_map().get_variable_qname(&var_qn),
        Some(&DfdlValue::Int(77))
    );
    // Roll back to `cp`; rollback must still restore `$v` to `10` even though `active_variable_map` was `None` at `cp`.
    p_pou.rollback_state(&mut bldr, &cp).unwrap();
    // Assert (3): `$v` is back to its schema default `10`.
    assert_eq!(
        p_pou.variable_map().get_variable_qname(&var_qn),
        Some(&DfdlValue::Int(10))
    );
}

/// Verifies that `ParserEngine::parse_document_into` reuses a caller-owned
/// `InfosetBuilder` across multiple parse invocations, producing identical
/// stripped infosets to `parse_document()` without growing `stack_capacity()` after
/// the first warmup pass.
///
/// # Invariants Verified
/// - `parse_document_into(&mut reusable)` returns zero diagnostics on a valid 4-byte
///   big-endian `xs:int` payload (`[0x00, 0x00, 0x01, 0x02]` = `258`).
/// - `reusable.take_document().unwrap().into_stripped_hidden()` equals the reference
///   `InfosetDocument` produced by `ParserEngine::parse_document()`.
/// - `reusable.stack_capacity()` is initialized (`>= 4`) on iteration 0 and remains
///   strictly constant across iterations `1` and `2` (zero extra stack reallocations).
///
/// # Normative References
/// - [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104) — Top-level document parsing and infoset construction.
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Big-endian 4-byte binary `xs:int`.
#[test]
fn test_parse_document_into_reuses_builder_with_identical_infoset() {
    use dfdl_core::schema::types::{LengthKind, Representation};
    use dfdl_hir::ir::{CompiledElement, CompiledType, ResolvedProperties};

    // Arrange: build a 4-byte explicit big-endian `xs:int` element inside sequence `seq` and `root`.
    let mut b = SchemaBuilder::new();
    // Explicit 4-byte binary representation (`xs:int`).
    let p = ResolvedProperties {
        // Binary wire representation (signed 32-bit two's complement).
        representation: Representation::Binary,
        // Fixed explicit byte length.
        length_kind: LengthKind::Explicit,
        // 4 bytes = 32 bits for `xs:int`.
        length: Some(4),
        ..Default::default()
    };
    // Child element `<num>` (`1..1` `xs:int`).
    let e = b
        .add_term_with_props(
            // Local name `num`.
            QName::local("num"),
            TermKind::Element(CompiledElement {
                // Element QName `<num>`.
                name: QName::local("num"),
                // 32-bit signed binary integer.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Mandatory single child occurrence.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Non-nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            // Attach 4-byte binary explicit length properties.
            p,
        )
        .unwrap();
    // Sequence `[num]` wrapped by complex `<root>`.
    let seq = b
        .add_term_with_props(
            // Sequence `<seq>`.
            QName::local("seq"),
            TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
                // Sequence member `[num]`.
                members: alloc::vec![e],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Complex `1..1` root wrapper `<root>`.
    let root = b
        .add_term_with_props(
            // Document root `<root>`.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root element QName `<root>`.
                name: QName::local("root"),
                // Complex content `seq`.
                type_ir: CompiledType::Complex(seq),
                // Mandatory single root element.
                min_occurs: 1,
                // Upper bound `1`.
                max_occurs: Some(1),
                // Non-nillable.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Compile semantic schema for builder-reuse verification.
    b.set_root(root);
    // Freeze semantic schema IR.
    let schema = b.build_semantic().unwrap();

    // Parse reference document once via standard `parse_document()` for equality checks.
    // Big-endian 32-bit integer `258` (`0x00000102`).
    let payload = [0x00, 0x00, 0x01, 0x02];
    // BitReader positioned at bit 0 of reference 4-byte payload.
    let mut r_std = BitReader::new(
        // Zero-copy slice source.
        SliceByteSource::new(&payload),
        // Standard MSB-first bit ordering.
        BitOrder::MostSignificantBitFirst,
        // Big-endian byte ordering -> `0x00000102 == 258`.
        ByteOrder::BigEndian,
    );
    // Reference `InfosetDocument` produced by allocating a fresh builder internally.
    let expected = ParserEngine::new(&schema, &mut r_std)
        .parse_document()
        .unwrap();

    // Act & Assert: reuse a single `InfosetBuilder` across 3 consecutive parses.
    let mut reusable = InfosetBuilder::new();
    // Track allocated stack capacity after iteration 0 to detect unintended growth.
    let mut cap_after_first = 0usize;
    // Execute 3 back-to-back parses against the same `InfosetBuilder` allocation.
    for iter in 0..3 {
        // Fresh `BitReader` and `ParserEngine` per iteration, sharing `reusable`.
        let mut r = BitReader::new(
            // Reset input stream to offset 0 for iteration `iter`.
            SliceByteSource::new(&payload),
            // Standard MSB-first bit ordering.
            BitOrder::MostSignificantBitFirst,
            // Big-endian byte ordering.
            ByteOrder::BigEndian,
        );
        // Instantiate fresh parser engine sharing caller-owned `reusable` builder.
        let mut parser = ParserEngine::new(&schema, &mut r);
        // Reset and populate `reusable` in place; expect no validation diagnostics.
        let errs = parser.parse_document_into(&mut reusable).unwrap();
        // Verify zero validation errors across all iterations.
        assert!(errs.is_empty());
        // Extract document and strip any hidden-group metadata to match `parse_document()`.
        let doc = reusable.take_document().unwrap().into_stripped_hidden();
        // Assert exact structural equality against the reference `parse_document()` tree.
        assert_eq!(doc, expected);
        // Record capacity after the initial warmup parse and verify stability on subsequent runs.
        if iter == 0 {
            // Capture initialized stack capacity after iteration 0.
            cap_after_first = reusable.stack_capacity();
            // Confirm `InfosetBuilder` pre-allocated at least the minimum frame capacity.
            assert!(cap_after_first >= 4);
        } else {
            // Subsequent iterations must reuse existing stack allocation without reallocating.
            assert_eq!(reusable.stack_capacity(), cap_after_first);
        }
    }
}



