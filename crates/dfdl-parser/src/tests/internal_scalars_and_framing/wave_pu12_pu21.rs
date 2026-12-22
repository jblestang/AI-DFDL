//! Wave PU12 and PU21 parser regression tests for framing, encoding, and text scalars.
//!
//! This module verifies subtle interactions across two DFDL parser test waves:
//!
//! - **Wave PU12 (`test_wave_pu12_domain1_parser`, Domain 1)**:
//!   - `P0-1`: Dynamic `dfdl:encoding` expressions (`{ ../enc }`) inside a
//!     separated sequence restore the enclosing `delim_encoding` on exit.
//!   - `P0-1b`: `UTF-16BE` elements combined with dynamic `dfdl:byteOrder`
//!     (`{ 'littleEndian' }`) ignore `byteOrder` per GFD-R-P.240 §11 (pp. 79–80)
//!     and preserve sequence `delim_encoding`.
//!   - `P1-1`: `leadingSkip` and alignment execute prior to the `dfdl:bitOrder`
//!     byte-boundary check on both scalar elements and nested sequences.
//!   - `P1-2`: Dynamic `dfdl:byteOrder` (`{ ../bo }`) on a prefixed-length
//!     `xs:string` is evaluated before reading its binary `prefixLengthType`
//!     when the prefix descriptor omits an explicit `byteOrder`.
//!
//! - **Wave PU21 (`test_wave_pu21_domain4_parser`, Domain 4)**:
//!   - `P1-22`: TDML-governed `xs:int` parsing under `textNumberCheckPolicy="lax"`
//!     with scientific (`"0.E0"`) versus decimal (`"#,##0.###"`) patterns.
//!   - `P1-24`: Equal-length enforcement (`text_boolean_requires_equal_length`)
//!     for `textBooleanTrueRep` and `textBooleanFalseRep` under
//!     `lengthKind="implicit"`, `textPadKind="padChar"`, and
//!     `textTrimKind="none"`.
//!   - `P1-27`: Lax `xs:float` matching of `textStandardInfinityRep` combined
//!     with pattern affixes (`"$#,##0.0"`) and rejection of bare signs.
//!   - `P1-28`: Virtual decimal / scaling (`has_vp`) patterns (`"'.'0V0"`)
//!     permitting a literal decimal character inside a quoted affix.
//!   - `P1-30`: Static Schema Definition Errors (SDEs) for malformed
//!     `textNumberPattern` syntax and empty or `%ES;` `Inf`/`NaN` reps.
//!   - `P2-8`: Deferred runtime distinctness checks for dynamic
//!     `textStandardDecimalSeparator` and `textStandardExponentRep`
//!     expressions, including `dfdl:ignoreCase` collision detection.
//!
//! # Architecture & Test Strategy
//!
//! Rather than parsing XML schema text, each test builds a minimal typed IR
//! graph via `SchemaBuilder` (`CompiledElement`, `CompiledSequence`,
//! `ResolvedProperties`, and `PrefixLengthDescriptor`) and executes
//! `ParserEngine::parse_document` over an in-memory `BitReader` backed by
//! `SliceByteSource`. This isolates framing transitions, dynamic property
//! scoping, and text-number validation rules directly inside the parser kernel.
//!
//! # Test Matrix Summary
//!
//! ```text
//! Test Function                 | Wave  | Cases Covered
//! ------------------------------+-------+----------------------------------------------
//! test_wave_pu12_domain1_parser | PU12  | P0-1, P0-1b, P1-1 (scalar & seq), P1-2
//! test_wave_pu21_domain4_parser | PU21  | P1-22, P1-24, P1-27, P1-28, P1-30, P2-8
//! ```
//!
//! # Key DFDL Invariants Verified
//!
//! 1. **Scoped `delim_encoding` Restoration (`P0-1`, `P0-1b`)**: Entering a
//!    child element with a dynamic `dfdl:encoding` or unsignaled UTF byte-order
//!    override updates delimiter/content encoding only for that element's
//!    lifetime; on exit, `ParserEngine::delim_encoding` returns to the
//!    enclosing sequence's encoding so subsequent separators and siblings scan
//!    correctly.
//! 2. **Skip & Alignment Ordering (`P1-1`)**: Per DFDL 1.0 §12.1, `leadingSkip`
//!    and alignment advance the bitstream before `dfdl:bitOrder` byte-boundary
//!    validation fires, both when declared on a nested sequence and when
//!    declared directly on a scalar element.
//! 3. **Prefixed Length Byte-Order Inheritance (`P1-2`)**: Dynamic
//!    `dfdl:byteOrder` expressions on a `LengthKind::Prefixed` element must be
//!    evaluated before parsing its binary `prefixLengthType` when the prefix
//!    descriptor does not pin its own `byte_order`.
//! 4. **Number Pattern, Boolean Parity & Runtime Distinctness (`PU21`)**:
//!    Scientific vs. fractional lax integer acceptance, `implicit`+`padChar`+`none`
//!    boolean equal-length checks, lax infinity affixes, `has_vp` quoted
//!    affixes, static pattern/rep SDEs, and deferred dynamic separator
//!    distinctness with `ignoreCase` all follow DFDL 1.0 §13.6 and §13.10.
//!
//! # Framing & Scalar Property Mechanics Exercised
//!
//! - **Scoped Delimiter Encoding (`delim_encoding`)**: `ParserEngine` maintains
//!   `delim_encoding` for scanning sequence separators and terminators. When an
//!   element overrides encoding dynamically (`{ ../enc }`) or declares a
//!   dynamic `byteOrder` (`{ 'littleEndian' }` on `Utf16Be`), the engine scopes
//!   the override to that element's content and restores the parent sequence's
//!   `delim_encoding` before scanning the next delimiter.
//! - **Framing Order (`leadingSkip` vs. `bitOrder`)**: Entering an LSBF term
//!   at a non-byte-aligned bit offset is valid if `leadingSkip` (with
//!   `alignmentUnits="bits"`) advances the `BitReader` to a byte boundary
//!   before `bitOrder` byte-alignment validation runs.
//! - **Prefixed-Length Dynamic `byteOrder`**: For `LengthKind::Prefixed`,
//!   dynamic `dfdl:byteOrder` on the element resolves prior to reading its
//!   binary `prefixLengthType` when the descriptor leaves `byte_order: None`.
//! - **Text Number & Boolean Rules**: Covers `0.E0` vs. `#,##0.###` lax
//!   integer parsing, `Implicit` + `PadChar` + `TrimKind::None` equal-length
//!   booleans, lax infinity affixes, `has_vp` quoted decimal affixes, static
//!   pattern/`Inf`/`NaN` SDEs, and deferred runtime distinctness checks.
//!
//! # Module Scope & Imported IR Primitives
//!
//! Tests import `dfdl_sir::ir` types (`CompiledElement`,
//! `CompiledSequence`, `CompiledType`, `ResolvedProperties`,
//! `PrefixLengthDescriptor`) alongside `dfdl_hir::properties::PropertyStore`
//! and `dfdl_core::expr::parse_expr` to construct schemas programmatically. This
//! keeps each regression focused on the exact parser-engine and property-store
//! boundary under test without XML Schema parsing overhead.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:encoding`)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder`)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing, Alignment, and Bit Order)
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (Prefixed Length)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Number Representation)
//! - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (Text Number Patterns)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Text Boolean Representation)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence Separators)

// Allow concise test setup, direct unwrapping of expected IR/parse results,
// direct slice indexing into parsed infoset children, and test bit arithmetic.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::super::*;
#[allow(unused_imports)]
use alloc::boxed::Box;

/// Regression tests for Wave PU12 (Domain 1: encoding, bit/byte order, and framing).
///
/// Exercises four parser-engine invariants across dynamic encoding scoping,
/// unsignaled UTF byte-order overrides, bit-order byte-boundary ordering, and
/// prefixed-length byte-order inheritance:
///
/// 1. **`P0-1` (Dynamic encoding restoration)**: A child element whose
///    `dfdl:encoding` evaluates dynamically (`{ ../enc }` -> `IBM037`) inside a
///    comma-separated UTF-8 sequence must restore `ParserEngine::delim_encoding`
///    back to `EncodingKind::Utf8` so trailing delimiters and siblings parse in
///    UTF-8.
/// 2. **`P0-1b` (`Utf16Be` + dynamic `byteOrder` isolation)**: A child element
///    with `Utf16Be` and a dynamic `byteOrder="{ 'littleEndian' }"` ignores
///    `byteOrder` per GFD-R-P.240 §11 (pp. 79–80), decoding `[0x00, 0x41]` as
///    `"A"`, separator `[0x00, 0x2C]`, and sibling `[0x00, 0x5A]` as `"Z"`.
/// 3. **`P1-1` (`leadingSkip` before `bitOrder` byte-boundary check)**: After a
///    3-bit `MSBF` element leaves the `BitReader` unaligned at bit offset `3`,
///    either a nested `Sequence` or a scalar `Element` with
///    `bitOrder="leastSignificantBitFirst"` and `leadingSkip="5"` (in bits) must
///    apply `leadingSkip` and alignment first to reach bit offset `8` before
///    validating that `LSBF` begins on a byte boundary.
/// 4. **`P1-2` (Dynamic `byteOrder` inheritance on binary prefix)**: A
///    `LengthKind::Prefixed` `xs:string` with dynamic `byteOrder="{ ../bo }"`
///    and a binary `xs:unsignedShort` `PrefixLengthDescriptor` whose own
///    `byte_order` is `None` must evaluate `{ ../bo }` before parsing the
///    2-byte prefix length (`\x05\x00` = `5` in little-endian).
///
/// # Input Bit/Byte Layouts
///
/// ```text
/// Case  | Wire Bytes / Bits                          | Expected Infoset Values
/// ------+--------------------------------------------+-------------------------
/// P0-1  | "IBM037," (UTF-8) | C1 C2 (IBM037) | ",ok" | enc="IBM037", dy="AB", tail="ok"
/// P0-1b | 41 00 (LE) | 00 2C (BE ',') | 00 5A (BE)   | c1="A", c2="Z"
/// P1-1  | [101_00000] [0x42] (3b MSBF + 5b skip + 1B)| a=5 (u32), b=0x42 (u8)
/// P1-2  | "littleEndian," | 05 00 (LE u16) | "hello" | bo="littleEndian", s="hello"
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:encoding`)
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder`)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and Skip Framing)
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (Prefixed Length)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence Separators)
#[test]
fn test_wave_pu12_domain1_parser() {
    // Import infoset state assertions and schema-IR framing descriptors.
    use dfdl_core::infoset::ElementState;
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};
    use dfdl_sir::common::PrefixLengthDescriptor;
    use dfdl_sir::types::{AlignmentUnits, LengthKind, LengthUnits, Representation};

    // =========================================================================
    // P0-1: Dynamic encoding child in a UTF-8 comma-separated sequence
    // =========================================================================
    // Verify that switching encoding dynamically for `dy` (to EBCDIC IBM037)
    // does not leak into `ParserEngine::delim_encoding` when parsing the comma
    // separator and subsequent `tail` sibling in UTF-8.
    let mut b0 = SchemaBuilder::new();
    // First sequence child `enc`: delimited UTF-8 string supplying the encoding
    // name ("IBM037") referenced by `{ ../enc }`. Its delimiter is the
    // enclosing sequence's comma separator.
    let enc_id = b0
        .add_term_with_props(
            QName::local("enc"),
            TermKind::Element(CompiledElement {
                name: QName::local("enc"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Delimited text scalar inheriting default UTF-8 encoding.
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    // Second sequence child `dy`: 2-byte explicit-length text string whose
    // `dfdl:encoding` is dynamically evaluated from sibling `../enc`.
    // Using explicit byte length (2) isolates content decoding in EBCDIC from
    // the trailing UTF-8 comma separator that terminates `dy`'s frame.
    let dy_id = b0
        .add_term_with_props(
            QName::local("dy"),
            TermKind::Element(CompiledElement {
                name: QName::local("dy"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Dynamic `encoding_prop` resolves `{ ../enc }` via `EncodingKind::parse_name`.
            // Fixed 2-byte length ensures `dy` reads EBCDIC bytes `0xC1 0xC2` cleanly.
            ResolvedProperties {
                representation: Representation::Text,
                encoding_prop: dfdl_sir::types::DfdlProp::parse_with("{ ../enc }", |s| {
                    dfdl_core::encoding::EncodingKind::parse_name(s)
                        .map_err(dfdl_core::encoding::encoding_error_to_dfdl)
                })
                .unwrap(),
                // Explicit 2-byte frame prevents delimiter scanning inside EBCDIC.
                length_kind: LengthKind::Explicit,
                length_prop: Some(dfdl_sir::types::DfdlProp::Constant(2)),
                length: Some(2),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        )
        .unwrap();
    // Third sequence child `tail`: delimited UTF-8 string parsed after `dy`
    // exits scope; relies on `delim_encoding` having been restored to UTF-8.
    // Reads up to EOF since it is the final member of `seq0`.
    let tail_id = b0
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
            // Delimited text scalar relying on outer UTF-8 `delim_encoding`.
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    // Enclosing comma-separated sequence over `[enc, dy, tail]`.
    // Default infix separator position places `,` between consecutive members.
    let seq0 = b0
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![enc_id, dy_id, tail_id],
            }),
            // Constant UTF-8 comma separator shared across all sequence gaps.
            ResolvedProperties {
                separator_prop: Some(dfdl_sir::types::DfdlProp::Constant(",".into())),
                ..Default::default()
            },
        )
        .unwrap();
    // Complex root element wrapping `seq0`.
    // `CompiledType::Complex(seq0)` binds the sequence as `root`'s model group.
    let root0 = b0
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq0),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Register `root0` and lower the IR into a compiled semantic schema.
    // `build_semantic` resolves framing tables and delimiter state machines.
    b0.set_root(root0);
    let sch0 = b0.build_semantic().unwrap();
    // Wire input: "IBM037," in UTF-8, followed by EBCDIC "AB" (0xC1, 0xC2),
    // followed by UTF-8 ",ok".
    let input0 = b"IBM037,\xC1\xC2,ok";
    // Start reader at bit 0 in MSBF / BigEndian mode.
    // `SliceByteSource` wraps the mixed UTF-8 / IBM037 byte slice in memory.
    let mut r0 = BitReader::new(
        SliceByteSource::new(input0),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Instantiate the parser engine with default UTF-8 `delim_encoding` and
    // run full-document parsing.
    let mut p0 = ParserEngine::new(&sch0, &mut r0);
    let doc0 = p0.parse_document().unwrap();
    // Post-parse invariant: `delim_encoding` must be restored to UTF-8.
    // If `dy`'s dynamic `IBM037` leaked, `tail` or post-parse checks would fail.
    assert_eq!(
        p0.delim_scope.encoding,
        dfdl_core::encoding::EncodingKind::Utf8
    );
    let root_el = doc0.root.as_ref().unwrap();
    // All three sequence children (`enc`, `dy`, `tail`) must be materialized.
    assert_eq!(root_el.children.len(), 3);
    // `dy` (child index 1) decoded EBCDIC bytes 0xC1 0xC2 as "AB".
    match &root_el.children[1] {
        InfosetNode::Element(e) => {
            assert_eq!(e.state, ElementState::Value(DfdlValue::String("AB".into())))
        }
    }
    // `tail` (child index 2) decoded UTF-8 bytes "ok" after the UTF-8 comma separator.
    match &root_el.children[2] {
        InfosetNode::Element(e) => {
            assert_eq!(e.state, ElementState::Value(DfdlValue::String("ok".into())))
        }
    }

    // =========================================================================
    // P0-1b: DFDL §11 — byteOrder MUST NOT change text encoding endianness;
    //        dynamic encoding="{ 'UTF-16LE' }" still must not leak delim_encoding.
    // =========================================================================
    // (a) Per GFD-R-P.240 §11 (pp. 79–80), `encoding="UTF-16"` stays UTF-16BE
    //     even when `dfdl:byteOrder` is `{ 'littleEndian' }`.
    let mut b0u = SchemaBuilder::new();
    let u_child_props = ResolvedProperties {
        representation: Representation::Text,
        encoding: dfdl_core::encoding::EncodingKind::Utf16Be,
        byte_order: ByteOrder::LittleEndian,
        byte_order_prop: dfdl_sir::types::DfdlProp::parse_with(
            "{ 'littleEndian' }",
            dfdl_core::expr::properties::parse_byte_order,
        )
        .unwrap(),
        length_kind: LengthKind::Explicit,
        length_prop: Some(dfdl_sir::types::DfdlProp::Constant(2)),
        length: Some(2),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    let u_child = b0u
        .add_term_with_props(
            QName::local("c1"),
            TermKind::Element(CompiledElement {
                name: QName::local("c1"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            u_child_props,
        )
        .unwrap();
    let u_tail = b0u
        .add_term_with_props(
            QName::local("c2"),
            TermKind::Element(CompiledElement {
                name: QName::local("c2"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: dfdl_core::encoding::EncodingKind::Utf16Be,
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    let u_seq = b0u
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![u_child, u_tail],
            }),
            ResolvedProperties {
                encoding: dfdl_core::encoding::EncodingKind::Utf16Be,
                separator_prop: Some(dfdl_sir::types::DfdlProp::Constant(",".into())),
                ..Default::default()
            },
        )
        .unwrap();
    let u_root = b0u
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(u_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                encoding: dfdl_core::encoding::EncodingKind::Utf16Be,
                ..Default::default()
            },
        )
        .unwrap();
    b0u.set_root(u_root);
    let sch0u = b0u.build_semantic().unwrap();
    // [0x00, 0x41] = 'A' in UTF-16BE (byteOrder ignored for text), separator ',', [0x00, 0x5A] = 'Z'.
    let input0u = [0x00, 0x41, 0x00, 0x2C, 0x00, 0x5A];
    let mut r0u = BitReader::new(
        SliceByteSource::new(&input0u),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc0u = ParserEngine::new(&sch0u, &mut r0u)
        .parse_document()
        .unwrap();
    match &doc0u.root.as_ref().unwrap().children[0] {
        InfosetNode::Element(e) => {
            assert_eq!(e.state, ElementState::Value(DfdlValue::String("A".into())))
        }
    }
    match &doc0u.root.as_ref().unwrap().children[1] {
        InfosetNode::Element(e) => {
            assert_eq!(e.state, ElementState::Value(DfdlValue::String("Z".into())))
        }
    }

    // (b) Dynamic `encoding="{ 'UTF-16LE' }"` overrides `c1` without leaking to `c2`.
    let mut b0d = SchemaBuilder::new();
    let d_child_props = ResolvedProperties {
        representation: Representation::Text,
        encoding: dfdl_core::encoding::EncodingKind::Utf8,
        encoding_prop: dfdl_sir::types::DfdlProp::parse_with("{ 'UTF-16LE' }", |s| {
            dfdl_core::encoding::EncodingKind::parse_name(s)
                .map_err(dfdl_core::encoding::encoding_error_to_dfdl)
        })
        .unwrap(),
        length_kind: LengthKind::Explicit,
        length_prop: Some(dfdl_sir::types::DfdlProp::Constant(2)),
        length: Some(2),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    let d_child = b0d
        .add_term_with_props(
            QName::local("c1"),
            TermKind::Element(CompiledElement {
                name: QName::local("c1"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            d_child_props,
        )
        .unwrap();
    let d_tail = b0d
        .add_term_with_props(
            QName::local("c2"),
            TermKind::Element(CompiledElement {
                name: QName::local("c2"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: dfdl_core::encoding::EncodingKind::Utf16Be,
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    let d_seq = b0d
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![d_child, d_tail],
            }),
            ResolvedProperties {
                encoding: dfdl_core::encoding::EncodingKind::Utf16Be,
                separator_prop: Some(dfdl_sir::types::DfdlProp::Constant(",".into())),
                ..Default::default()
            },
        )
        .unwrap();
    let d_root = b0d
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(d_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                encoding: dfdl_core::encoding::EncodingKind::Utf16Be,
                ..Default::default()
            },
        )
        .unwrap();
    b0d.set_root(d_root);
    let sch0d = b0d.build_semantic().unwrap();
    let input0d = [0x41, 0x00, 0x00, 0x2C, 0x00, 0x5A];
    let mut r0d = BitReader::new(
        SliceByteSource::new(&input0d),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc0d = ParserEngine::new(&sch0d, &mut r0d)
        .parse_document()
        .unwrap();
    match &doc0d.root.as_ref().unwrap().children[0] {
        InfosetNode::Element(e) => {
            assert_eq!(e.state, ElementState::Value(DfdlValue::String("A".into())))
        }
    }
    match &doc0d.root.as_ref().unwrap().children[1] {
        InfosetNode::Element(e) => {
            assert_eq!(e.state, ElementState::Value(DfdlValue::String("Z".into())))
        }
    }

    // =========================================================================
    // P1-1: leadingSkip + alignment precedes bitOrder byte-boundary validation
    // =========================================================================
    // Per DFDL 1.0 §12.1, `leadingSkip` and alignment advance the bitstream
    // position before a term's `bitOrder` byte-boundary rule is checked. Both
    // forms are tested:
    // - `use_nested_seq = true`: `leadingSkip=5` & `LSBF` on a nested sequence
    // - `use_nested_seq = false`: `leadingSkip=5` & `LSBF` directly on scalar `b`
    for use_nested_seq in [false, true] {
        // Fresh schema builder for each variant (nested sequence vs. scalar).
        let mut b1 = SchemaBuilder::new();
        // Member 1 (`a`): 3-bit MSBF unsigned int consuming bits `[0..3)` and
        // leaving the reader unaligned at bit offset 3 inside byte 0.
        let a_id = b1
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Explicit 3-bit length in MSBF bit order.
                // Advances reader bit position from 0 to 3 (unaligned).
                ResolvedProperties {
                    representation: Representation::Binary,
                    bit_order: BitOrder::MostSignificantBitFirst,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(dfdl_sir::types::DfdlProp::Constant(3)),
                    length: Some(3),
                    length_units: LengthUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        let second_member = if use_nested_seq {
            // Nested-sequence branch: leaf `b` inherits byte-aligned position
            // after `lsbf_seq` applies `leadingSkip = 5` bits from offset 3.
            let b_leaf = b1
                .add_term_with_props(
                    QName::local("b"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    // 8-bit LSBF unsigned byte, little-endian.
                    // Starts byte-aligned at bit offset 8 after `lsbf_seq`'s skip.
                    ResolvedProperties {
                        representation: Representation::Binary,
                        bit_order: BitOrder::LeastSignificantBitFirst,
                        byte_order: ByteOrder::LittleEndian,
                        length_kind: LengthKind::Explicit,
                        length_prop: Some(dfdl_sir::types::DfdlProp::Constant(8)),
                        length: Some(8),
                        length_units: LengthUnits::Bits,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Nested sequence carries `bitOrder=LSBF` and `leadingSkip=5` bits.
            // Without skip-before-bitOrder ordering, entering `lsbf_seq` at bit
            // offset 3 would fail the LSBF byte-boundary check.
            b1.add_term_with_props(
                QName::local("lsbf_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![b_leaf],
                }),
                // `alignment_units = Bits` ensures `leading_skip = 5` advances 5 bits.
                // Bit offset transitions from 3 -> 8 (byte-aligned) before LSBF check.
                ResolvedProperties {
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    leading_skip: 5,
                    alignment_units: AlignmentUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap()
        } else {
            // Direct-scalar branch: element `b` itself carries `bitOrder=LSBF`
            // and `leadingSkip=5` bits, advancing `[3..8)` before LSBF check.
            b1.add_term_with_props(
                QName::local("b"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Scalar carries its own 5-bit `leading_skip` and 8-bit `length`.
                ResolvedProperties {
                    representation: Representation::Binary,
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    leading_skip: 5,
                    alignment_units: AlignmentUnits::Bits,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(dfdl_sir::types::DfdlProp::Constant(8)),
                    length: Some(8),
                    length_units: LengthUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        // Top-level sequence pairing 3-bit `a` with `second_member`.
        // Covers both lowering paths: sequence-level skip (`use_nested_seq=true`)
        // and scalar-level skip (`use_nested_seq=false`).
        let top_seq = b1
            .add_term(
                QName::local("top"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![a_id, second_member],
                }),
            )
            .unwrap();
        // Complex root element wrapping `top_seq`.
        // `CompiledType::Complex(top_seq)` attaches the 2-member sequence.
        let r1 = b1
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(top_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile semantic schema and parse the 2-byte bitstream.
        b1.set_root(r1);
        let sch1 = b1.build_semantic().unwrap();
        // Byte 0 = `0b101_00000`: top 3 MSBF bits `101` (= 5) for `a`, followed
        // by 5 skipped bits `00000`. Byte 1 = `0x42`: 8-bit LSBF unsigned byte `b`.
        // Because `b` is 8 bits and byte-aligned at bit offset 8, `0x42` reads
        // identically as `0x42` in LittleEndian LSBF.
        let mut br1 = BitReader::new(
            SliceByteSource::new(&[0b101_00000, 0x42]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Execute parse and extract root sequence children.
        let doc1 = ParserEngine::new(&sch1, &mut br1).parse_document().unwrap();
        let children = &doc1.root.as_ref().unwrap().children;
        // Verify `a == 5` and `b == 0x42` under both sequence and scalar skip.
        match &children[0] {
            InfosetNode::Element(e) => {
                assert_eq!(e.state, ElementState::Value(DfdlValue::UnsignedInt(5)))
            }
        }
        match &children[1] {
            InfosetNode::Element(e) => {
                assert_eq!(e.state, ElementState::Value(DfdlValue::UnsignedByte(0x42)))
            }
        }
    }

    // =========================================================================
    // P1-2: Dynamic byteOrder evaluates for prefixed string's binary prefix
    // =========================================================================
    // Verify that when a `LengthKind::Prefixed` element has a dynamic
    // `byteOrder` expression (`{ ../bo }`) and a `PrefixLengthDescriptor` whose
    // own `byte_order` is `None`, the dynamic `byteOrder` is resolved first and
    // inherited when reading the 2-byte binary `xs:unsignedShort` length prefix.
    let mut b2 = SchemaBuilder::new();
    // First child `bo`: delimited text string yielding `"littleEndian"`.
    // Terminated by the enclosing sequence's comma separator.
    let bo_id = b2
        .add_term_with_props(
            QName::local("bo"),
            TermKind::Element(CompiledElement {
                name: QName::local("bo"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Delimited text string supplying the runtime `byteOrder` name.
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    // Second child `s`: prefixed `xs:string` with dynamic `byteOrder="{ ../bo }"`
    // and an `xs:unsignedShort` binary prefix (`byte_order: None` -> inherited).
    // Even though `s` itself has `Representation::Text`, its binary prefix
    // relies on `s`'s resolved dynamic `byteOrder` to decode `\x05\x00` as 5.
    let pfx_str_id = b2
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
            // `byte_order_prop` evaluates `{ ../bo }` via `parse_byte_order`;
            // `prefix_length_type` leaves `byte_order: None` so it inherits.
            ResolvedProperties {
                representation: Representation::Text,
                byte_order_prop: dfdl_sir::types::DfdlProp::parse_with(
                    "{ ../bo }",
                    dfdl_core::expr::properties::parse_byte_order,
                )
                .unwrap(),
                // Prefix-framed string length in bytes.
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Bytes,
                // Binary 2-byte `xs:unsignedShort` prefix; `byte_order: None`
                // delegates byte-order selection to the owning element `s`.
                prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                    name: "xs:unsignedShort".into(),
                    representation: Representation::Binary,
                    length: Some(2),
                    length_units: LengthUnits::Bytes,
                    byte_order: None,
                    ..Default::default()
                })),
                ..Default::default()
            },
        )
        .unwrap();
    // Comma-separated sequence `[bo, s]`.
    // The comma delimiter separates the dynamic `byteOrder` label from `s`'s
    // binary length prefix.
    let seq2 = b2
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![bo_id, pfx_str_id],
            }),
            ResolvedProperties {
                separator_prop: Some(dfdl_sir::types::DfdlProp::Constant(",".into())),
                ..Default::default()
            },
        )
        .unwrap();
    // Complex root element wrapping `seq2`, then compile semantic IR.
    // `build_semantic` lowers `pfx_str_id` with its dynamic `byteOrder` expression.
    let r2 = b2
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq2),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b2.set_root(r2);
    let sch2 = b2.build_semantic().unwrap();
    // Input: "littleEndian," followed by LE u16 length `\x05\x00` (5) and "hello".
    // (Under BigEndian, `\x05\x00` would decode as 1280 and fail with EOF.)
    // Note that the `BitReader` itself starts in `BigEndian`, confirming that
    // the dynamic `{ ../bo }` expression actively overrides reader byte order.
    let mut br2 = BitReader::new(
        SliceByteSource::new(b"littleEndian,\x05\x00hello"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc2 = ParserEngine::new(&sch2, &mut br2).parse_document().unwrap();
    // Confirm `s` (child index 1) parsed all 5 bytes as `"hello"`.
    match &doc2.root.as_ref().unwrap().children[1] {
        InfosetNode::Element(e) => assert_eq!(
            e.state,
            ElementState::Value(DfdlValue::String("hello".into()))
        ),
    }
}

/// Regression tests for Wave PU21 (Domain 4: text number patterns, booleans, SDEs, and dynamic distinctness).
///
/// Exercises six Domain 4 text-scalar and property-validation rules:
///
/// 1. **`P1-22` (Lax `xs:int` scientific vs. fractional patterns)**: With
///    `textNumberCheckPolicy="lax"`, `"0.E0"` accepts `"1.0E1"` (`10`), while
///    `"#,##0.###"` rejects `"2.0"` because a non-zero fractional digit cannot
///    be converted losslessly into an integer without scaling.
/// 2. **`P1-24` (Text boolean equal-length rule)**: `text_boolean_requires_equal_length`
///    returns `true` when `lengthKind="implicit"`, `textPadKind="padChar"`, and
///    `textTrimKind="none"`. Under that combination, unequal lengths between
///    `textBooleanTrueRep` (`"true"`) and `textBooleanFalseRep` (`"no"`) raise
///    `DFDLErrorKind::SchemaDefinition`.
/// 3. **`P1-27` (Lax `xs:float` infinity with pattern affixes)**: Under
///    `textNumberCheckPolicy="lax"` and `textNumberPattern="$#,##0.0"`,
///    `textStandardInfinityRep="INF"` accepts `"$INF"` (`+Inf`) and `"-$INF"`
///    (`-Inf`) with pattern affixes applied, while rejecting bare `"+INF"`.
/// 4. **`P1-28` (`has_vp` quoted decimal inside affix)**: When a pattern uses
///    virtual decimal point `V` (`"'.'0V0"`), `has_vp` is `true` and permits a
///    literal `.` inside the quoted prefix affix, parsing `".12"` as
///    `xs:decimal("1.2")`.
/// 5. **`P1-30` (Static pattern and `Inf`/`NaN` SDEs)**: Malformed patterns
///    (`"'abc0"`, `"¤0"`, `"0* 0"`, `"* 0V0"`, `"* 0P"`) and empty or `"%ES;"`
///    `textStandardNaNRep` / `textStandardInfinityRep` values fail static
///    property resolution with `DFDLErrorKind::SchemaDefinition`.
/// 6. **`P2-8` (Dynamic separator distinctness & `ignoreCase`)**: Static
///    resolution skips distinctness checks when a separator or exponent rep is
///    a DFDL expression; runtime parsing evaluates the expression and rejects
///    collisions against `textStandardGroupingSeparator` (or against
///    `textStandardDecimalSeparator` when `ignoreCase="yes"`).
///
/// # Validation & Edge-Case Matrix
///
/// ```text
/// Case  | Key Properties / Pattern             | Input    | Expected Result
/// ------+--------------------------------------+----------+----------------------------
/// P1-22 | xs:int, lax, "0.E0" vs "#,##0.###"   | 1.0E1    | Ok(Int(10))
///       |                                      | 2.0      | Err (non-int fractional)
/// P1-24 | xs:boolean, implicit+padChar+none    | "true"   | Err(SchemaDefinition)
/// P1-27 | xs:float, lax, "$#,##0.0", inf="INF" | "$INF"   | Ok(Float(+Inf))
///       |                                      | "-$INF"  | Ok(Float(-Inf))
///       |                                      | "+INF"   | Err (missing '$' affix)
/// P1-28 | xs:decimal, strict, "'.'0V0"         | ".12"    | Ok(Decimal("1.2"))
/// P1-30 | malformed patterns / empty or %ES;   | (static) | Err(SchemaDefinition)
/// P2-8  | dyn dec/exp sep + ignoreCase="yes"   | ",|12"   | Err(SchemaDefinition)
///       |                                      | "1D2d1"  | SDE (ic=true) / 12 (ic=false)
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Number Representation & Separator Distinctness)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (Text Number Patterns: `V`, `P`, Pad, and Affixes)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Text Boolean Representation)
#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu21_domain4_parser() {
    // Import encoding, XPath expression parser, property store, boolean helper,
    // infoset types, and IR framing/padding enums.
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::expr::parse_expr;
    use dfdl_core::infoset::{DfdlSimpleType, DfdlValue, ElementState};
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType, ResolvedProperties};
    use dfdl_hir::properties::PropertyStore;
    use dfdl_hir::text_boolean_requires_equal_length;
    use dfdl_sir::types::{DfdlProp, LengthKind, Representation, TextPadKind, TextTrimKind};

    // =========================================================================
    // P1-22: Lax xs:int with "0.E0" vs "#,##0.###"
    // =========================================================================
    // Scientific-notation pattern "0.E0" scales "1.0E1" to integer 10, whereas
    // non-exponential "#,##0.###" must reject "2.0" even under lax checking
    // (Wait: non-zero fractional digit '.0' vs integer target; TDML parity
    // verifies "2.0" fails for xs:int under "#,##0.###").
    {
        // Case 1: `xs:int` with `textNumberPattern="0.E0"` and lax policy.
        // Configure text number properties through `PropertyStore` to also
        // exercise static pattern compilation and validation.
        let mut store = PropertyStore::new();
        // Delimited text representation with `.` decimal point and `0.E0` pattern.
        store.set_property("representation", "text").unwrap();
        store.set_property("lengthKind", "delimited").unwrap();
        store
            .set_property("textStandardDecimalSeparator", ".")
            .unwrap();
        store.set_property("textNumberPattern", "0.E0").unwrap();
        store.set_property("textNumberCheckPolicy", "lax").unwrap();
        // Resolve static properties (validates pattern syntax and separators).
        let props = store.to_resolved_properties(None).unwrap();
        // Build single-element `xs:int` schema and compile semantic IR.
        // Uses `DfdlSimpleType::Int` to exercise integer conversion after scaling.
        let mut b = SchemaBuilder::new();
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        // Parse `"1.0E1"` in MSBF / BigEndian UTF-8 text mode.
        // `1.0E1` scales to `10`, an exact `xs:int` value, so lax mode accepts it.
        let mut rd = BitReader::new(
            SliceByteSource::new(b"1.0E1"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // "1.0E1" evaluates to integer 10.
        assert_eq!(
            doc.root.unwrap().state,
            ElementState::Value(DfdlValue::Int(10))
        );

        // Case 2: `xs:int` with `textNumberPattern="#,##0.###"` and lax policy.
        // Even with optional fractional digits (`###`), `"2.0"` is rejected
        // for `xs:int` when the pattern has no exponent scaling.
        let mut store2 = PropertyStore::new();
        // Both decimal (`.`) and grouping (`,`) separators are distinct.
        store2.set_property("representation", "text").unwrap();
        store2.set_property("lengthKind", "delimited").unwrap();
        store2
            .set_property("textStandardDecimalSeparator", ".")
            .unwrap();
        store2
            .set_property("textStandardGroupingSeparator", ",")
            .unwrap();
        store2
            .set_property("textNumberPattern", "#,##0.###")
            .unwrap();
        store2.set_property("textNumberCheckPolicy", "lax").unwrap();
        // Resolve static properties; pattern is valid statically, rejected at parse.
        let props2 = store2.to_resolved_properties(None).unwrap();
        // Build second single-element `xs:int` schema with `props2`.
        // Also targets `DfdlSimpleType::Int`, but without exponent scaling in pattern.
        let mut b2 = SchemaBuilder::new();
        let r2 = b2
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props2,
            )
            .unwrap();
        b2.set_root(r2);
        let sch2 = b2.build_semantic().unwrap();
        // Feed `"2.0"` to verify parse failure.
        // Without an exponent (`E`), `xs:int` under `#,##0.###` rejects decimal
        // point inputs per TDML parity even when `textNumberCheckPolicy="lax"`.
        let mut rd2 = BitReader::new(
            SliceByteSource::new(b"2.0"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Fractional syntax "2.0" must be rejected for `xs:int` under "#,##0.###".
        assert!(ParserEngine::new(&sch2, &mut rd2).parse_document().is_err());
    }

    // =========================================================================
    // P1-24: text_boolean_requires_equal_length under Implicit + PadChar + TrimKind::None
    // =========================================================================
    // Verify both the direct helper predicate and full parser SDE enforcement
    // when `textBooleanTrueRep` and `textBooleanFalseRep` differ in length.
    {
        // Direct predicate check: Implicit + PadChar + TrimKind::None => true.
        // When padding is active and trimming is disabled, implicit-length
        // boolean fields have no fixed boundary unless both reps share length.
        let p_req = ResolvedProperties {
            length_kind: LengthKind::Implicit,
            text_pad_kind: TextPadKind::PadChar,
            text_trim_kind: TextTrimKind::None,
            ..Default::default()
        };
        assert!(text_boolean_requires_equal_length(&p_req));
        // With trimming enabled (`TrimKind::PadChar`), equal length is not required
        // because pad characters can be stripped prior to token comparison.
        let p_trim = ResolvedProperties {
            length_kind: LengthKind::Implicit,
            text_pad_kind: TextPadKind::PadChar,
            text_trim_kind: TextTrimKind::PadChar,
            ..Default::default()
        };
        assert!(!text_boolean_requires_equal_length(&p_trim));

        // Build an `xs:boolean` schema violating the equal-length requirement:
        // `textBooleanTrueRep="true"` (4 chars) vs `textBooleanFalseRep="no"` (2 chars).
        // Under `lengthKind="implicit"` with padding enabled and trimming disabled,
        // DFDL 1.0 §13.10 requires true/false representations to have identical
        // character lengths because pad characters cannot be trimmed away.
        let mut store = PropertyStore::new();
        // Set implicit length, padChar padding, and `none` trimming.
        store.set_property("representation", "text").unwrap();
        store.set_property("lengthKind", "implicit").unwrap();
        store.set_property("textPadKind", "padChar").unwrap();
        store.set_property("textTrimKind", "none").unwrap();
        // Intentional length mismatch: 4 chars (`"true"`) vs 2 chars (`"no"`).
        store.set_property("textBooleanTrueRep", "true").unwrap();
        store.set_property("textBooleanFalseRep", "no").unwrap();
        let props = store.to_resolved_properties(None).unwrap();
        // Build single-element `xs:boolean` schema and compile semantic IR.
        let mut b = SchemaBuilder::new();
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        // Supply valid `"true"` input; parser must still fail with SDE due to
        // unequal true/false representation lengths.
        // Even though `"true"` matches `textBooleanTrueRep`, schema-level
        // equal-length enforcement rejects the configuration as an SDE.
        let mut rd = BitReader::new(
            SliceByteSource::new(b"true"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(&sch, &mut rd)
            .parse_document()
            .unwrap_err();
        // Parsing must fail with a SchemaDefinition error before/during boolean match.
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    // =========================================================================
    // P1-27: Lax float matches textStandardInfinityRep with pattern affixes
    // =========================================================================
    // Under `textNumberPattern="$#,##0.0"` and `textNumberCheckPolicy="lax"`,
    // the currency prefix `$` applies to `INF` (`"$INF"` and `"-$INF"`), while
    // a bare `"+INF"` without the pattern's prefix affix must fail.
    {
        // Configure delimited `xs:float` with `$` currency prefix pattern and
        // `INF` infinity token under `lax` checking.
        let mut store = PropertyStore::new();
        // `$#,##0.0` introduces a mandatory `$` prefix affix on both numeric
        // and infinity tokens under DFDL text number parsing.
        store.set_property("representation", "text").unwrap();
        store.set_property("lengthKind", "delimited").unwrap();
        store
            .set_property("textStandardDecimalSeparator", ".")
            .unwrap();
        store
            .set_property("textStandardGroupingSeparator", ",")
            .unwrap();
        store.set_property("textNumberPattern", "$#,##0.0").unwrap();
        store.set_property("textNumberCheckPolicy", "lax").unwrap();
        store
            .set_property("textStandardInfinityRep", "INF")
            .unwrap();
        let props = store.to_resolved_properties(None).unwrap();
        // Build `xs:float` root element and compile semantic schema.
        // `DfdlSimpleType::Float` maps recognized infinity tokens to IEEE-754 `f32`.
        let mut b = SchemaBuilder::new();
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Float),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        // Positive infinity with required `$` pattern prefix: "$INF" -> +Infinity.
        // In lax mode, special tokens like `INF` still require the pattern's
        // surrounding prefix/suffix affixes when present in the positive subpattern.
        let mut rd = BitReader::new(
            SliceByteSource::new(b"$INF"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(
            doc.root.unwrap().state,
            ElementState::Value(DfdlValue::Float(f32::INFINITY))
        );

        // Negative infinity with minus sign and `$` prefix: "-$INF" -> -Infinity.
        // Default negative subpattern prepends `-` before the `$` prefix affix.
        let mut rd_neg = BitReader::new(
            SliceByteSource::new(b"-$INF"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_neg = ParserEngine::new(&sch, &mut rd_neg)
            .parse_document()
            .unwrap();
        assert_eq!(
            doc_neg.root.unwrap().state,
            ElementState::Value(DfdlValue::Float(f32::NEG_INFINITY))
        );

        // Bare "+INF" omits the mandatory `$` affix and must fail to parse.
        // Even in lax mode, an explicit `+` without `$` cannot match `$#,##0.0`.
        let mut rd_bare = BitReader::new(
            SliceByteSource::new(b"+INF"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&sch, &mut rd_bare)
            .parse_document()
            .is_err());
    }

    // =========================================================================
    // P1-28: has_vp permits decimal separator inside quoted pattern affix
    // =========================================================================
    // In `textNumberPattern="'.'0V0"`, the pattern body uses virtual decimal `V`
    // (`has_vp = true`) rather than `.`, so the quoted `'.'` prefix affix is
    // legal and stripped while `0V0` scales `"12"` to decimal `"1.2"`.
    {
        // Configure strict `xs:decimal` element with quoted-dot prefix + `0V0`.
        let mut store = PropertyStore::new();
        // `'.'0V0` quotes `.` as a literal prefix while `V` denotes the virtual
        // decimal point between the integer digit and single fractional digit.
        store.set_property("representation", "text").unwrap();
        store.set_property("lengthKind", "delimited").unwrap();
        store.set_property("textNumberPattern", "'.'0V0").unwrap();
        store
            .set_property("textNumberCheckPolicy", "strict")
            .unwrap();
        let props = store.to_resolved_properties(None).unwrap();
        // Build `xs:decimal` root element and compile semantic schema.
        // `DfdlSimpleType::Decimal` preserves exact fractional scale from `0V0`.
        let mut b = SchemaBuilder::new();
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Decimal),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        // Parse `".12"` where `.` is the literal prefix and `12` is `0V0`.
        // Under `has_vp`, literal decimal separators in the affix do not collide
        // with the virtual decimal point `V` in the pattern body.
        let mut rd = BitReader::new(
            SliceByteSource::new(b".12"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Leading '.' matched the quoted prefix affix; `0V0` placed the decimal
        // point between '1' and '2', yielding "1.2".
        assert_eq!(
            doc.root.unwrap().state,
            ElementState::Value(DfdlValue::Decimal("1.2".into()))
        );
    }

    // =========================================================================
    // P1-30: Static SDEs for malformed patterns and empty/ES Inf/NaN reps
    // =========================================================================
    // These checks operate purely at `PropertyStore::to_resolved_properties`
    // time because DFDL requires invalid number patterns and empty special
    // value representations to fail statically before any data is parsed.
    // Each invalid `textNumberPattern` violates DFDL 1.0 §13.6.1 syntax rules:
    // - "'abc0": unterminated single quote literal
    // - "¤0": unquoted currency symbol
    // - "0* 0": pad specifier `* ` placed inside digits rather than at affix edge
    // - "* 0V0": pad specifier `* ` combined with virtual decimal point `V`
    // - "* 0P": pad specifier `* ` combined with scaling `P`
    for bad_pat in ["'abc0", "¤0", "0* 0", "* 0V0", "* 0P"] {
        // Resolve each pattern in isolation and assert static SDE rejection.
        let mut s = PropertyStore::new();
        s.set_property("textNumberPattern", bad_pat).unwrap();
        // `to_resolved_properties` compiles `textNumberPattern` and returns SDE.
        let err = s.to_resolved_properties(None).unwrap_err();
        assert_eq!(
            err.kind,
            DFDLErrorKind::SchemaDefinition,
            "pattern '{}' must fail with SDE",
            bad_pat
        );
    }
    // DFDL 1.0 §13.6 prohibits empty string or `%ES;` for Inf and NaN reps.
    for prop_name in ["textStandardNaNRep", "textStandardInfinityRep"] {
        for bad_val in ["", "%ES;"] {
            // Both empty string and `%ES;` (empty-string entity) must trigger SDE.
            let mut s = PropertyStore::new();
            s.set_property(prop_name, bad_val).unwrap();
            // Static validation catches empty or `%ES;` special-value reps.
            let err = s.to_resolved_properties(None).unwrap_err();
            assert_eq!(
                err.kind,
                DFDLErrorKind::SchemaDefinition,
                "{}='{}' must fail with SDE",
                prop_name,
                bad_val
            );
        }
    }

    // =========================================================================
    // P2-8: Static deferral and runtime distinctness checks (+ ignoreCase)
    // =========================================================================
    // When `textStandardDecimalSeparator` or `textStandardExponentRep` is a
    // dynamic expression, static resolution cannot compare separator values and
    // must succeed; runtime parsing then enforces distinctness against the
    // resolved value and honors `dfdl:ignoreCase`.
    {
        // Part A: Static property resolution allows dynamic decimal separator `{ ../sep }`
        // alongside constant grouping separator `,`.
        // Static validation defers the distinctness check until runtime because
        // `{ ../sep }` cannot be evaluated at schema-compile time.
        let mut dyn_store = PropertyStore::new();
        dyn_store
            .set_property("textStandardDecimalSeparator", "{ ../sep }")
            .unwrap();
        dyn_store
            .set_property("textStandardGroupingSeparator", ",")
            .unwrap();
        // Expect `Ok` because runtime expression values are unknown statically.
        assert!(dyn_store.to_resolved_properties(None).is_ok());

        // Part B: Runtime collision — `sep` parses as `","`, which matches
        // `n`'s constant grouping separator `","` and must raise an SDE.
        let mut b = SchemaBuilder::new();
        // Element `sep`: `|`-terminated string providing the decimal separator.
        // Uses an explicit `|` terminator rather than a sequence separator so
        // `n`'s input starts immediately after `|`.
        let sep_el = b
            .add_term_with_props(
                QName::local("sep"),
                TermKind::Element(CompiledElement {
                    name: QName::local("sep"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // UTF-8 delimited string terminated by literal `'|'`.
                // Consumes `","` and stops at `'|'`, storing `","` in `../sep`.
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Delimited,
                    terminator_prop: Some(DfdlProp::Constant(String::from("|"))),
                    ..Default::default()
                },
            )
            .unwrap();
        // Element `n`: `xs:int` whose decimal separator `{ ../sep }` collides
        // at runtime with its explicit grouping separator `","`.
        // Mark both separator properties `*_explicit = true` to match schema
        // property-resolution semantics for locally declared attributes.
        let mut num_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        // Dynamic decimal separator expression referencing sibling `../sep`.
        // Compiled via `parse_expr("../sep")` and wrapped in `DfdlProp::expression`.
        num_props
            .text_number_extras_mut()
            .text_standard_decimal_separator_prop =
            DfdlProp::expression("{ ../sep }", parse_expr("../sep").unwrap());
        num_props
            .text_number_extras_mut()
            .text_standard_decimal_separator_explicit = true;
        // Constant grouping separator `","` that will collide with `../sep`.
        // Because both flags are explicit, runtime validation compares them.
        num_props
            .text_number_extras_mut()
            .text_standard_grouping_separator_prop = DfdlProp::Constant(String::from(","));
        num_props
            .text_number_extras_mut()
            .text_standard_grouping_separator_explicit = true;
        // Register `xs:int` element `n` with `num_props`.
        // Runtime separator validation runs when entering `n`'s text-number parser.
        let num_el = b
            .add_term_with_props(
                QName::local("n"),
                TermKind::Element(CompiledElement {
                    name: QName::local("n"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                num_props,
            )
            .unwrap();
        // Sequence `[sep, n]` under `root`.
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![sep_el, num_el],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Complex root element wrapping `seq`, then compile semantic schema.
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
        // Register root element and build lowered semantic model.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Input: `sep` = `","` (terminated by `|`), `n` = `"12"`.
        // Even though `"12"` contains no separator, distinctness is checked
        // against the resolved property values before decoding digits.
        let mut rd = BitReader::new(
            SliceByteSource::new(b",|12"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Runtime distinctness check must reject `{ ../sep } == ","` with SDE.
        // Because `../sep` resolved to `","`, it matches `textStandardGroupingSeparator`.
        let err = ParserEngine::new(&sch, &mut rd)
            .parse_document()
            .unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);

        // Part C: `ignoreCase="yes"` causes dynamic exponent rep `{ 'd' }` to
        // collide case-insensitively with decimal separator `"D"`; with
        // `ignoreCase="no"`, `"1D2d1"` parses as `1.2e1 = 12`.
        // Both iterations share the same schema shape and differ only in `ignore_case`.
        for ignore_case in [true, false] {
            // Fresh builder per iteration so `ignore_case` is baked into semantic IR.
            let mut b_ic = SchemaBuilder::new();
            // Configure `xs:decimal` with pattern "0.0E0", decimal sep "D",
            // and dynamic exponent rep `{ 'd' }`.
            // `text_number_extras_mut()` lets us combine a constant decimal separator
            // with an expression-backed exponent representation directly on the IR.
            let mut p_ic = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                ignore_case,
                ..Default::default()
            };
            // Scientific decimal pattern enabling exponent parsing.
            p_ic.text_number_extras_mut().text_number_pattern = Some(String::from("0.0E0"));
            // Explicit decimal separator `"D"`.
            p_ic.text_number_extras_mut()
                .text_standard_decimal_separator_prop = DfdlProp::Constant(String::from("D"));
            p_ic.text_number_extras_mut()
                .text_standard_decimal_separator_explicit = true;
            // Dynamic exponent representation `{ 'd' }`, deferred until runtime.
            // Must remain distinct from decimal separator `"D"` under `ignore_case`.
            p_ic.text_number_extras_mut()
                .text_standard_exponent_rep_prop =
                Some(DfdlProp::expression("{ 'd' }", parse_expr("'d'").unwrap()));
            // Register root `xs:decimal` element `r` and compile semantic IR.
            let r_ic = b_ic
                .add_term_with_props(
                    QName::local("r"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("r"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Decimal),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    p_ic,
                )
                .unwrap();
            // Lower to semantic schema for the current `ignore_case` setting.
            b_ic.set_root(r_ic);
            let sch_ic = b_ic.build_semantic().unwrap();
            // Input `"1D2d1"` represents mantissa `1.2` (`D` decimal sep) and
            // exponent `1` (`d` exponent rep).
            let mut rd_ic = BitReader::new(
                SliceByteSource::new(b"1D2d1"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse and branch on `ignore_case` to verify case-folded collision.
            let res = ParserEngine::new(&sch_ic, &mut rd_ic).parse_document();
            // Case-insensitive collision between `"D"` and `"d"` raises SDE,
            // whereas case-sensitive parsing accepts `"1D2d1"` as `12`.
            // Note: `DfdlValue::Decimal` normalizes integer-valued `1.2 * 10^1` to `"12"`.
            if ignore_case {
                // Case-insensitive collision between `"D"` and `"d"` raises SDE.
                assert_eq!(res.unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
            } else {
                // Distinct case-sensitive separators yield `1.2 * 10^1 = 12`.
                assert_eq!(
                    res.unwrap().root.unwrap().state,
                    ElementState::Value(DfdlValue::Decimal("12".into()))
                );
            }
        }
    }
}

/// Verifies that pattern asserts (`"."` and `".*"`) thread `dfdl:utf16Width`:
/// under `utf16Width="fixed"`, a lone surrogate `[0xD8, 0x00]` is a non-error
/// per GFD-R-P.240 §11.2, whereas under `utf16Width="variable"` it raises a Parse error.
#[test]
fn test_utf16_fixed_vs_variable_pattern_assert_lone_surrogate() {
    use dfdl_sir::common::{CompiledAssert, Utf16Width};
    use dfdl_sir::types::TestKind;

    for pat in [".", ".*"] {
        for utf16_width in [Utf16Width::Fixed, Utf16Width::Variable] {
            let mut b = SchemaBuilder::new();
            let mut props = ResolvedProperties {
                representation: Representation::Text,
                encoding: dfdl_core::encoding::EncodingKind::Utf16Be,
                encoding_error_policy_error: true,
                length_kind: LengthKind::Explicit,
                length_prop: Some(dfdl_sir::types::DfdlProp::Constant(2)),
                length: Some(2),
                length_units: LengthUnits::Bytes,
                asserts: vec![CompiledAssert {
                    test_expr: pat.into(),
                    test_ast: None,
                    message: None,
                    test_kind: TestKind::Pattern,
                    failure_type: dfdl_sir::types::FailureType::ProcessingError,
                    compiled_regex: None,
                }],
                ..Default::default()
            };
            props.ext_mut().utf16_width = utf16_width;
            let root = b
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
                    props,
                )
                .unwrap();
            b.set_root(root);
            let sch = b.build_semantic().unwrap();
            // Lone high surrogate U+D800 in UTF-16BE.
            let mut rd = BitReader::new(
                SliceByteSource::new(&[0xD8, 0x00]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let res = ParserEngine::new(&sch, &mut rd).parse_document();
            match utf16_width {
                Utf16Width::Fixed => {
                    assert!(
                        res.is_ok(),
                        "expected utf16Width='fixed' to accept lone surrogate for pattern '{pat}', got {res:?}"
                    );
                }
                Utf16Width::Variable => {
                    assert_eq!(
                        res.unwrap_err().kind,
                        DFDLErrorKind::Parse,
                        "expected utf16Width='variable' to reject lone surrogate for pattern '{pat}'"
                    );
                }
            }
        }
    }
}
