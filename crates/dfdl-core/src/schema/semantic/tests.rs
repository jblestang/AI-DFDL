//! Unit tests for the Semantic Intermediate Representation (SIR) layer
//! (`TermAnalysis`, `BitLengthBounds`, `EffectFlags`, `PhysicalCodecPlan`,
//! `FramingPlan`, `SequencePlan`, `ChoicePlan`, `TermExprPlan`, and
//! `SemanticSchema::lower`).
//!
//! # Architecture Role
//!
//! These tests validate the lowering boundary between the High-Level IR
//! (`CompiledSchema` / `CompiledTerm` / `ResolvedProperties`) and the backend-agnostic
//! Semantic IR (`SemanticSchema` / `SemanticTerm` and deduplicated SIR pools) used
//! exclusively by `ParserEngine`, `UnparserEngine`, `PortableValidator`, and `dfdl-jit`.
//!
//! ```text
//! SchemaBuilder / HIR (`CompiledSchema`, `CompiledTerm`, `ResolvedProperties`)
//!   │
//!   ▼  SemanticLowerer::lower / lower_ref / SemanticSchema::lower_with_context
//!   ├── Structural & Framing Pools (`EncodingId`, `NamespaceEnvId`, `StaticDelimId`,
//!   │     `TextFormatPlan`, `BinaryFormatPlan`, `CalendarPlan`, `NilPlan`,
//!   │     `ExtendedFramingPlan`, `PropertyIntrospectionPlan`)
//!   ├── Static Analysis (`TermAnalysis`, `BitLengthBounds`, `EffectFlags`, `Presence`)
//!   ├── Execution Plans (`PhysicalCodecPlan`, `FramingPlan`, `SequencePlan`,
//!   │     `FixedBinarySequencePlan`, `ChoicePlan`, `OccurrencePlan`, `StatementPlan`)
//!   ├── Expression & Suspension Plans (`ExprInventory`, `BoundExprOp`, `TermExprPlan`,
//!   │     `SuspensionPlan`, `VarSlot` resolution, `SchemaCapabilities`)
//!   └── Verification (`verify_self_invariants`, `verify_invariants`)
//! ```
//!
//! # Test Suite Organization
//!
//! - **Codec & Framing Lowering:** `PhysicalCodecPlan` type/representation overrides,
//!   bit-normalized `FramingPlan` alignment/skip/boundaries, `CompiledStaticDelimiter`,
//!   and `BcdNumericLayout` pattern compilation.
//! - **Bounds, Fast Paths & DAG Caps:** `BitLengthBounds`, `Presence`, cycle tolerance,
//!   `constant_content_and_value_bits()` guards, `FixedBinarySequencePlan` folding,
//!   wrapper alignment eligibility (`W01`/`W02`), and diamond DAG step caps (`W05`).
//! - **Groups, Sequences & Choices:** `GroupRef` transparency normalization, DFDL §14.2.1
//!   separator suppression matrix, `OccurrencePlan` default/nil synthesis, choice dispatch
//!   tables, `lookAhead` LUTs, and UPA unparse ambiguity.
//! - **Expressions, Suspensions & Policy:** `VarSlot` pre-resolution, `BoundExprOp`
//!   specialization, forward/backward/transitive `outputValueCalc` dependencies,
//!   multi-context `GroupRef` degradation, namespace policies, and start-bit narrowing.
//! - **Compaction, Pools & Guardrails:** PR 1–PR 6 memory budgets, zero runtime reparsing
//!   (`AUD-17-02`), single-authority constant length (`AUD-17-01`), HIR/SIR boundary checks,
//!   `lookup_dfdl_property` parity, and `verify_invariants` negative mutation coverage.
//!
//! # Key Invariants Verified
//!
//! - **Physical codec & framing classification:** Verifies exact mapping of DFDL simple
//!   types, representation overrides, alignment/skip bit arithmetic, and static vs.
//!   dynamic delimiters.
//! - **Bounds, presence, and constant fast-path guards:** Ensures cycle-safe graph
//!   lowering, sound `BitLengthBounds`, and strict guards on `constant_content_and_value_bits`.
//! - **Expression, dependency, and suspension analysis:** Tests pre-resolved variable
//!   slots, forward/backward/unknown `outputValueCalc` dependencies, `dfdl:contentLength` /
//!   `dfdl:valueLength` start-bit tracking, multi-context `GroupRef` degradation, and
//!   compiled `BoundExprOp` fast paths.
//! - **Pool deduplication & HIR/SIR decoupling:** Validates `u16`/`u32` pool interning,
//!   sparse `NodeId` slot safety, `lookup_dfdl_property` parity with HIR, zero runtime
//!   reparsing of precompiled ASTs, and `SemanticSchema::verify_invariants` rejection of
//!   corrupted plans.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Property Scoping & Entities)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Statements, Asserts, Discriminators, Variables)
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Representation, Calculated & Default Values)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Byte Order & Character Encoding)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Alignment, Delimiters, Length)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Type Physical Representations)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequences & Separators)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays & Occurrence Bounds)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Simple Type Validation)

extern crate alloc;
use alloc::vec;

use super::analysis::{BitLengthBounds, EffectFlags, Presence, Requirement};
use super::choice::{ChoiceParseDispatch, ChoiceUnparseMatch};
use super::codec::PhysicalCodecPlan;
use super::expr_plan::{DependencyDirection, ExprOrigin, PathDependencyKind, StaticExprType};
use super::framing::{ContentBoundary, DelimiterKind, FramingPlan};
use super::lowering::SemanticSchema;
use super::sequence::{
    separator_obligation, DefaultSynthesisKind, OccurrencePlan, OccurrenceReprState,
    SeparatorContext, SeparatorObligation,
};
use crate::encoding::EncodingKind;
use crate::infoset::{DfdlSimpleType, DfdlValue};
use crate::io::traits::ByteOrder;
use crate::schema::ir::{
    AlignmentKind, AlignmentUnits, BinaryBooleanRep, BinaryCalendarRep, BinaryFloatRep,
    BinaryNumberRep, CompiledChoice, CompiledElement, CompiledSequence, CompiledTerm,
    CompiledType, DfdlProp, LengthKind, LengthUnits, NodeId, OccursCountKind, Representation,
    ResolvedProperties, SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind, TermKind,
    TextNumberRep, TextTrimKind,
};
use crate::types::QName;

/// Constructs a simple-typed `CompiledTerm` element fixture for SIR lowering tests.
///
/// # Why a Fixture Constructor Helps
///
/// Hundreds of tests need compact `CompiledTerm` scalars differing only in `NodeId`, name,
/// datatype, cardinality bounds, nillability, and property bag. Centralizing that boilerplate
/// prevents copy-pasted `CompiledElement` literals from drifting out of sync.
///
/// Builds an unprefixed local `QName` for both the term and its inner `CompiledElement`,
/// leaves `default_value` as `None`, and wraps `props` in a fresh `Arc`. Callers that
/// need non-default values, complex types, or `Sequence`/`Choice` containers construct
/// `CompiledTerm` directly or mutate the returned `TermKind::Element`.
///
/// # Arguments
///
/// - `id`: Dense or sparse `NodeId` raw `u32` identifier assigned to the term.
/// - `name`: Unqualified local XML element name.
/// - `st`: Logical XSD/DFDL simple datatype (`DfdlSimpleType`).
/// - `min_occurs`: Minimum occurrence bound (`0` for optional/variable arrays, `>= 1` for required).
/// - `max_occurs`: Upper occurrence bound (`Some(n)` for bounded, `None` for `unbounded`).
/// - `is_nillable`: Whether `nillable="true"` is enabled on the element declaration.
/// - `props`: Pre-resolved DFDL property bundle attached to this term.
///
/// # Returns
///
/// A standalone `CompiledTerm` wrapping `TermKind::Element` with `CompiledType::Simple(st)`.
fn simple_elem_term(
    id: u32,
    name: &str,
    st: DfdlSimpleType,
    min_occurs: usize,
    max_occurs: Option<usize>,
    is_nillable: bool,
    props: ResolvedProperties,
) -> CompiledTerm {
    // Wrap the `CompiledElement` inside a `CompiledTerm` with an isolated `Arc<ResolvedProperties>`.
    // Notice that tests calling `SemanticSchema::lower(&terms)` directly bypass `SchemaBuilder`'s
    // pre-interning pass, whereas SIR lowering still deduplicates into format/encoding/nil pools.
    CompiledTerm {
        // Assign caller-controlled `NodeId` (may be sparse in negative/bounds tests).
        id: NodeId(id),
        // Mirror the element's local QName on the enclosing `CompiledTerm`.
        name: QName::local(name),
        // Wrap a `CompiledType::Simple(st)` element with occurrence bounds and nil flag.
        kind: TermKind::Element(CompiledElement {
            // Match element Infoset local name directly to enclosing term identifier.
            name: QName::local(name),
            // Leaf element carries an atomic `DfdlSimpleType` rather than a complex sequence/choice.
            type_ir: CompiledType::Simple(st),
            // Lower cardinality bound (`0` makes the element optional or allows zero-length arrays).
            min_occurs,
            // Upper cardinality bound (`Some(1)` for scalars, `Some(n > 1)` or `None` for arrays).
            max_occurs,
            // Enables DFDL nil representation processing (`%NIL;`, `%ES;`, etc.) when `true`.
            is_nillable,
            // Callers requiring fixed XSD defaults overwrite `default_value` post-construction.
            default_value: None,
        }),
        // Heap-allocate a standalone `Arc<ResolvedProperties>` for this fixture term.
        properties: alloc::sync::Arc::new(props),
    }
}

/// Verifies `PhysicalCodecPlan::from_simple_type` classification across binary, text,
/// packed, BCD, and binary-calendar representations, plus DFDL representation overrides.
///
/// # Scenarios Covered
///
/// - Little-endian 12-bit explicit signed binary integer -> `BinaryStandardInt` (`implicit_bits = 32`).
/// - `xs:string` forces `Text` representation even when `representation="binary"` is inherited.
/// - `xs:hexBinary` forces `Binary` representation even when `representation="text"` is inherited.
/// - `Packed`, `Ibm4690Packed`, and `Bcd` numeric representations with `binaryDecimalVirtualPoint`.
/// - Binary calendar (`BinaryMilliseconds`) mapping to `PhysicalCodecPlan::BinaryCalendar`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Strings always use text representation)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary numbers & `hexBinary` always binary)
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Binary calendars)
#[test]
fn test_physical_codec_plan_classification() {
    // Arrange: 12-bit little-endian explicit binary integer properties.
    // `LengthKind::Explicit` with `LengthUnits::Bits` overrides `Int`'s 32-bit implicit width.
    let bin_props = ResolvedProperties {
        // Explicit binary representation with custom 12-bit signed integer width.
        representation: Representation::Binary,
        // Multi-byte integer byte order (`LittleEndian`) is wrapped in `RuntimeValue::Static`.
        byte_order: ByteOrder::LittleEndian,
        // Explicit length overrides the 32-bit implicit `xs:int` size.
        length_kind: LengthKind::Explicit,
        // Bit width of 12 bits (sub-byte/non-power-of-two signed two's complement).
        length: Some(12),
        // Length is measured directly in bits (`12` -> `explicit_bits = Some(12)`).
        length_units: LengthUnits::Bits,
        ..Default::default()
    };
    // Lower into `PhysicalCodecPlan` and verify signedness, implicit/explicit bit widths, and byte order.
    let int_plan = PhysicalCodecPlan::from_simple_type(DfdlSimpleType::Int, &bin_props);
    // `xs:int` defaults to 32-bit signed (`implicit_bits = 32`), overridden here to 12 bits (`Some(12)`), static LE.
    // Confirms sub-byte/non-byte-multiple explicit lengths override XSD implicit width cleanly.
    assert!(matches!(
        int_plan,
        PhysicalCodecPlan::BinaryStandardInt {
            signed: true,
            implicit_bits: 32,
            explicit_bits: Some(12),
            dynamic_length: false,
            byte_order: super::expr_plan::RuntimeValue::Static(ByteOrder::LittleEndian),
            ..
        }
    ));
    // Standard binary integers execute under `Representation::Binary`.
    assert_eq!(int_plan.effective_representation(), Representation::Binary);

    // DFDL §12.3 / §13.2: `xs:string` always has Text representation even when `representation="binary"` is inherited.
    // Arrange: 8-byte explicit ASCII string with inherited Binary representation.
    let str_props = ResolvedProperties {
        // Explicitly test overriding inherited Binary with Text for `xs:string`.
        representation: Representation::Binary,
        // Single-byte 7-bit ASCII encoding (`1 byte == 1 char`), enabling `is_plain_raw_text`.
        encoding: EncodingKind::Ascii,
        // Fixed explicit byte length (`8 bytes * 8 = 64 bits`).
        length_kind: LengthKind::Explicit,
        length: Some(8),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    // Assert: lowered to `TextString` with 64-bit fixed length (`8 bytes * 8 bits`) and `is_plain_raw_text = true`.
    // Without padding/justification/escape schemes, ASCII explicit strings qualify for raw byte-copy fast path.
    let str_plan = PhysicalCodecPlan::from_simple_type(DfdlSimpleType::String, &str_props);
    assert!(matches!(
        str_plan,
        PhysicalCodecPlan::TextString {
            fixed_bit_length: Some(64),
            is_plain_raw_text: true,
            ..
        }
    ));
    // `xs:string` forces `effective_representation() == Representation::Text` per DFDL §13.2.
    assert_eq!(str_plan.effective_representation(), Representation::Text);

    // DFDL §13.7: `xs:hexBinary` always has Binary representation even when `representation="text"` is inherited.
    // Arrange: 4-byte explicit hexBinary with inherited Text representation.
    let hex_props = ResolvedProperties {
        // Explicitly test overriding inherited Text with Binary for `xs:hexBinary`.
        representation: Representation::Text,
        // Fixed 4-byte payload (`4 * 8 = 32` bits).
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    // Assert: lowered to `BinaryHex` (32 bits) and effective representation resolves to Binary.
    // Raw byte sequences ignore text encoding/charset transformations even inside text containers.
    let hex_plan = PhysicalCodecPlan::from_simple_type(DfdlSimpleType::HexBinary, &hex_props);
    assert!(matches!(
        hex_plan,
        PhysicalCodecPlan::BinaryHex {
            explicit_bits: Some(32),
            dynamic_length: false,
            ..
        }
    ));
    // `xs:hexBinary` forces `effective_representation() == Representation::Binary` per DFDL §13.7.
    assert_eq!(hex_plan.effective_representation(), Representation::Binary);

    // Arrange: Packed decimal (`BinaryNumberRep::Packed`) with `binaryDecimalVirtualPoint = 2` (`10^-2` scaling).
    // Packed decimal stores two BCD digits per byte plus a low sign nibble in the rightmost byte.
    let mut packed_props = ResolvedProperties {
        // Packed/BCD codecs are only active under `Representation::Binary`.
        representation: Representation::Binary,
        // Standard packed decimal (C/D/F sign nibble in low nibble of last byte).
        binary_number_rep: BinaryNumberRep::Packed,
        // Two implied decimal digits to the right of the decimal point (e.g., `1234` -> `12.34`).
        binary_decimal_virtual_point: 2,
        ..Default::default()
    };
    // Standard packed signed decimal preserves `ibm4690 = false`, `signed = true`, and `virtual_point = 2`.
    // Virtual decimal point scales `xs:decimal` significands cleanly without floating-point rounding.
    assert!(matches!(
        PhysicalCodecPlan::from_simple_type(DfdlSimpleType::Decimal, &packed_props),
        PhysicalCodecPlan::BinaryPacked {
            ibm4690: false,
            signed: true,
            virtual_point: 2,
            ..
        }
    ));
    // IBM 4690 packed unsigned int sets `ibm4690 = true`, `signed = false`, and zeros virtual decimal point
    // (only `xs:decimal` applies `binaryDecimalVirtualPoint`).
    // Verifies integer simple types strip `binaryDecimalVirtualPoint` during packed codec lowering.
    packed_props.binary_number_rep = BinaryNumberRep::Ibm4690Packed;
    assert!(matches!(
        PhysicalCodecPlan::from_simple_type(DfdlSimpleType::UnsignedInt, &packed_props),
        PhysicalCodecPlan::BinaryPacked {
            ibm4690: true,
            signed: false,
            virtual_point: 0,
            ..
        }
    ));
    // Unsigned/signed BCD integer lowers to `BinaryBcd` with `virtual_point = 0`.
    // Signless binary-coded decimal (`Long`) treats every nibble as a base-10 digit.
    packed_props.binary_number_rep = BinaryNumberRep::Bcd;
    assert!(matches!(
        PhysicalCodecPlan::from_simple_type(DfdlSimpleType::Long, &packed_props),
        PhysicalCodecPlan::BinaryBcd { virtual_point: 0, .. }
    ));

    // Arrange & Assert: `BinaryMilliseconds` calendar lowers to `PhysicalCodecPlan::BinaryCalendar`.
    // Binary epoch timestamps bypass text pattern formatters and read fixed integer tick offsets.
    let mut cal_props = ResolvedProperties {
        representation: Representation::Binary,
        ..Default::default()
    };
    cal_props.calendar_mut().binary_calendar_rep = BinaryCalendarRep::BinaryMilliseconds;
    // Verify `xs:dateTime` with `BinaryMilliseconds` selects `BinaryCalendar`.
    assert!(matches!(
        PhysicalCodecPlan::from_simple_type(DfdlSimpleType::DateTime, &cal_props),
        PhysicalCodecPlan::BinaryCalendar {
            rep: BinaryCalendarRep::BinaryMilliseconds,
            ..
        }
    ));
}

/// Verifies `TermAnalysis` bit-length bounds, `Presence` classification, side-effect flags,
/// and strict eligibility guards for the `constant_content_and_value_bits()` fast path.
///
/// # Invariants Verified
///
/// - Required fixed-width binary integers (`Int` 32 bits, `Byte` 4 bits) yield exact
///   `constant_content_and_value_bits()`.
/// - A 1-bit signed integer may trigger a tunable Schema Definition Error and therefore
///   must NOT qualify for `constant_content_and_value_bits()`.
/// - Elements with `dfdl:outputValueCalc` set `can_suspend` and `HAS_OUTPUT_VALUE_CALC`,
///   and propagate suspension to enclosing sequences.
/// - `xs:hexBinary` has exact content `bit_length`, yet returns `None` for
///   `constant_content_and_value_bits()` because `valueLength` omits trailing unused bits/bytes.
/// - Elements with `dfdl:inputValueCalc` classify as `Presence::Calculated` with
///   `has_representation = false` and `Exact(0)` bit length.
///
/// # Test Term Table
///
/// ```text
/// NodeId(0) "a"       Int, implicit (32b)           -> constant_content_and_value_bits = Some(32)
/// NodeId(1) "b"       Byte, explicit 4b             -> constant_content_and_value_bits = Some(4)
/// NodeId(2) "onebit"  Int, explicit 1b signed       -> Exact(1), fast path = None (tunable SDE)
/// NodeId(3) "ovc"     Int, outputValueCalc {../a}   -> can_suspend = true, fast path = None
/// NodeId(4) "hex"     HexBinary, explicit 4B        -> Exact(32), fast path = None (valueLength)
/// NodeId(5) "ivc"     Int, inputValueCalc {42}      -> Calculated, Exact(0), has_repr = false
/// NodeId(6) "seq_const" [0, 1]                      -> Exact(36), fast path = Some(36)
/// NodeId(7) "seq_ovc"   [0, 3]                      -> can_suspend = true, fast path = None
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Representation vs. Calculated)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Signed binary integer bit-width constraints)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc` & `outputValueCalc`)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`contentLength` vs. `valueLength`)
#[test]
fn test_semantic_lowering_bounds_presence_and_constant_fast_path_guards() {
    // Baseline 1-bit aligned implicit-length binary properties (no alignment padding).
    // Setting `alignment = 1` in `Bits` avoids spurious alignment-padding effects on bounds.
    let clean_bin = ResolvedProperties {
        // Explicit binary representation with automatic alignment on a 1-bit boundary.
        representation: Representation::Binary,
        // 1-bit alignment means every bit offset is already aligned (`pad_bits == 0`).
        alignment: 1,
        alignment_units: crate::schema::ir::AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Automatic,
        // Implicit length delegates bit width to the simple type's intrinsic size (e.g., 32 bits for `xs:int`).
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };
    // 4-bit explicit signed binary byte (valid `>= 2` bits for signed two's complement).
    let explicit_4bit_signed = ResolvedProperties {
        // Explicit length in bit units allows testing sub-byte signed integers.
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bits,
        ..clean_bin.clone()
    };
    // 1-bit signed integer may trigger tunable SDE: must NOT produce `constant_content_and_value_bits`.
    // Under DFDL §13.7, signed binary integers require at least 2 bits (sign + magnitude bit).
    let explicit_1bit_signed = ResolvedProperties {
        // Degenerate 1-bit signed width keeps exact content bound while disqualifying value fast path.
        length_kind: LengthKind::Explicit,
        length: Some(1),
        length_units: LengthUnits::Bits,
        ..clean_bin.clone()
    };
    // OVC simple element must NOT produce `constant_content_and_value_bits` and must flag suspension.
    // On unparse, the value is computed from `../a` rather than read directly from the infoset.
    let ovc_props = ResolvedProperties {
        // Parsed `{ ../a }` expression forces `outputValueCalc` tracking on `TermAnalysis`.
        output_value_calc_prop: DfdlProp::parse_str("{ ../a }").ok(),
        ..clean_bin.clone()
    };
    // `HexBinary` has exact static `bit_length` when explicit, but NOT `constant_content_and_value_bits`
    // because `dfdl:valueLength` excludes unused padding bits/bytes per DFDL §18.5.3.
    let hex_props = ResolvedProperties {
        // 4 bytes = 32 content bits; `LengthUnits::Bytes` scales by 8 during lowering.
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bytes,
        ..clean_bin.clone()
    };
    // IVC simple element has no physical wire representation (`Presence::Calculated`).
    // It consumes 0 bits on the wire and is synthesized purely during parsing.
    let ivc_props = ResolvedProperties {
        // Literal constant IVC expression marks the element purely calculated.
        input_value_calc_prop: DfdlProp::parse_str("{ 42 }").ok(),
        ..clean_bin.clone()
    };

    // Instantiate individual simple element terms (`NodeId(0..=5)`).
    // NodeId(0): required 32-bit implicit signed Int (`bit_length = Exact(32)`).
    let t_a = simple_elem_term(0, "a", DfdlSimpleType::Int, 1, Some(1), false, clean_bin.clone());
    // NodeId(1): required 4-bit explicit signed Byte (`bit_length = Exact(4)`).
    let t_b = simple_elem_term(
        1,
        "b",
        DfdlSimpleType::Byte,
        1,
        Some(1),
        false,
        explicit_4bit_signed,
    );
    // NodeId(2): 1-bit signed Int (degenerate two's-complement width -> `constant_content_and_value_bits() = None`).
    let t_1bit = simple_elem_term(
        2,
        "onebit",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        explicit_1bit_signed,
    );
    // NodeId(3): Int computed on unparse via `outputValueCalc="{ ../a }"` -> sets `can_suspend = true`.
    let t_ovc = simple_elem_term(3, "ovc", DfdlSimpleType::Int, 1, Some(1), false, ovc_props);
    // NodeId(4): 4-byte explicit HexBinary -> `Exact(32)`, yet no constant `valueLength`.
    let t_hex = simple_elem_term(
        4,
        "hex",
        DfdlSimpleType::HexBinary,
        1,
        Some(1),
        false,
        hex_props,
    );
    // NodeId(5): Int computed on parse via `inputValueCalc="{ 42 }"` -> `Presence::Calculated`.
    let t_ivc = simple_elem_term(5, "ivc", DfdlSimpleType::Int, 1, Some(1), false, ivc_props);

    // Sequence `seq_const` combines two constant-length leaves (`32 + 4 = 36` bits, no suspension).
    let seq_const = CompiledTerm {
        id: NodeId(6),
        name: QName::local("seq_const"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(0), NodeId(1)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Sequence `seq_ovc` contains an OVC member and must inherit `can_suspend` and `HAS_OUTPUT_VALUE_CALC`.
    let seq_ovc = CompiledTerm {
        id: NodeId(7),
        name: QName::local("seq_ovc"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(0), NodeId(3)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Act: lower the 8-term table into `SemanticSchema` and inspect `TermAnalysis` slots.
    let terms = vec![t_a, t_b, t_1bit, t_ovc, t_hex, t_ivc, seq_const, seq_ovc];
    let sem = SemanticSchema::lower(&terms);

    // Assert: standard 32-bit `Int` has `RequiredSingle` presence, exact 32-bit fast path, and physical representation.
    // Querying `term_analysis(NodeId(0))` verifies all fields computed during analysis lowering.
    let a_an = sem.term_analysis(NodeId(0)).unwrap();
    // Scalar `[1..1]` with representation classifies as `Presence::RequiredSingle`.
    assert_eq!(a_an.presence, Presence::RequiredSingle);
    // Implicit 32-bit `xs:int` has zero framing overhead -> exact 32-bit content bound.
    assert_eq!(a_an.bit_length, BitLengthBounds::Exact(32));
    // Meets every fast-path guard (required, static, no statements/padding/SDE risk).
    assert_eq!(a_an.constant_content_and_value_bits(), Some(32));
    // No OVC or forward expressions exist on `a`.
    assert!(!a_an.can_suspend);
    // Leaf reads/writes 32 bits on the wire.
    assert!(a_an.has_representation);

    // Assert: 4-bit signed `Byte` preserves exact 4-bit constant content/value length.
    // Bit widths down to 2 bits remain valid signed integers and retain `constant_content_and_value_bits()`.
    let b_an = sem.term_analysis(NodeId(1)).unwrap();
    assert_eq!(b_an.bit_length, BitLengthBounds::Exact(4));
    assert_eq!(b_an.constant_content_and_value_bits(), Some(4));

    // Assert: 1-bit signed `Int` retains `Exact(1)` bound while rejecting constant fast path (tunable SDE hazard).
    // Bit-width bounds stay exact for framing layout, while fast-path caching refuses the 1-bit signed edge case.
    let onebit_an = sem.term_analysis(NodeId(2)).unwrap();
    assert_eq!(onebit_an.bit_length, BitLengthBounds::Exact(1));
    assert_eq!(onebit_an.constant_content_and_value_bits(), None);

    // Assert: OVC leaf sets `can_suspend` and `HAS_OUTPUT_VALUE_CALC`, and disables constant fast path.
    // Even though `NodeId(3)` is a 32-bit `xs:int`, evaluating `outputValueCalc` on unparse may suspend.
    let ovc_an = sem.term_analysis(NodeId(3)).unwrap();
    assert!(ovc_an.can_suspend);
    assert!(ovc_an.local_effects.contains(EffectFlags::HAS_OUTPUT_VALUE_CALC));
    assert_eq!(ovc_an.constant_content_and_value_bits(), None);

    // Assert: `xs:hexBinary` has `Exact(32)` content bits, yet disables `constant_content_and_value_bits()`
    // because unused trailing bits/padding affect `dfdl:valueLength`.
    // Content length and value length diverge when trim/fill rules apply, blocking single-constant fusion.
    let hex_an = sem.term_analysis(NodeId(4)).unwrap();
    assert_eq!(hex_an.bit_length, BitLengthBounds::Exact(32));
    assert_eq!(hex_an.constant_content_and_value_bits(), None);

    // Assert: IVC leaf is `Presence::Calculated`, consumes 0 physical bits (`Exact(0)`), and has `has_representation = false`.
    // Purely calculated elements do not touch the bitstream and must never short-circuit to byte reads.
    let ivc_an = sem.term_analysis(NodeId(5)).unwrap();
    assert_eq!(ivc_an.presence, Presence::Calculated);
    assert!(!ivc_an.has_representation);
    assert_eq!(ivc_an.bit_length, BitLengthBounds::Exact(0));
    assert_eq!(ivc_an.constant_content_and_value_bits(), None);

    // Assert: pure constant sequence aggregates exact bit sum (`32 + 4 = 36`) and propagates non-suspension.
    // Because both members are required, constant-length, and alignment-free, the sequence itself
    // qualifies for `constant_content_and_value_bits() == Some(36)`.
    let seq_const_an = sem.term_analysis(NodeId(6)).unwrap();
    // Sequence content width equals the exact sum of its mandatory fixed-width members (`32 + 4 = 36`).
    assert_eq!(seq_const_an.bit_length, BitLengthBounds::Exact(36));
    assert_eq!(seq_const_an.constant_content_and_value_bits(), Some(36));
    assert!(!seq_const_an.can_suspend);

    // Assert: sequence containing OVC propagates `can_suspend = true` and `HAS_OUTPUT_VALUE_CALC` in `subtree_effects`.
    // Coarse `TermAnalysis` conservatively marks any container with an OVC descendant as suspendable
    // and disables the constant content/value fast path even though `NodeId(3)` is 32 bits wide.
    let seq_ovc_an = sem.term_analysis(NodeId(7)).unwrap();
    // Subtree suspension propagates upward so unparse callers know to prepare suspension state.
    assert!(seq_ovc_an.can_suspend);
    assert!(seq_ovc_an
        .subtree_effects
        .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC));
    // Container with a suspendable descendant disqualifies the constant content+value fast path.
    assert_eq!(seq_ovc_an.constant_content_and_value_bits(), None);
    // Neither `dfdl:contentLength` nor `dfdl:valueLength` was used, so `needs_unparsed_start_bits()` stays `false`.
    assert!(!sem.needs_unparsed_start_bits());
}

/// Ensures `SemanticSchema::lower` terminates cleanly without stack overflow when given
/// a directly cyclic HIR term graph (`Sequence(NodeId(0))` <-> `ComplexElement(NodeId(1))`).
///
/// # Why This Matters
///
/// Even though cyclic HIR schemas are normally rejected earlier by `SchemaBuilder::build()`,
/// direct `SemanticSchema::lower` callers must remain resilient to cycles during recursive
/// bit-length bound, effect, and presence propagation.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Acyclic schema component model)
#[test]
fn test_semantic_lowering_handles_cycles_without_overflow() {
    // Use default properties so neither node introduces external expression dependencies.
    let clean = ResolvedProperties::default();
    // Sequence points to element `NodeId(1)`, forming the forward edge of the 2-node cycle.
    let seq = CompiledTerm {
        id: NodeId(0),
        name: QName::local("cseq"),
        // Cycle step 1: model group `cseq(0)` references complex element `node(1)`.
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(1)],
        }),
        properties: alloc::sync::Arc::new(clean.clone()),
    };
    // Complex element points back to sequence `NodeId(0)`, closing the 2-node cycle.
    let elem = CompiledTerm {
        id: NodeId(1),
        name: QName::local("node"),
        // Cycle step 2: complex element `node(1)` refers straight back to `cseq(0)`.
        kind: TermKind::Element(CompiledElement {
            name: QName::local("node"),
            type_ir: CompiledType::Complex(NodeId(0)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean),
    };
    // Lowering must break recursion via its active-visiting set and populate both slots.
    // Confirms recursive analysis produces `TermAnalysis` entries for both cycle participants instead of overflowing.
    let sem = SemanticSchema::lower(&[seq, elem]);
    assert!(sem.term_analysis(NodeId(0)).is_some());
    assert!(sem.term_analysis(NodeId(1)).is_some());
}

/// Verifies negative and positive edge cases for constant-length fast-path eligibility on
/// binary booleans, IBM 390 hex floats, and uniform-width `xs:choice` groups.
///
/// # Scenarios Covered
///
/// - Binary boolean with colliding `trueRep == falseRep == 5` must NOT get
///   `constant_content_and_value_bits()`, because parsing/unparsing can fail or be ambiguous.
/// - `BinaryFloatRep::Ibm390Hex` float must NOT get `constant_content_and_value_bits()`.
/// - Choice over two 8-bit branches (`Byte` and `UnsignedByte`) has `BitLengthBounds::Exact(8)`
///   overall, yet returns `None` for `constant_content_and_value_bits()` because choice
///   value length depends on the active branch.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary floats: IEEE vs. IBM 390 Hex)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary boolean true/false representations)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice length semantics)
///
/// Ensures degenerate binary booleans and non-IEEE floats never claim constant byte lengths.
///
/// # Why This Matters
/// A binary `xs:boolean` whose `binaryBooleanTrueRep` and `binaryBooleanFalseRep` collide
/// cannot be unambiguously decoded by a constant-length fast path without full boolean-rep
/// evaluation, and IBM hex floats require representation-specific normalization.
///
/// # Normative References
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Boolean properties)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Float/double representation)
#[test]
fn test_boolean_and_float_constant_len_checks() {
    // Arrange: 8-bit binary boolean with colliding true/false integer reps (`5` vs `5`).
    // Colliding boolean reps are ambiguous on parse and must bypass constant fast-path caching.
    let mut bad_bool = ResolvedProperties {
        // Explicit 8-bit binary representation; width alone is constant, but rep decoding is ambiguous.
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: crate::schema::ir::AlignmentUnits::Bits,
        length_kind: LengthKind::Explicit,
        length: Some(8),
        length_units: LengthUnits::Bits,
        ..Default::default()
    };
    // Set both true and false wire representations to the identical value `5`.
    bad_bool.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(5);
    bad_bool.boolean_mut().binary_boolean_false_rep = BinaryBooleanRep::Value(5);
    // Lower into leaf `NodeId(0)` as a required scalar `xs:boolean`.
    let bad_bool_term = simple_elem_term(0, "bb", DfdlSimpleType::Boolean, 1, Some(1), false, bad_bool);

    // Arrange: implicit-length IBM 390 hex float (`BinaryFloatRep::Ibm390Hex`).
    // IBM hex floats use non-IEEE conversion rules and do not qualify for constant fast path.
    let mut ibm_float = ResolvedProperties {
        representation: Representation::Binary,
        // 1-bit alignment in bit units with implicit 32-bit float width (`binaryFloatRep="ibm390Hex"`).
        alignment: 1,
        alignment_units: crate::schema::ir::AlignmentUnits::Bits,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };
    // IBM System/390 hex float encoding precludes trivial fixed-bit constant caching.
    ibm_float.ext_mut().binary_float_rep = BinaryFloatRep::Ibm390Hex;
    // Lower into leaf `NodeId(1)` alongside `bad_bool_term` (`NodeId(0)`).
    let ibm_float_term = simple_elem_term(1, "f", DfdlSimpleType::Float, 1, Some(1), false, ibm_float);

    // Assert: both degenerate boolean and IBM float disallow constant fast path (`None`).
    // Lowering inspects boolean rep uniqueness and IEEE float compatibility before caching bit widths.
    let sem = SemanticSchema::lower(&[bad_bool_term, ibm_float_term]);
    // Verify `NodeId(0)` (colliding boolean reps) yields `None` for constant bit-length fast path.
    assert_eq!(
        sem.term_analysis(NodeId(0))
            .unwrap()
            .constant_content_and_value_bits(),
        None
    );
    // Verify `NodeId(1)` (IBM hex float) yields `None` for constant bit-length fast path.
    assert_eq!(
        sem.term_analysis(NodeId(1))
            .unwrap()
            .constant_content_and_value_bits(),
        None
    );

    // Non-colliding choice of same exact size gives `BitLengthBounds::Exact(8)`
    // Arrange: choice with two distinct 8-bit integer branches (`Byte` and `UnsignedByte`).
    // Both branches are 8-bit implicit binary integers, so the choice content length is exact (`8`),
    // yet `constant_content_and_value_bits()` remains `None` because choice value length depends
    // on which branch is active (e.g., if a branch adds framing or complex content).
    let implicit_byte_props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };
    // Branch 0: signed 8-bit integer (`Byte`), required 1..1 scalar.
    let b1 = simple_elem_term(
        0,
        "b1",
        DfdlSimpleType::Byte,
        1,
        Some(1),
        false,
        implicit_byte_props.clone(),
    );
    // Branch 1: unsigned 8-bit integer (`UnsignedByte`), required 1..1 scalar.
    let b2 = simple_elem_term(
        1,
        "b2",
        DfdlSimpleType::UnsignedByte,
        1,
        Some(1),
        false,
        implicit_byte_props,
    );
    // Enclosing `xs:choice` with `choiceLengthKind="implicit"` (`NodeId(2)`).
    // Implicit choice length takes the active branch width rather than pre-allocating a fixed envelope.
    let ch = CompiledTerm {
        id: NodeId(2),
        name: QName::local("ch"),
        // Branches `NodeId(0)` and `NodeId(1)` let lowering test branch-width summation rules.
        kind: TermKind::Choice(CompiledChoice {
            branches: vec![NodeId(0), NodeId(1)],
        }),
        // Default resolved properties except `choice_length_kind = LengthKind::Implicit`.
        properties: alloc::sync::Arc::new(ResolvedProperties {
            choice_length_kind: LengthKind::Implicit,
            ..Default::default()
        }),
    };
    // Assert: choice content bound is `Exact(8)`, while `constant_content_and_value_bits` remains `None`.
    let sem_ch = SemanticSchema::lower(&[b1, b2, ch]);
    // Equal-width branches allow static byte-budgeting (`Exact(8)` bits) for the choice container.
    assert_eq!(
        sem_ch.term_analysis(NodeId(2)).unwrap().bit_length,
        BitLengthBounds::Exact(8)
    );
    // Choice itself is not a scalar simple element, so value-level constant caching returns `None`.
    assert_eq!(
        sem_ch
            .term_analysis(NodeId(2))
            .unwrap()
            .constant_content_and_value_bits(),
        None
    );
}

/// Verifies `FramingPlan::from_properties` normalization of alignment bits, skip bits,
/// delimiter classification, content boundaries, and `implies_representation()`.
///
/// # Scenarios Covered
///
/// 1. Default 1-byte `alignmentKind="automatic"` yields `alignment_bits = 8` without
///    marking `has_explicit_multi_unit_alignment` or `implies_representation()`.
/// 2. Multi-byte alignment (`4` bytes = `32` bits), `leadingSkip` (`2` bytes = `16` bits),
///    `trailingSkip` (`1` byte = `8` bits), static `initiator`, dynamic `terminator`,
///    empty `separator` -> `DelimiterKind::None`, and `6`-byte `FixedBits(48)`.
/// 3. Choice with `choiceLengthKind="explicit"` and `choiceLength=5` bytes -> `FixedBits(40)`.
/// 4. `alignmentKind="manual"` suppresses implicit padding (`alignment_pad_bits == 0`),
///    while `is_aligned(pos)` still tests exact bit divisibility, and `lengthUnits="characters"`
///    produces `ContentBoundary::FixedChars`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment & Skip)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length & Units)
#[test]
fn test_gate2_framing_plan_skip_alignment_boundaries_and_representation() {
    // 1. Default 1-byte alignment must NOT spuriously trigger `implies_representation()`.
    // Under DFDL §12.1, `alignment=1 alignmentUnits="bytes"` is the baseline implicit alignment;
    // only multi-unit alignment (> 1 byte/bit) or explicit delimiters/skips imply representation.
    let default_props = ResolvedProperties {
        alignment: 1,
        alignment_units: AlignmentUnits::Bytes,
        alignment_kind: AlignmentKind::Automatic,
        ..Default::default()
    };
    let def_fp = FramingPlan::from_properties(&default_props, false);
    // 1 byte normalizes to 8 bits, with no multi-unit alignment flag set.
    assert_eq!(def_fp.alignment_bits, 8);
    assert!(!def_fp.has_explicit_multi_unit_alignment);
    assert!(!def_fp.implies_representation());
    assert!(def_fp.has_no_delimiter_or_skip_framing());
    // At bit offset 0 no padding is needed; at bit offset 3, 5 bits pad to 8.
    assert_eq!(def_fp.alignment_pad_bits(0), 0);
    assert_eq!(def_fp.alignment_pad_bits(3), 5);
    // Divisibility predicate `is_aligned(pos)` tests `pos % alignment_bits == 0`.
    assert!(!def_fp.is_aligned(3));
    assert!(def_fp.is_aligned(16));

    // 2. Leading/trailing skip in bytes vs bits + alignment > 1 + static/dynamic delimiters.
    // All framing dimensions are pre-normalized to bits inside `FramingPlan`.
    let mut framed_props = ResolvedProperties {
        // 2 bytes = 16 bits consumed before initiator/content.
        leading_skip: 2,
        // 1 byte = 8 bits skipped after content/terminator.
        trailing_skip: 1,
        // 4 bytes = 32 bits alignment boundary (> 1 unit -> `has_explicit_multi_unit_alignment`).
        alignment: 4,
        alignment_units: AlignmentUnits::Bytes,
        alignment_kind: AlignmentKind::Automatic,
        // Static constant initiator `"HDR:"` gets interned at `StaticDelimId(0)`.
        initiator_prop: Some(DfdlProp::Constant(alloc::string::String::from("HDR:"))),
        // Expression terminator `{ ../end }` lowers to `DelimiterKind::Dynamic`.
        terminator_prop: DfdlProp::parse_str("{ ../end }").ok(),
        // Explicit 6-byte content length (`6 * 8 = 48` bits).
        length_kind: LengthKind::Explicit,
        length: Some(6),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    // Empty separator string normalizes to `DelimiterKind::None` (no separator scanning).
    framed_props.separator_prop = Some(DfdlProp::Constant(alloc::string::String::new()));
    let fp = FramingPlan::from_properties(&framed_props, false);
    // Verify bit-normalized skip and alignment widths.
    assert_eq!(fp.leading_skip_bits, 16);
    assert_eq!(fp.trailing_skip_bits, 8);
    assert_eq!(fp.alignment_bits, 32);
    // Offset 8 requires 24 padding bits (`32 - (8 % 32)`) to reach the 32-bit boundary.
    assert_eq!(fp.alignment_pad_bits(8), 24);
    // Verify delimiter classification and explicit bit boundary.
    assert_eq!(fp.initiator, DelimiterKind::Static(super::framing::StaticDelimId(0)));
    assert_eq!(fp.terminator, DelimiterKind::Dynamic);
    assert_eq!(fp.separator, DelimiterKind::None);
    assert_eq!(fp.content_boundary, ContentBoundary::FixedBits(48));
    assert_eq!(fp.explicit_bits(), Some(48));
    // Multi-unit alignment + skips + delimiters all trigger `implies_representation()`.
    assert!(fp.implies_representation());
    assert!(!fp.has_no_delimiter_or_skip_framing());

    // 3. Explicit `choiceLength` in bytes lowers to `FixedBits(bytes * 8)`.
    // Passing `is_choice = true` instructs `FramingPlan` to inspect `choice_length_kind` and `choice_length`.
    let choice_props = ResolvedProperties {
        choice_length_kind: LengthKind::Explicit,
        choice_length: Some(5),
        ..Default::default()
    };
    let ch_fp = FramingPlan::from_properties(&choice_props, true);
    assert_eq!(ch_fp.content_boundary, ContentBoundary::FixedBits(40));
    assert_eq!(ch_fp.explicit_bits(), Some(40));

    // 4. Characters / expression / manual alignment.
    // Under `AlignmentKind::Manual`, automatic implicit alignment padding is suppressed,
    // while `lengthUnits="characters"` keeps `ContentBoundary::FixedChars(4)` because byte width
    // depends on the runtime/fixed character encoding.
    let char_props = ResolvedProperties {
        alignment: 16,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Characters,
        ..Default::default()
    };
    let char_fp = FramingPlan::from_properties(&char_props, false);
    assert_eq!(char_fp.content_boundary, ContentBoundary::FixedChars(4));
    // Manual alignment emits 0 pad bits and is offset-invariant, though `is_aligned` checks bit modulo.
    assert_eq!(char_fp.alignment_pad_bits(3), 0);
    assert!(char_fp.is_offset_invariant_aligned());
    assert!(!char_fp.is_aligned(4));
    assert!(char_fp.is_aligned(32));
}

/// Verifies `ChoicePlan` parse dispatch table construction (`choiceDispatchKey`,
/// `choiceBranchKey`, `choiceBranchKeyRanges` with DFDL `%SP;` entities), UPA unparse
/// branch matching across hidden-group-skipping sequences, and empty-branch detection.
///
/// # Scenarios Covered
///
/// - Direct key lookup for literal `"1"`, `%SP;` (`" "`), and inclusive integer ranges
///   (`10..=20`, `30..=35`), returning `None` for unmapped keys (`"25"`).
/// - Unique unparse branch selection for `a` and `b`.
/// - Unparse UPA ambiguity (`ChoiceUnparseMatch::Ambiguous`) when a sequence branch skips
///   a leading hidden element (`is_hidden = true`) and exposes the same visible element
///   QName (`dup`) as a preceding branch.
/// - `default_empty_branch` and `can_be_empty_on_unparse` propagation for defaulted optional terms.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL string literal `%SP;` entity)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden groups skipped in infoset matching)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice dispatch keys, ranges & unparse selection)
#[test]
fn test_gate2_choice_plan_parse_dispatch_and_unparse_upa_and_empty_branch() {
    // Arrange: branch `a` accepts keys `"1"` and `" "` (`%SP;`).
    let mut b1_props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };
    // Whitespace-separated list of branch keys; `%SP;` decodes to ASCII space `' '` during dispatch.
    b1_props.choice_branch_key = Some(alloc::string::String::from("1 %SP;"));
    // Branch `b` accepts integer key ranges `[10, 20]` and `[30, 35]` (inclusive `(min, max)` pairs).
    let mut b2_props = b1_props.clone();
    b2_props.choice_branch_key = None;
    b2_props.choice_branch_key_ranges = Some(alloc::string::String::from("10 20 30 35"));
    // Hidden element `h` is skipped during infoset-driven unparse UPA matching.
    let mut b3_props = ResolvedProperties {
        is_hidden: true,
        ..Default::default()
    };
    b3_props.choice_branch_key = Some(alloc::string::String::from("2"));

    // Instantiate leaf branches `a`, `b`, and hidden element `h` (`NodeId(0..=2)`).
    // Branch `a` and `b` carry distinct QNames and branch keys so dispatch/UPA checks separate them.
    let e_a = simple_elem_term(0, "a", DfdlSimpleType::Int, 1, Some(1), false, b1_props);
    let e_b = simple_elem_term(1, "b", DfdlSimpleType::Int, 1, Some(1), false, b2_props);
    // Construct hidden helper element `h` referenced through an enclosing hidden `GroupRef`.
    let hidden_def = CompiledTerm {
        id: NodeId(2),
        name: QName::local("h"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("h"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            // Optional hidden element: omitted from infoset, so unparse skips it when matching branch QNames.
            // Setting `min_occurs = 0` lets choice-unparse UPA checks exclude this hidden branch safely.
            min_occurs: 0,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(b3_props),
    };
    // Visible optional/defaulted branch that matches `QName("dup")` and can be empty on unparse.
    // Unparse UPA inspects this element's first visible QName and default-empty eligibility.
    let dup_opt = CompiledTerm {
        id: NodeId(3),
        name: QName::local("dup"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("dup"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 0,
            max_occurs: Some(1),
            is_nillable: false,
            // Default value allows synthesizing an infoset-absent occurrence when selected as empty branch.
            // Without a default, an optional scalar cannot satisfy a choice branch with zero infoset items.
            default_value: Some(DfdlValue::Int(7)),
        }),
        // Assign distinct dispatch key `"dup1"` while keeping identical QName `"dup"` to trigger UPA collision.
        properties: alloc::sync::Arc::new(ResolvedProperties {
            choice_branch_key: Some(alloc::string::String::from("dup1")),
            ..Default::default()
        }),
    };
    // Sequence branch starts with hidden `NodeId(2)` followed by `dup_opt` (`NodeId(3)`),
    // exposing `"dup"` as its first visible infoset element during unparse UPA analysis.
    // Hidden prefixes must be skipped transparently when computing a branch's leading QName set.
    let dup_seq = CompiledTerm {
        id: NodeId(4),
        name: QName::local("dup_seq"),
        // Ordered sequence combining hidden member `NodeId(2)` with visible `NodeId(3)`.
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(2), NodeId(3)],
        }),
        // Assign distinct parse key `"dup2"` so parse dispatch is unambiguous while unparse QName collides.
        properties: alloc::sync::Arc::new(ResolvedProperties {
            sequence_kind: SequenceKind::Ordered,
            choice_branch_key: Some(alloc::string::String::from("dup2")),
            ..Default::default()
        }),
    };

    // Enclosing choice with dynamic dispatch expression `{ ../tag }`.
    // Direct dispatch skips speculative branch backtracking by looking up `choiceBranchKey` values.
    let choice_props = ResolvedProperties {
        choice_dispatch_key: Some(alloc::string::String::from("{ ../tag }")),
        ..Default::default()
    };
    // Compose the choice across direct elements (`0`, `1`), hidden wrapper (`3`), and nested group (`4`).
    let ch = CompiledTerm {
        id: NodeId(5),
        name: QName::local("ch"),
        kind: TermKind::Choice(CompiledChoice {
            branches: vec![NodeId(0), NodeId(1), NodeId(3), NodeId(4)],
        }),
        properties: alloc::sync::Arc::new(choice_props),
    };

    // Act: lower choice schema and retrieve its `ChoicePlan`.
    // Choice lowering builds both the parse dispatch table and unparse UPA QName map.
    let sem = SemanticSchema::lower(&[e_a, e_b, hidden_def, dup_opt, dup_seq, ch]);
    let cp = sem.choice_plan(NodeId(5)).expect("choice plan");

    // Assert: Direct dispatch resolves literal tokens, entity-decoded spaces, and numeric ranges.
    // Confirm `ChoiceDispatchKey` expression switched the choice into `Direct` mode.
    assert!(matches!(cp.parse_dispatch, ChoiceParseDispatch::Direct { .. }));
    // Exact string key `"1"` and DFDL entity `%SP;` (`" "`) both resolve to `NodeId(0)`.
    assert_eq!(cp.lookup_dispatch_key("1"), Some(NodeId(0)));
    assert_eq!(cp.lookup_dispatch_key(" "), Some(NodeId(0)));
    // `15` lies inside `[10..=20]`; `35` hits inclusive upper bound of `[30..=35]`; `25` misses both.
    // Verify integer-range lookup accepts interior and boundary values while rejecting gaps.
    assert_eq!(cp.lookup_dispatch_key("15"), Some(NodeId(1)));
    assert_eq!(cp.lookup_dispatch_key("35"), Some(NodeId(1)));
    assert_eq!(cp.lookup_dispatch_key("25"), None);

    // Assert: unique unparse branch selection for `a` and `b`.
    // Local QName `"a"` maps unambiguously to branch `NodeId(0)`.
    assert_eq!(
        cp.select_unparse_branch(&QName::local("a")),
        Some(ChoiceUnparseMatch::Unique(NodeId(0)))
    );
    // Local QName `"b"` maps unambiguously to branch `NodeId(1)`.
    assert_eq!(
        cp.select_unparse_branch(&QName::local("b")),
        Some(ChoiceUnparseMatch::Unique(NodeId(1)))
    );
    // Both branch `NodeId(3)` and `NodeId(4)` (after skipping hidden `NodeId(2)`) start with `"dup"` -> UPA Ambiguous!
    // Unparse reports ambiguity pointing to the first matching branch in declaration order (`NodeId(3)`).
    assert_eq!(
        cp.select_unparse_branch(&QName::local("dup")),
        Some(ChoiceUnparseMatch::Ambiguous {
            first_branch: NodeId(3),
        })
    );
    // Assert: defaulted optional branch `NodeId(3)` is chosen as `default_empty_branch`,
    // and both `NodeId(3)` and its enclosing sequence `NodeId(4)` report `can_be_empty_on_unparse`.
    // Empty-branch fallback enables unparse when no branch element appears in the infoset.
    assert_eq!(cp.default_empty_branch, Some(NodeId(3)));
    assert!(sem.term_analysis(NodeId(3)).unwrap().can_be_empty_on_unparse);
    assert!(sem.term_analysis(NodeId(4)).unwrap().can_be_empty_on_unparse);
}

/// Verifies `GroupRef` chain normalization (`ResolvedGroupRef`) and extended
/// `PhysicalCodecPlan` variants (`TextNumber`, `TextBoolean`, `TextCalendar`, `RepType`).
///
/// # Scenarios Covered
///
/// - 2-hop transparent `GroupRef` chain (`g2 -> g1 -> leaf`) collapses to `ultimate_target = NodeId(0)`,
///   `is_transparent = true`, and `chain_depth = 2`.
/// - Adding a 3rd hop (`g3`) with `is_hidden = true` and `leading_skip = 1` sets
///   `is_transparent = false`, `chain_is_hidden = true`, and `chain_depth = 3`.
/// - `TextNumberRep::Zoned` with `TextTrimKind::Head` lowers to `TextNumber` (`base = 10, signed = true`).
/// - Text `Boolean` and `Date` lower to `TextBoolean` and `TextCalendar`.
/// - `dfdlx:repType` on a `String` logical type with `UnsignedByte` representation lowers to
///   `PhysicalCodecPlan::RepType` whose `effective_representation()` reflects the `repType` (`Binary`).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Zoned text numbers)
/// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (Text booleans)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Text calendars)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden group references)
#[test]
fn test_gate2_group_ref_normalization_and_extended_codecs() {
    // Transparent 2-hop GroupRef chain: `g2 (2) -> g1 (1) -> leaf (0)` using identical clean properties.
    // A transparent `GroupRef` carries no framing/skip/delimiter/hidden overrides, allowing the
    // runtime engine to dispatch straight to `ultimate_target` without pushing framing state.
    // Baseline clean properties with 1-bit alignment and implicit binary int encoding.
    let clean = ResolvedProperties {
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        length_kind: LengthKind::Implicit,
        representation: Representation::Binary,
        ..Default::default()
    };
    // Leaf scalar element `NodeId(0)` terminating the `GroupRef` chain.
    let leaf = simple_elem_term(0, "leaf", DfdlSimpleType::Int, 1, Some(1), false, clean.clone());
    // First hop `g1 -> leaf` with no hidden/framing overrides.
    // Wraps `NodeId(0)` cleanly with default bit framing so transparency holds.
    let gref1 = CompiledTerm {
        id: NodeId(1),
        name: QName::local("g1"),
        kind: TermKind::GroupRef(NodeId(0)),
        properties: alloc::sync::Arc::new(clean.clone()),
    };
    // Second hop `g2 -> g1` with no hidden/framing overrides (`is_transparent = true`).
    // Chaining a second transparent group ref verifies transitive depth normalization (`depth = 2`).
    let gref2 = CompiledTerm {
        id: NodeId(2),
        name: QName::local("g2"),
        kind: TermKind::GroupRef(NodeId(1)),
        properties: alloc::sync::Arc::new(clean.clone()),
    };
    // Third hop `g3 -> g2` adds `is_hidden = true` and `leading_skip = 1 byte` -> NOT transparent.
    // Note that setting `alignment_units = Bytes` scales `leading_skip = 1` to 8 bits.
    let non_trans = CompiledTerm {
        id: NodeId(3),
        name: QName::local("g3"),
        kind: TermKind::GroupRef(NodeId(2)),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            // Setting `is_hidden` and `leading_skip` prevents runtime elision of this wrapper hop.
            is_hidden: true,
            leading_skip: 1,
            alignment_units: AlignmentUnits::Bytes,
            ..clean.clone()
        }),
    };

    // Act & Assert: verify 2-hop transparent vs. 3-hop non-transparent hidden `GroupRef` plans.
    // Semantic lowering resolves multi-hop `GroupRef` chains into flattened `ResolvedGroupRef` descriptors.
    let sem = SemanticSchema::lower(&[leaf, gref1, gref2, non_trans]);
    let g2 = sem.group_ref_plan(NodeId(2)).unwrap();
    // `g2` points directly to `g1` (1), collapses transitively to `leaf` (0), is transparent, depth 2.
    // Immediate target preserves single-step link; ultimate target short-circuits through `g1`.
    assert_eq!(g2.immediate_target, NodeId(1));
    assert_eq!(g2.ultimate_target, NodeId(0));
    // No hidden flag or skip/framing delta along `g2 -> g1`, so `is_transparent` holds.
    assert!(g2.is_transparent);
    // Neither `g2` nor `g1` enables `is_hidden`, so `chain_is_hidden` remains false at depth 2.
    assert!(!g2.chain_is_hidden);
    assert_eq!(g2.chain_depth, 2);

    // `g3` inherits hidden flag (`chain_is_hidden = true`), has `leadingSkip` -> `!is_transparent`, depth 3.
    // Any non-default framing or hidden annotation breaks transparency so runtime enters framing wrapper.
    let g3 = sem.group_ref_plan(NodeId(3)).unwrap();
    // Non-transparent wrapper preserves its skip framing and hidden-subtree suppression.
    assert!(!g3.is_transparent);
    assert!(g3.chain_is_hidden);
    // Total hop count `g3 -> g2 -> g1 -> leaf` equals 3.
    assert_eq!(g3.chain_depth, 3);
    // Transitive target still resolves past `g2 -> g1` straight to `leaf` (`NodeId(0)`).
    assert_eq!(g3.ultimate_target, NodeId(0));

    // Extended `PhysicalCodecPlan` text + `repType` variants:
    // 1. Zoned decimal text integer (`TextNumberRep::Zoned`, head trim, base 10, signed `Int`).
    // Zoned numbers store trailing sign overpunched on the last digit byte (IBM COBOL/EBCDIC heritage).
    let zoned_props = ResolvedProperties {
        representation: Representation::Text,
        text_number_rep: TextNumberRep::Zoned,
        text_trim_kind: TextTrimKind::Head,
        ..Default::default()
    };
    // Verify text `xs:int` with `TextNumberRep::Zoned` preserves radix, sign, and head trim mode.
    assert!(matches!(
        PhysicalCodecPlan::from_simple_type(DfdlSimpleType::Int, &zoned_props),
        PhysicalCodecPlan::TextNumber {
            simple_type: DfdlSimpleType::Int,
            rep: TextNumberRep::Zoned,
            base: 10,
            signed: true,
            trim_kind: TextTrimKind::Head,
            ..
        }
    ));

    // 2. Text boolean (`TextBoolean`).
    // Text booleans format/parse using `textBooleanTrueRep` and `textBooleanFalseRep` tokens.
    let bool_props = ResolvedProperties {
        representation: Representation::Text,
        ..Default::default()
    };
    // Verify text `xs:boolean` classifies into `PhysicalCodecPlan::TextBoolean`.
    assert!(matches!(
        PhysicalCodecPlan::from_simple_type(DfdlSimpleType::Boolean, &bool_props),
        PhysicalCodecPlan::TextBoolean { .. }
    ));

    // 3. Text calendar (`TextCalendar` for `xs:date`).
    // Calendar types (`xs:date`, `xs:time`, `xs:dateTime`) use ICU/DFDL pattern rules under text rep.
    let cal_props = ResolvedProperties {
        representation: Representation::Text,
        ..Default::default()
    };
    // Verify text `xs:date` classifies into `PhysicalCodecPlan::TextCalendar`.
    assert!(matches!(
        PhysicalCodecPlan::from_simple_type(DfdlSimpleType::Date, &cal_props),
        PhysicalCodecPlan::TextCalendar {
            simple_type: DfdlSimpleType::Date,
            ..
        }
    ));

    // 4. `dfdlx:repType` maps logical `xs:string` ("ON") <-> binary `xs:unsignedByte` (`1`).
    // Even though `xs:string` normally forces `Representation::Text`, `repType` delegates
    // physical wire encoding to `rep_simple_type` (`UnsignedByte` -> `Representation::Binary`).
    let mut rep_props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };
    // Attach Daffodil `repType` QName, its underlying simple type, and discrete enum mapping pair.
    rep_props.ext_mut().rep_type = Some(alloc::string::String::from("tns:u8"));
    rep_props.ext_mut().rep_simple_type = Some(DfdlSimpleType::UnsignedByte);
    rep_props
        .facets
        .rep_values
        .push((alloc::string::String::from("ON"), alloc::string::String::from("1")));
    let rep_plan = PhysicalCodecPlan::from_simple_type(DfdlSimpleType::String, &rep_props);
    // Effective representation follows the physical `repType` (`Binary`), not `xs:string`'s `Text`.
    // Downstream framing and alignment consult `effective_representation()` rather than logical XSD type.
    assert_eq!(rep_plan.effective_representation(), Representation::Binary);
    // Verify the compiled plan preserves both `logical_type` and resolved `rep_simple_type`.
    assert!(matches!(
        rep_plan,
        PhysicalCodecPlan::RepType {
            logical_type: DfdlSimpleType::String,
            rep_simple_type: Some(DfdlSimpleType::UnsignedByte),
            ..
        }
    ));
}

/// Exhaustively verifies the DFDL §14.2.1 `separator_obligation` decision matrix across
/// all `OccurrenceReprState`, `SeparatorPosition`, `SeparatorSuppressionPolicy`, and
/// `SeparatorContext` combinations.
///
/// # Matrix Invariants Verified
///
/// - `Never`: emits for all states except `NonRepresented` (which always suppresses).
/// - `RepresentedNonEmpty`: always emits under every policy and position.
/// - `NonRepresented`: always suppresses under every policy and position.
/// - `Absent`: suppresses under `AnyEmpty`, `TrailingEmpty`, and `TrailingEmptyStrict`.
/// - `RepresentedEmpty` (optional): suppresses under `AnyEmpty`, emits when non-trailing
///   under `TrailingEmpty`/`TrailingEmptyStrict`, and suppresses when trailing.
/// - `RepresentedEmpty` (required): emits under `AnyEmpty` for `Prefix`/`Infix`, but
///   suppresses under `AnyEmpty` + `Postfix` when `is_non_nil_complex_empty = true`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence separators & suppression policies)
#[test]
fn test_separator_obligation_matrix() {
    use OccurrenceReprState::{Absent, NonRepresented, RepresentedEmpty, RepresentedNonEmpty};
    use SeparatorObligation::{Emit, Suppress};
    use SeparatorPosition::{Infix, Postfix, Prefix};
    use SeparatorSuppressionPolicy::{AnyEmpty, Never, TrailingEmpty, TrailingEmptyStrict};

    // Sweep full Cartesian product for universal invariants (`Never`, `RepresentedNonEmpty`, `NonRepresented`).
    // Total sweep: 4 states * 3 positions * 2 required * 2 trailing * 2 complex-empty = 96 combinations.
    for &state in &[Absent, NonRepresented, RepresentedEmpty, RepresentedNonEmpty] {
        // Test all three delimiter attachment positions (`Prefix`, `Infix`, `Postfix`).
        for &pos in &[Prefix, Infix, Postfix] {
            // Test optional vs. required member occurrence semantics.
            for &is_required in &[false, true] {
                // Test interior vs. sequence-trailing member placement.
                for &is_trailing in &[false, true] {
                    // Test simple/nil vs. zero-byte non-nil complex empty element handling.
                    for &is_non_nil_complex_empty in &[false, true] {
                        let ctx = SeparatorContext {
                            // Required (`minOccurs > 0`) vs. optional (`minOccurs == 0`) slot.
                            is_required,
                            // Whether no subsequent represented member can follow in this sequence.
                            is_trailing,
                            // Distinguishes empty simple/nil values from zero-byte non-nil complex models.
                            is_non_nil_complex_empty,
                        };
                        // `Never` suppresses only non-represented occurrences (e.g. pure IVC);
                        // even absent or empty occurrences receive a separator slot under `Never`.
                        let expected_never = if state == NonRepresented { Suppress } else { Emit };
                        // Under `Never`, all represented or absent occurrences require a separator slot.
                        assert_eq!(separator_obligation(state, ctx, Never, pos), expected_never);
                        // Non-empty represented occurrences always require a separator regardless of policy.
                        // `AnyEmpty` emits whenever an occurrence carries non-empty physical content.
                        assert_eq!(
                            separator_obligation(RepresentedNonEmpty, ctx, AnyEmpty, pos),
                            Emit
                        );
                        // `TrailingEmpty` emits for every non-empty represented occurrence.
                        assert_eq!(
                            separator_obligation(RepresentedNonEmpty, ctx, TrailingEmpty, pos),
                            Emit
                        );
                        // `TrailingEmptyStrict` likewise emits for every non-empty represented occurrence.
                        assert_eq!(
                            separator_obligation(RepresentedNonEmpty, ctx, TrailingEmptyStrict, pos),
                            Emit
                        );
                        // Non-represented occurrences never emit a separator under any suppression policy.
                        // Non-represented occurrences (e.g. pure `dfdl:inputValueCalc`) have no wire slot and never emit.
                        // `AnyEmpty`, `TrailingEmpty`, and `TrailingEmptyStrict` all agree on `Suppress`.
                        assert_eq!(separator_obligation(NonRepresented, ctx, AnyEmpty, pos), Suppress);
                        // Confirm `TrailingEmpty` suppresses non-represented items across all positions.
                        assert_eq!(
                            separator_obligation(NonRepresented, ctx, TrailingEmpty, pos),
                            Suppress
                        );
                        // Confirm `TrailingEmptyStrict` likewise suppresses non-represented items.
                        assert_eq!(
                            separator_obligation(NonRepresented, ctx, TrailingEmptyStrict, pos),
                            Suppress
                        );
                    }
                }
            }
        }
    }

    // Absent occurrences always suppress separators under all suppression-enabled policies,
    // even when `is_required` and `is_non_nil_complex_empty` are set.
    for &policy in &[AnyEmpty, TrailingEmpty, TrailingEmptyStrict] {
        // Check `Prefix`, `Infix`, and `Postfix` separator positions for absent items.
        for &pos in &[Prefix, Infix, Postfix] {
            // Default context (optional, non-trailing) -> Suppress.
            // Absent occurrences never occupy a wire slot under suppression-enabled policies.
            assert_eq!(
                separator_obligation(Absent, SeparatorContext::default(), policy, pos),
                Suppress
            );
            // Required complex-empty context with Absent state -> still Suppress.
            // Absence always dominates required/complex-empty flags outside `Never`.
            assert_eq!(
                separator_obligation(
                    // Missing occurrence (`Absent`).
                    Absent,
                    SeparatorContext {
                        // Required flag alone never emits for an absent occurrence under suppression policies.
                        is_required: true,
                        // Non-trailing position still suppresses when occurrence itself is `Absent`.
                        is_trailing: false,
                        // Complex-empty flag has no effect when occurrence did not instantiate.
                        is_non_nil_complex_empty: true,
                    },
                    policy,
                    pos
                ),
                Suppress
            );
        }
    }

    // Optional `RepresentedEmpty` elements: suppressed under `AnyEmpty` and when trailing under `TrailingEmpty*`.
    // Define non-trailing and trailing optional simple contexts for position sweep.
    let opt_non_trailing = SeparatorContext {
        // Optional element inside sequence body (more items follow).
        is_required: false,
        is_trailing: false,
        is_non_nil_complex_empty: false,
    };
    let opt_trailing = SeparatorContext {
        // Optional element at the end of sequence (no represented sibling follows).
        is_required: false,
        is_trailing: true,
        is_non_nil_complex_empty: false,
    };
    for &pos in &[Prefix, Infix, Postfix] {
        // `AnyEmpty` suppresses every empty optional occurrence regardless of trailing position.
        // Verify both non-trailing and trailing empty occurrences return `Suppress` under `AnyEmpty`.
        assert_eq!(
            // Optional interior empty occurrence under `AnyEmpty` -> `Suppress`.
            separator_obligation(RepresentedEmpty, opt_non_trailing, AnyEmpty, pos),
            Suppress
        );
        assert_eq!(
            // Optional trailing empty occurrence under `AnyEmpty` -> `Suppress`.
            separator_obligation(RepresentedEmpty, opt_trailing, AnyEmpty, pos),
            Suppress
        );
        // `TrailingEmpty` and `TrailingEmptyStrict` emit for non-trailing empty occurrences...
        // Interior empty optional items preserve positional separator slots so subsequent items align.
        assert_eq!(
            // Optional interior empty occurrence under `TrailingEmpty` -> `Emit`.
            separator_obligation(RepresentedEmpty, opt_non_trailing, TrailingEmpty, pos),
            Emit
        );
        assert_eq!(
            // Optional interior empty occurrence under `TrailingEmptyStrict` -> `Emit`.
            separator_obligation(RepresentedEmpty, opt_non_trailing, TrailingEmptyStrict, pos),
            Emit
        );
        // ...and suppress once the empty occurrence is trailing.
        // Trailing optional empty items omit redundant separators at the end of the sequence.
        assert_eq!(
            // Optional trailing empty occurrence under `TrailingEmpty` -> `Suppress`.
            separator_obligation(RepresentedEmpty, opt_trailing, TrailingEmpty, pos),
            Suppress
        );
        assert_eq!(
            // Optional trailing empty occurrence under `TrailingEmptyStrict` -> `Suppress`.
            separator_obligation(RepresentedEmpty, opt_trailing, TrailingEmptyStrict, pos),
            Suppress
        );
    }

    // Required `RepresentedEmpty`: `AnyEmpty` + `Postfix` suppresses non-nil complex empty elements.
    // DFDL §14.2.1 specifies that a required empty simple/nillable element receives a separator under
    // `AnyEmpty` + `Postfix`, whereas a non-nil complex element whose children produced 0 bytes does not.
    // Build contrasting required-trailing contexts differing only in `is_non_nil_complex_empty`.
    let req_plain = SeparatorContext {
        // Required trailing simple or nilled empty occurrence -> keeps Postfix separator under `AnyEmpty`.
        is_required: true,
        is_trailing: true,
        is_non_nil_complex_empty: false,
    };
    let req_complex_empty = SeparatorContext {
        // Required trailing non-nil complex element with 0 content bytes -> suppresses Postfix separator.
        is_required: true,
        is_trailing: true,
        is_non_nil_complex_empty: true,
    };
    // `Prefix` and `Infix` emit for both plain and complex-empty required elements under `AnyEmpty`.
    // Prefix separators precede content regardless of whether a required element turns out empty.
    assert_eq!(separator_obligation(RepresentedEmpty, req_plain, AnyEmpty, Prefix), Emit);
    assert_eq!(
        separator_obligation(RepresentedEmpty, req_complex_empty, AnyEmpty, Prefix),
        Emit
    );
    // Infix separators likewise remain mandatory for required elements even when empty.
    assert_eq!(separator_obligation(RepresentedEmpty, req_plain, AnyEmpty, Infix), Emit);
    assert_eq!(
        separator_obligation(RepresentedEmpty, req_complex_empty, AnyEmpty, Infix),
        Emit
    );
    // `Postfix` under `AnyEmpty` emits for simple/nillable empty, but suppresses non-nil complex empty.
    // Simple/nillable required elements retain a trailing separator slot under `AnyEmpty`.
    assert_eq!(separator_obligation(RepresentedEmpty, req_plain, AnyEmpty, Postfix), Emit);
    // Non-nil complex element producing zero child bytes suppresses its postfix separator.
    assert_eq!(
        separator_obligation(RepresentedEmpty, req_complex_empty, AnyEmpty, Postfix),
        Suppress
    );
    // `Postfix` under `TrailingEmpty` emits for required trailing empty occurrences.
    // Required occurrences under `TrailingEmpty` preserve their trailing separator slot.
    assert_eq!(
        separator_obligation(RepresentedEmpty, req_plain, TrailingEmpty, Postfix),
        Emit
    );
}

/// Verifies `OccurrencePlan::lower` and `SequencePlan` metadata lowering across parsed arrays,
/// default/nil synthesis precedence, empty statement sequences, sibling-name occurrence caps,
/// and trailing infix separator suppression.
///
/// # Scenarios Covered
///
/// - Parsed array (`occursCountKind="parsed"`, `0..=3`) with `discriminator` and `%ES; %NIL;`
///   sets `has_eof_statements`, `nillable_allows_empty_at_eof`, and `DefaultSynthesisKind::Value`
///   (default value takes precedence over `useNilForDefault`).
/// - Nillable optional element without `default_value` and `useNilForDefault = true` yields
///   `DefaultSynthesisKind::Nil`.
/// - Sequence with `separator=","`, `separatorPosition="infix"`, `separatorSuppressionPolicy="never"`
///   tracks `sibling_name_cap` across same-QName siblings (`"dup"`), reserves a separator slot
///   for an empty non-hidden statement sequence, and sets `drop_trailing_infix_sep` on the last member.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (`default` vs. `useNilForDefault`)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Infix separators & empty sequences)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays & `occursCountKind="parsed"`)
#[test]
fn test_occurrence_plan_and_sequence_plan_lowering() {
    // Arrange: parsed array `dup` (`minOccurs = 0`, `maxOccurs = 3`) with explicit default `"dflt"`,
    // `useNilForDefault = true`, `nilValue = "%ES; %NIL;"`, and expression discriminator `{fn:true()}`.
    let scalar_def_props = ResolvedProperties {
        nil_value_prop: Some(DfdlProp::Constant(alloc::string::String::from("%ES; %NIL;"))),
        discriminator: Some(alloc::string::String::from("{fn:true()}")),
        ..Default::default()
    };

    // Optional parsed string array `[0..=3]` that is also nillable.
    let mut parsed_elem = simple_elem_term(
        // Allocate `NodeId(0)` for array `"dup"`.
        0,
        "dup",
        // Parsed string elements allow default synthesis and empty-nil detection.
        DfdlSimpleType::String,
        // Minimum 0 occurrences, maximum 3 occurrences (bounded parsed array).
        0,
        Some(3),
        // Nillable element enables `%ES; %NIL;` nil matching at EOF.
        true,
        scalar_def_props,
    );
    // Attach default value `"dflt"` on the `CompiledElement`.
    if let TermKind::Element(ref mut el) = parsed_elem.kind {
        // Explicit XSD default value must override `dfdl:useNilForDefault="true"`.
        el.default_value = Some(DfdlValue::String(alloc::string::String::from("dflt")));
    }
    // Mark `occursCountKind = Parsed` and `useNilForDefault = true`.
    let parsed_props = alloc::sync::Arc::make_mut(&mut parsed_elem.properties);
    // `Parsed` relies on speculative parser attempts rather than fixed count or expression.
    parsed_props.occurs_count_kind = OccursCountKind::Parsed;
    // Also flip `useNilForDefault` to verify `default_value` wins per DFDL §9.4.
    parsed_props.ext_mut().use_nil_for_default = true;

    let TermKind::Element(ref parsed_elem_ir) = parsed_elem.kind else {
        panic!("expected element term");
    };
    // Lower `OccurrencePlan` directly and assert parsed-array, EOF-statement, and default-synthesis flags.
    let occ_val = OccurrencePlan::lower(&parsed_elem, parsed_elem_ir, false);
    // Array flags: `is_array = (max != Some(1))`, `is_parsed = (OccursCountKind::Parsed)`.
    // Confirms array cardinality classification distinguishes arrays from scalars (`max == Some(1)`).
    assert!(occ_val.is_array);
    assert!(!occ_val.is_scalar);
    // Confirm parsed occurrence mode without stop-value sentinel and with simple text/scalar rep.
    assert!(occ_val.is_parsed);
    assert!(!occ_val.is_stop_value);
    assert!(occ_val.is_simple_repr);
    // Presence of discriminator allows EOF statement evaluation; `%ES;` allows empty nil match at EOF.
    // Prevents premature EOF abort before evaluating attached discriminators or empty-nil alternatives.
    assert!(occ_val.has_eof_statements);
    assert!(occ_val.nillable_allows_empty_at_eof);
    // DFDL §9.4 precedence: explicit `default` value wins over `useNilForDefault` (`DefaultSynthesisKind::Value`).
    assert_eq!(occ_val.default_synthesis, DefaultSynthesisKind::Value);

    // Arrange: nillable optional scalar (`0..=1`) without default value -> synthesizes `Nil` when `useNilForDefault=true`.
    let mut nil_props = ResolvedProperties::default();
    nil_props.ext_mut().use_nil_for_default = true;
    // `opt` (`NodeId(1)`) has `default_value = None`, so missing elements synthesize `Nil`.
    let nil_elem = simple_elem_term(1, "opt", DfdlSimpleType::Int, 0, Some(1), true, nil_props);

    // Arrange: trailing required scalar sharing QName `"dup"` with `parsed_elem`.
    // Sharing a QName across non-adjacent sequence members triggers `sibling_name_cap` tracking
    // so unparsing the first array stops before consuming the trailing scalar's infoset node.
    let trailing_scalar_props = ResolvedProperties {
        // Trailing `"dup"` scalar uses implicit occurrence count `1..1`.
        occurs_count_kind: OccursCountKind::Implicit,
        ..Default::default()
    };
    let trailing_elem = simple_elem_term(
        // Allocate `NodeId(2)` with duplicate local name `"dup"` after gap `emptyStmt`.
        2,
        "dup",
        DfdlSimpleType::Int,
        // Mandatory scalar `[1..1]`, non-nillable.
        1,
        Some(1),
        false,
        trailing_scalar_props,
    );

    // Arrange: empty non-hidden statement-only sequence (`members: []`).
    // Under `SeparatorSuppressionPolicy::Never`, an empty non-hidden sequence still occupies a separator slot.
    let empty_stmt_seq = CompiledTerm {
        // Statement-only group `NodeId(3)` with zero child members.
        id: NodeId(3),
        name: QName::local("emptyStmt"),
        kind: TermKind::Sequence(CompiledSequence { members: vec![] }),
        properties: alloc::sync::Arc::new(ResolvedProperties::default()),
    };

    // Arrange: outer infix comma-separated sequence under `separatorSuppressionPolicy="never"`.
    // Combine `[parsed_elem(0), empty_stmt_seq(3), trailing_elem(2)]` to test cap and slot computation together.
    let seq_props = ResolvedProperties {
        // Static comma `,` delimiter inserted between represented sequence members.
        separator_prop: Some(DfdlProp::Constant(alloc::string::String::from(","))),
        // Infix delimiter sits strictly between adjacent represented/slotted members.
        separator_position: SeparatorPosition::Infix,
        // `Never` assigns separator slots even to empty statement-only group `emptyStmt`.
        separator_suppression_policy: SeparatorSuppressionPolicy::Never,
        ..Default::default()
    };
    let root_seq = CompiledTerm {
        // Sequence `NodeId(4)` connecting `[dup array, emptyStmt, dup scalar]`.
        id: NodeId(4),
        name: QName::local("seq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(0), NodeId(3), NodeId(2)],
        }),
        properties: alloc::sync::Arc::new(seq_props),
    };

    // Act & Assert: lower all 5 terms and inspect `OccurrencePlan` and `SequencePlan` member flags.
    let sem = SemanticSchema::lower(&[parsed_elem, nil_elem, trailing_elem, empty_stmt_seq, root_seq]);
    // Without explicit default value, `useNilForDefault = true` selects `DefaultSynthesisKind::Nil`.
    assert_eq!(
        sem.occurrence_plan(NodeId(1)).unwrap().default_synthesis,
        DefaultSynthesisKind::Nil
    );
    let sp = sem.sequence_plan(NodeId(4)).unwrap();
    // Sequence plan records all 3 member slots and reports itself non-empty.
    assert_eq!(sp.members.len(), 3);
    assert!(!sp.is_empty_statement_sequence);
    // Member 0 (`dup`, array 0..=3) shares QName `"dup"` with trailing scalar member 2, capping sibling lookahead at 3.
    // `sibling_name_cap` reserves trailing infoset nodes so member 0 stops cleanly before member 2.
    assert_eq!(sp.members[0].sibling_name_cap, Some(3));
    // Following members exist (`NodeId(3)`, `NodeId(2)`), so member 0 expects a following separator slot.
    assert!(sp.members[0].has_following_rep_in_seq);
    assert!(sp.members[0].group_has_sep_slot);
    // Member 1 (`emptyStmt`) is empty and non-hidden, so under `Never` it reserves a separator slot.
    // Non-hidden empty group reserves an infix delimiter slot while not being a calculated IVC node.
    assert!(sp.members[1].is_empty_non_hidden_seq);
    assert!(sp.members[1].is_empty_statement_sequence);
    assert!(sp.members[1].group_has_sep_slot);
    assert!(!sp.members[1].is_non_repr_ivc);
    // Member 2 (trailing required scalar `dup`) drops any trailing infix separator and has no represented follower.
    assert!(sp.members[2].drop_trailing_infix_sep);
    assert!(!sp.members[2].has_following_rep_in_seq);
    // Standalone query on `emptyStmt` (`NodeId(3)`) also reports `is_empty_statement_sequence == true`.
    assert!(sem.sequence_plan(NodeId(3)).unwrap().is_empty_statement_sequence);
}

/// Verifies `TermExprPlan` pre-resolved variable slots (`VarSlot`), `outputValueCalc`
/// path dependency directions, transitive suspension propagation, and bit-offset sensitivity.
///
/// # Scenarios Covered
///
/// 1. Pre-resolved `VarSlot` bindings for dynamic `length` (`$dynLen`), `setVariable` (`$acc`),
///    and `newVariableInstance` (`$tmp`).
/// 2. Dependency direction and static type inference:
///    - Constant OVC `{ 42 }`: coarse `can_suspend = true`, refined `false`.
///    - Backward OVC `{ ../plain + 1 }`: `Backward` `ValueRead`, refined `false`.
///    - Forward OVC `{ dfdl:contentLength(../textBox, 'bytes') }`: `Forward` `ContentLength`,
///      `uses_length_fn = true`, refined `true`.
///    - Transitive OVC `{ ../fwdOvc + 2 }`: backward read of a suspendable OVC -> refined `true`.
/// 3. Bit-offset sensitivity (`term_content_depends_on_bit_offset`):
///    - Bit-packed manually aligned binary container (`binBox`) is offset-invariant (`false`).
///    - Container holding `>= 8`-bit text leaf (`root` -> `textBox` -> `tail`) is offset-sensitive (`true`).
/// 4. `needs_unparsed_start_bits()` is enabled because `dfdl:contentLength` is present.
///
/// # Test Schema Topology
///
/// ```text
/// root (NodeId 9) -> rootSeq (NodeId 8)
///   ├── plain    (NodeId 0): Int, len={$dynLen}, setVar($acc=10), NVI($tmp=2)
///   ├── constOvc (NodeId 1): Int, OVC={42}
///   ├── backOvc  (NodeId 2): Int, OVC={../plain + 1}
///   ├── fwdOvc   (NodeId 3): Int, OVC={dfdl:contentLength(../textBox, 'bytes')}
///   ├── chainOvc (NodeId 4): Int, OVC={../fwdOvc + 2}
///   └── textBox  (NodeId 11) -> textSeq (NodeId 10) -> tail (NodeId 5, Text 3B)
///
/// standalone binBox (NodeId 7) -> binSeq (NodeId 6) -> plain (NodeId 0)
/// ```
///
/// # Why Variable Slots & Transitive Suspensions Are Pre-Resolved
///
/// Evaluating expressions via string lookup or AST walks per element occurrence dominates
/// runtime cost, and naive OVC analysis would miss transitive forward dependencies such as
/// `chainOvc -> fwdOvc -> textBox`. Pre-resolving dense `VarSlot` handles alongside a fixed-point
/// suspension closure avoids both runtime QName hashing and out-of-order unparse corruption.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (`newVariableInstance` & `setVariable`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`outputValueCalc` forward/backward references)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:contentLength`)
#[test]
fn test_gate4_expr_plan_var_slots_and_suspension_plan() {
    use crate::expr::variables::VariableMap;
    use crate::infoset::DfdlValue;

    // Arrange: define global/local variables and resolve their dense `VarSlot` indices.
    let mut vmap = VariableMap::new();
    // Dynamic length source `$dynLen` (`4`), accumulator target `$acc` (`0`), and local `$tmp`.
    let v_len = QName::local("dynLen");
    let v_acc = QName::local("acc");
    let v_tmp = QName::local("tmp");
    // `$dynLen` defaults to 4; `$acc` defaults to 0; `$tmp` has no initial default.
    vmap.define_variable(v_len.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(4)));
    vmap.define_variable(v_acc.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(0)));
    vmap.define_variable(v_tmp.clone(), DfdlSimpleType::Int, None);

    // Pre-resolve VarSlots so we can verify TermExprPlan stores the exact slot handles.
    // Dense integer indices let the VM index variable storage directly in O(1).
    let len_slot = vmap.resolve_slot(&v_len).unwrap();
    let acc_slot = vmap.resolve_slot(&v_acc).unwrap();
    let tmp_slot = vmap.resolve_slot(&v_tmp).unwrap();

    // Node 0: `plain` (binary bit-packed int with explicit length `{$dynLen}`, `setVariable`, `newVariableInstance`)
    // Dynamic length references `$dynLen`; `setVariable` writes `$acc`; `NVI` allocates `$tmp`.
    let mut plain_props = ResolvedProperties {
        // Explicit binary representation with custom dynamic bit length.
        representation: Representation::Binary,
        // `LengthKind::Explicit` activates `length_prop` (`$dynLen`) slot binding.
        length_kind: LengthKind::Explicit,
        // Dynamic `{ $dynLen }` expression parsed into `ExprInventory` (`ExprOrigin::Length`).
        length_prop: Some(
            DfdlProp::parse_with("{ $dynLen }", |s| {
                s.parse::<usize>().map_err(|_| {
                    crate::error::DFDLError::new_static(
                        crate::error::DFDLErrorKind::SchemaDefinition,
                        "invalid usize",
                    )
                })
            })
            .unwrap(),
        ),
        // Manual alignment keeps `binBox` offset-invariant (no automatic implicit padding).
        alignment_kind: AlignmentKind::Manual,
        ..Default::default()
    };
    // Attach compiled `setVariable` (`$acc := 10`) and `newVariableInstance` (`$tmp := 2`) statements on `plain`.
    plain_props.set_variables_compiled.push((
        // Target variable `$acc`.
        v_acc.clone(),
        // Compiled literal expression AST (`10`).
        Some(crate::expr::parse_expr("10").unwrap()),
        // Source DFDL expression string retained for diagnostics.
        alloc::string::String::from("10"),
    ));
    plain_props.new_variable_instances_compiled.push((
        // Scoped variable `$tmp` active within `plain`.
        v_tmp.clone(),
        // Initializer expression AST (`2`).
        Some(crate::expr::parse_expr("2").unwrap()),
        // Source initializer string `"2"`.
        Some(alloc::string::String::from("2")),
    ));
    // Register required scalar `plain` at `NodeId(0)`.
    let plain = simple_elem_term(0, "plain", DfdlSimpleType::Int, 1, Some(1), false, plain_props);

    // Node 1: Constant OVC `{ 42 }` -> coarse analysis marks `can_suspend`, refined is `false`.
    // Coarse `TermAnalysis::can_suspend` triggers on any `outputValueCalc`, whereas refined analysis
    // inspects the AST and clears suspension because `{ 42 }` has zero path/variable reads.
    let const_ovc_props = ResolvedProperties {
        // Explicit binary int with manual alignment so framing stays bit-accurate.
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        alignment_kind: AlignmentKind::Manual,
        // Pure literal OVC expression evaluates without waiting on any infoset sibling or variable.
        output_value_calc_prop: Some(DfdlProp::parse_str("{ 42 }").unwrap()),
        ..Default::default()
    };
    // Register constant-OVC leaf at `NodeId(1)`.
    let const_ovc =
        simple_elem_term(1, "constOvc", DfdlSimpleType::Int, 1, Some(1), false, const_ovc_props);

    // Node 2: Backward OVC `{ ../plain + 1 }` referencing preceding non-OVC `plain` -> refined is `false`.
    // Because `plain` precedes `backOvc` in document order and is not itself an OVC, `../plain`
    // is already committed to the Infoset when `backOvc` unparses.
    let back_ovc_props = ResolvedProperties {
        // Binary implicit int using manual alignment so layout depends solely on declaration order.
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        alignment_kind: AlignmentKind::Manual,
        // Relative parent path reads `../plain`, which precedes `NodeId(2)` in `rootSeq`.
        output_value_calc_prop: Some(DfdlProp::parse_str("{ ../plain + 1 }").unwrap()),
        ..Default::default()
    };
    // Register backward-OVC leaf at `NodeId(2)`.
    let back_ovc =
        simple_elem_term(2, "backOvc", DfdlSimpleType::Int, 1, Some(1), false, back_ovc_props);

    // Node 3: Forward OVC `{ dfdl:contentLength(../textBox, 'bytes') }` referencing offset-sensitive
    // downstream `textBox` -> refined is `true`, and `needs_unparsed_start_bits()` becomes `true`.
    let fwd_ovc_props = ResolvedProperties {
        // Implicit binary 32-bit integer sized by downstream byte length.
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        // Manual alignment guarantees offset depends purely on declaration order.
        alignment_kind: AlignmentKind::Manual,
        // Forward reference to later sibling `../textBox` forces unparse suspension and start-bit capture.
        output_value_calc_prop: Some(
            DfdlProp::parse_str("{ dfdl:contentLength(../textBox, 'bytes') }").unwrap(),
        ),
        ..Default::default()
    };
    // Register forward-OVC leaf at `NodeId(3)`.
    let fwd_ovc =
        simple_elem_term(3, "fwdOvc", DfdlSimpleType::Int, 1, Some(1), false, fwd_ovc_props);

    // Node 4: Transitive OVC `{ ../fwdOvc + 2 }` reading backward suspendable OVC -> refined is `true`.
    // Even though `../fwdOvc` precedes `chainOvc`, `fwdOvc` is itself suspended on `textBox`, so
    // `chainOvc` must suspend transitively until `fwdOvc` resolves.
    let chain_ovc_props = ResolvedProperties {
        // Implicit binary 32-bit integer dependent on suspended sibling `fwdOvc`.
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        alignment_kind: AlignmentKind::Manual,
        // Reading an upstream OVC that itself suspends makes `chainOvc` transitively suspendable.
        output_value_calc_prop: Some(DfdlProp::parse_str("{ ../fwdOvc + 2 }").unwrap()),
        ..Default::default()
    };
    // Register transitive-OVC leaf at `NodeId(4)`.
    let chain_ovc =
        simple_elem_term(4, "chainOvc", DfdlSimpleType::Int, 1, Some(1), false, chain_ovc_props);

    // Node 5: `tail` with `Text` representation (`>= 8`-bit encoding) wrapped inside `textBox`/`textSeq`.
    // Text representation introduces byte-alignment sensitivity (`content_depends_on_bit_offset = true`).
    let tail_props = ResolvedProperties {
        // 3-character explicit text representation inside `textBox`.
        representation: Representation::Text,
        // Fixed 3-character text width (`3 * 8 = 24` bits when byte-aligned).
        length_kind: LengthKind::Explicit,
        length: Some(3),
        alignment_kind: AlignmentKind::Manual,
        ..Default::default()
    };
    // Register text leaf `tail` at `NodeId(5)`.
    let tail = simple_elem_term(5, "tail", DfdlSimpleType::Int, 1, Some(1), false, tail_props);

    // Node 6: Bit-packed binary sequence holding only bit-packed `plain` (`NodeId(0)`) -> offset-invariant.
    // Confirms binary containers without automatic alignment or text children remain bit-offset invariant.
    let bin_seq = CompiledTerm {
        // Term ID 6: purely binary container sequence.
        id: NodeId(6),
        name: QName::local("binSeq"),
        kind: TermKind::Sequence(CompiledSequence {
            // Single binary leaf `plain` (`NodeId(0)`).
            members: vec![NodeId(0)],
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            // Binary representation + manual alignment keeps bit count independent of start offset.
            representation: Representation::Binary,
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        }),
    };
    // Node 7: Complex element wrapping `binSeq` (`NodeId(6)`).
    // Inherits bit-offset invariance from `binSeq`.
    let bin_box = CompiledTerm {
        // Term ID 7: standalone wrapper proving binary subtrees stay bit-offset invariant.
        id: NodeId(7),
        name: QName::local("binBox"),
        kind: TermKind::Element(CompiledElement {
            // Complex wrapper exposing `binSeq` as a targetable container element.
            name: QName::local("binBox"),
            // Points to bit-packed `binSeq` (`NodeId(6)`).
            type_ir: CompiledType::Complex(NodeId(6)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            // Binary manual alignment preserves bit-offset invariance across wrapper boundary.
            representation: Representation::Binary,
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        }),
    };

    // Node 10/11: Text container wrapping `tail` (character-encoded) -> `content_depends_on_bit_offset = true`.
    // Sequence enclosing text element `NodeId(5)`.
    let text_seq = CompiledTerm {
        // Term ID 10: inner sequence containing text-encoded leaf `tail`.
        id: NodeId(10),
        name: QName::local("textSeq"),
        kind: TermKind::Sequence(CompiledSequence {
            // Single text leaf `tail` (`NodeId(5)`).
            members: vec![NodeId(5)],
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            // Manual alignment on container leaves byte-alignment sensitivity driven by `tail`.
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        }),
    };
    // Complex element wrapping `textSeq` (`NodeId(10)`), targeted by `fwdOvc`'s `contentLength`.
    let text_box = CompiledTerm {
        // Term ID 11: complex element measured by `dfdl:contentLength(../textBox, 'bytes')`.
        id: NodeId(11),
        name: QName::local("textBox"),
        kind: TermKind::Element(CompiledElement {
            // Forward OVC measures `dfdl:contentLength(../textBox, 'bytes')` after this element serializes.
            name: QName::local("textBox"),
            // Complex sequence wrapping text element `tail`.
            type_ir: CompiledType::Complex(NodeId(10)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            // Container inherits offset sensitivity from child `tail`.
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        }),
    };

    // Node 8/9: Root sequence & element ordering all 5 elements followed by `textBox`.
    // Document order: `plain(0) -> constOvc(1) -> backOvc(2) -> fwdOvc(3) -> chainOvc(4) -> textBox(11)`.
    // Ordering establishes backward vs. forward directionality relative to `fwdOvc`.
    let root_seq = CompiledTerm {
        // Term ID 8: sequence establishing wire ordering across all test cases.
        id: NodeId(8),
        name: QName::local("rootSeq"),
        kind: TermKind::Sequence(CompiledSequence {
            // Ordered member slice fixes document order across scalar OVC nodes and trailing `textBox`.
            members: vec![NodeId(0), NodeId(1), NodeId(2), NodeId(3), NodeId(4), NodeId(11)],
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            // Manual alignment guarantees bit positions follow declaration order without auto-skip gaps.
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        }),
    };
    // Root element `NodeId(9)` anchored as the lowering context root.
    let root = CompiledTerm {
        // Term ID 9: top-level complex document root passed to `SemanticSchema::lower_with_context`.
        id: NodeId(9),
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            // Singleton root complex element driving whole-schema context lowering.
            name: QName::local("root"),
            type_ir: CompiledType::Complex(NodeId(8)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            // Root inherits manual alignment.
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        }),
    };

    // Act: lower schema from root `NodeId(9)` with populated `VariableMap`.
    // Context-aware lowering computes compilation order, expression var slots, and suspension graph.
    let sem = SemanticSchema::lower_with_context(
        // Root entry point `NodeId(9)` (`binBox` remains unreferenced in root subtree to test standalone invariance).
        NodeId(9),
        // Complete compiled term slice (`NodeId(0..=11)`).
        &[
            plain, const_ovc, back_ovc, fwd_ovc, chain_ovc, tail, bin_seq, bin_box, root_seq,
            root, text_seq, text_box,
        ],
        // Pre-populated `VariableMap` with resolved slots for `$dynLen`, `$acc`, and `$tmp`.
        &vmap,
    );

    // 1. Pre-resolved `VarSlot` handles on `TermExprPlan`.
    // Every expression-driven slot resolves its `VarSlot` at compile time so runtime evaluation
    // indexes directly into the `VariableMap` array without QName hashing.
    let plain_ep = sem.expr_plan(NodeId(0)).unwrap();
    // Dynamic `{ $dynLen }`, `setVariable($acc)`, and `NVI($tmp)` match `VariableMap::resolve_slot`.
    // Direct length expression resolves to `$dynLen`'s slot.
    assert_eq!(plain_ep.direct_length_var, Some(len_slot));
    // Statement variable writes retain exact slot ordering matching schema declaration order.
    assert_eq!(plain_ep.set_var_slots, vec![Some(acc_slot)]);
    assert_eq!(plain_ep.nvi_var_slots, vec![Some(tmp_slot)]);

    // 2. OVC dependency direction, path kind, and static type inference.
    // Backward OVC `{ ../plain + 1 }` infers `StaticExprType::Integer` and `Backward` `ValueRead`.
    // Because `plain` (`NodeId(0)`) precedes `backOvc` (`NodeId(2)`) and is non-OVC, no suspension is needed.
    let back_deps = sem.expr_plan(NodeId(2)).unwrap().ovc_deps.as_ref().unwrap();
    // `+ 1` arithmetic guarantees an `Integer` result without runtime coercions.
    assert_eq!(back_deps.static_type, StaticExprType::Integer);
    assert!(!back_deps.has_forward_path_dep);
    // Exactly one backward `ValueRead` dependency targeting `plain` (`NodeId(0)`).
    assert_eq!(back_deps.path_refs.len(), 1);
    assert_eq!(back_deps.path_refs[0].target_nodes, vec![NodeId(0)]);
    assert_eq!(back_deps.path_refs[0].kind, PathDependencyKind::ValueRead);
    assert_eq!(back_deps.path_refs[0].direction, DependencyDirection::Backward);

    // Forward OVC records `Forward` `ContentLength` targeting `textBox` (`NodeId(11)`),
    // and marks `uses_length_fn` + `has_forward_length_dep`.
    let fwd_deps = sem.expr_plan(NodeId(3)).unwrap().ovc_deps.as_ref().unwrap();
    // Forward dependency + length function both set, forcing unparse buffer suspension and start-bit save.
    assert!(fwd_deps.has_forward_path_dep);
    assert!(fwd_deps.uses_length_fn);
    assert!(fwd_deps.has_forward_length_dep);
    // Resolved path ref points precisely to `textBox` (`NodeId(11)`) with `ContentLength` + `Forward`.
    assert_eq!(fwd_deps.path_refs[0].target_nodes, vec![NodeId(11)]);
    assert_eq!(fwd_deps.path_refs[0].kind, PathDependencyKind::ContentLength);
    assert_eq!(fwd_deps.path_refs[0].direction, DependencyDirection::Forward);

    // 3. Refined transitive suspension reachability across `constOvc`, `backOvc`, `fwdOvc`, `chainOvc`.
    // Refined suspension propagation tracks a fixed-point closure over OVC path dependencies:
    // `constOvc` and `backOvc` depend only on already-committed data -> `false`;
    // `fwdOvc` reads ahead -> `true`; `chainOvc` reads `fwdOvc` backward -> transitively `true`.
    assert!(!sem.term_can_suspend_refined(NodeId(1)), "constant OVC never suspends");
    assert!(!sem.term_can_suspend_refined(NodeId(2)), "strictly backward non-OVC never suspends");
    assert!(sem.term_can_suspend_refined(NodeId(3)), "forward OVC must suspend");
    assert!(
        sem.term_can_suspend_refined(NodeId(4)),
        "backward reader of suspendable OVC must suspend transitively"
    );
    // Transitive OVC `chainOvc` reads infoset path `../fwdOvc` only, with no variable dependencies.
    let sp_chain = sem.suspension_plan(NodeId(4)).unwrap();
    assert_eq!(sp_chain.reads_vars, vec![]);

    // 4. Bit-offset sensitivity flag (`term_content_depends_on_bit_offset`).
    // Bit-packed manual-aligned binary box `NodeId(7)` never changes length based on byte/bit offset.
    assert!(
        !sem.term_content_depends_on_bit_offset(NodeId(7)),
        "bit-packed manual-aligned binary box is offset-invariant"
    );
    // Root `NodeId(9)` encloses character-based text leaf `tail`, so its bit length can shift on alignment.
    assert!(
        sem.term_content_depends_on_bit_offset(NodeId(9)),
        "root containing 8-bit text descendant is offset-sensitive"
    );
    // Presence of `dfdl:contentLength(../textBox, 'bytes')` enables unparse start-bit recording.
    assert!(sem.needs_unparsed_start_bits());
}

/// Verifies that `unparsed_start_bits_requirement()` narrows start-bit tracking strictly
/// to schemas that invoke `dfdl:contentLength` / `dfdl:valueLength` or contain unparsed
/// dynamic expressions.
///
/// # Why This Matters
///
/// Recording `unparsed_start_bits` on every element during unparsing incurs memory and
/// bookkeeping overhead even when a schema never calls `dfdl:contentLength` or
/// `dfdl:valueLength`. Narrowing via the `Requirement` lattice (`NotRequired`, `Required`,
/// `Unknown`) avoids that overhead on schemas with OVC expressions such as `fn:count(...)`
/// while preserving soundness whenever a length function or unparsed expression is present.
///
/// # Scenarios Covered
///
/// 1. OVC `{ fn:count(../item) }` -> `Requirement::NotRequired` (`needs_unparsed_start_bits() == false`).
/// 2. OVC `{ dfdl:valueLength(../item, 'bits') }` -> `Requirement::Required`.
/// 3. Unparseable dynamic OVC `{ 1 + }` -> conservatively `Requirement::Unknown`
///    (`needs_unparsed_start_bits() == true`).
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:contentLength` & `dfdl:valueLength`)
#[test]
fn test_needs_unparsed_start_bits_narrowed_to_length_fns() {
    // Baseline 1-bit aligned implicit binary properties.
    let clean_bin = ResolvedProperties {
        // Explicit binary representation so implicit `Int` size is 32 bits.
        representation: Representation::Binary,
        // 1-bit manual-free alignment prevents spurious padding overhead.
        alignment: 1,
        alignment_units: crate::schema::ir::AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Automatic,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };

    // 1. Schema with OVC `{ fn:count(../item) }` (like fakeTDL) does NOT need `unparsed_start_bits`.
    // `item` (`NodeId(0)`): optional unbounded array (`0..unbounded`) of implicit 32-bit binary ints.
    let item = simple_elem_term(0, "item", DfdlSimpleType::Int, 0, None, false, clean_bin.clone());
    // `count` (`NodeId(1)`): OVC counts `../item` occurrences without inspecting wire bit lengths.
    let count_ovc = simple_elem_term(
        // Term ID 1: element computed purely from cardinality of `../item`.
        1,
        "count",
        DfdlSimpleType::Int,
        // Mandatory singleton `[1..1]`, non-nillable.
        1,
        Some(1),
        false,
        ResolvedProperties {
            // `fn:count` inspects infoset sibling count only, so bit start offsets remain unnecessary.
            output_value_calc_prop: DfdlProp::parse_str("{ fn:count(../item) }").ok(),
            ..clean_bin.clone()
        },
    );
    // `root` (`NodeId(2)`): complex root wrapping `seq` (`NodeId(3)`).
    let root_no_len = CompiledTerm {
        // Term ID 2: root document element for Case 1 (`fn:count` only).
        id: NodeId(2),
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            // Complex root anchors `NodeId(2)` for `lower_with_context`.
            name: QName::local("root"),
            // Root delegates content layout to `seq_no_len` (`NodeId(3)`).
            type_ir: CompiledType::Complex(NodeId(3)),
            // Singleton root wrapper `[1..1]`.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // `seq` (`NodeId(3)`): places `count` (`NodeId(1)`) before `item` (`NodeId(0)`).
    // Even though `count` is a forward OVC (suspends on `item`), it only reads item count.
    let seq_no_len = CompiledTerm {
        // Term ID 3: ordered sequence linking `count` before `item`.
        id: NodeId(3),
        name: QName::local("seq"),
        kind: TermKind::Sequence(CompiledSequence {
            // Forward ordering `count -> item` creates a count-only unparse suspension.
            members: vec![NodeId(1), NodeId(0)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Lower with an empty `VariableMap` and confirm start-bit tracking stays disabled.
    let vmap = crate::expr::variables::VariableMap::new();
    // Act: lower the `fn:count` schema into SIR.
    let sem_no_len = SemanticSchema::lower_with_context(
        // Root `NodeId(2)`.
        NodeId(2),
        // All 4 terms of the Case 1 schema.
        &[item.clone(), count_ovc, root_no_len, seq_no_len],
        &vmap,
    );
    // `fn:count` only reads infoset structure, not physical start/end bit offsets.
    assert!(
        // Start-bit recording remains disabled when no `contentLength`/`valueLength` exists.
        !sem_no_len.needs_unparsed_start_bits(),
        "OVC without contentLength/valueLength must not enable start-bit tracking"
    );

    // 2. Schema using `dfdl:valueLength(../item, 'bits')` MUST enable start-bit tracking.
    // `vlen` (`NodeId(1)`): OVC queries `dfdl:valueLength(../item, 'bits')`, which requires start-bit recording
    // on unparse so the engine can measure the bit span of `item` after it is serialized.
    let vlen_ovc = simple_elem_term(
        // Term ID 1: element computed from physical bit span of `../item`.
        1,
        "vlen",
        DfdlSimpleType::Int,
        // Mandatory singleton `[1..1]`, non-nillable.
        1,
        Some(1),
        false,
        ResolvedProperties {
            // Explicit `dfdl:valueLength` in bit units switches requirement from `NotRequired` to `Required`.
            output_value_calc_prop: DfdlProp::parse_str("{ dfdl:valueLength(../item, 'bits') }")
                .ok(),
            ..clean_bin.clone()
        },
    );
    // Complex root wrapping `seq_vlen` (`NodeId(3)`).
    let root_vlen = CompiledTerm {
        // Term ID 2: root document element for Case 2 (`dfdl:valueLength`).
        id: NodeId(2),
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            // Complex singleton root for Case 2 (`dfdl:valueLength`).
            name: QName::local("root"),
            // Points to `seq_vlen` (`NodeId(3)`).
            type_ir: CompiledType::Complex(NodeId(3)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Sequence placing `vlen` (`NodeId(1)`) before `item` (`NodeId(0)`).
    let seq_vlen = CompiledTerm {
        // Term ID 3: ordered sequence placing `vlen` before `item`.
        id: NodeId(3),
        name: QName::local("seq"),
        kind: TermKind::Sequence(CompiledSequence {
            // Forward ordering `vlen -> item` requires buffering `vlen` until `item` finishes writing.
            members: vec![NodeId(1), NodeId(0)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Lower and confirm `needs_unparsed_start_bits()` flips to `true`.
    // Tracking enabled solely because `vlen` invokes `dfdl:valueLength` on `item`.
    let sem_vlen = SemanticSchema::lower_with_context(
        // Root `NodeId(2)`.
        NodeId(2),
        // All 4 terms of the Case 2 schema.
        &[item.clone(), vlen_ovc, root_vlen, seq_vlen],
        &vmap,
    );
    // Assert boolean convenience helper reflects `Requirement::Required`.
    assert!(
        // Start-bit capture activates because `dfdl:valueLength` requires element span tracking.
        sem_vlen.needs_unparsed_start_bits(),
        "dfdl:valueLength must enable start-bit tracking"
    );

    // 3. Unparseable dynamic OVC expression conservatively enables start-bit tracking.
    // `bad` (`NodeId(1)`): syntactically invalid `{ 1 + }` stored as unparsed constant fails AST parsing,
    // forcing the analyzer to assume length functions might exist at runtime (`Requirement::Unknown`).
    let bad_ovc = simple_elem_term(
        // Term ID 1: malformed expression triggering `Requirement::Unknown`.
        1,
        "bad",
        DfdlSimpleType::Int,
        // Mandatory singleton `[1..1]`, non-nillable.
        1,
        Some(1),
        false,
        ResolvedProperties {
            // Raw malformed expression stored as `Constant` bypasses parse-time AST compilation.
            output_value_calc_prop: Some(DfdlProp::Constant(String::from("{ 1 + }"))),
            ..clean_bin.clone()
        },
    );
    // Complex root wrapping `seq_bad` (`NodeId(3)`).
    // Mirrors schema 1 & 2 topology so only the OVC expression changes across cases.
    let root_bad = CompiledTerm {
        // Term ID 2: root document element for Case 3.
        id: NodeId(2),
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            // Complex singleton root for Case 3 (unparseable dynamic expression).
            name: QName::local("root"),
            // Points to `seq_bad` (`NodeId(3)`).
            type_ir: CompiledType::Complex(NodeId(3)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Sequence placing `bad` (`NodeId(1)`) before `item` (`NodeId(0)`).
    // Sequence preserves document order for `bad` then `item`.
    let seq_bad = CompiledTerm {
        // Term ID 3: ordered sequence for Case 3.
        id: NodeId(3),
        name: QName::local("seq"),
        kind: TermKind::Sequence(CompiledSequence {
            // Forward ordering `bad -> item`.
            members: vec![NodeId(1), NodeId(0)],
        }),
        properties: alloc::sync::Arc::new(clean_bin),
    };
    // Lower and assert conservative start-bit tracking.
    // Lowering cannot inspect unparseable ASTs and must keep `unparsed_start_bits` enabled.
    let sem_bad = SemanticSchema::lower_with_context(
        // Root `NodeId(2)`.
        NodeId(2),
        // All 4 terms of the Case 3 schema.
        &[item, bad_ovc, root_bad, seq_bad],
        &vmap,
    );
    assert!(
        // Unknown AST forces conservative start-bit tracking so runtime length calls stay valid.
        sem_bad.needs_unparsed_start_bits(),
        "unparsed dynamic expression must conservatively enable start-bit tracking"
    );
    // Assert exact `Requirement` lattice levels across all three schemas:
    // - `Unknown`: unparsed expression `{ 1 + }` cannot rule out length functions.
    // - `NotRequired`: `{ fn:count(../item) }` inspects infoset cardinality only.
    // - `Required`: `{ dfdl:valueLength(../item, 'bits') }` explicitly measures wire bits.
    // Unparseable expression yields `Requirement::Unknown` -> conservatively enables tracking.
    assert_eq!(
        sem_bad.unparsed_start_bits_requirement(),
        Requirement::Unknown
    );
    // Pure infoset function yields `Requirement::NotRequired` -> skips start-bit allocation.
    assert_eq!(
        sem_no_len.unparsed_start_bits_requirement(),
        Requirement::NotRequired
    );
    // Physical wire-length query yields `Requirement::Required` -> enables start-bit tracking.
    assert_eq!(
        sem_vlen.unparsed_start_bits_requirement(),
        Requirement::Required
    );
}

/// Verifies compilation ordering, depth-limit enforcement, and structural invariant checks
/// across `SchemaBuilder` and `SemanticLowerer`.
///
/// # Why This Matters
///
/// Compile-time graph validation must reject cyclic model groups and excessive `GroupRef`
/// chains before SIR lowering overflows the stack or truncates analysis. Conversely, any
/// post-lowering corruption of SIR plan tables must fail loudly in `verify_invariants()`.
///
/// # Scenarios Covered
///
/// 1. Self-referential sequence (`members: vec![NodeId(0)]`) is rejected in `SchemaBuilder::build()`
///    with `DFDLErrorKind::SchemaDefinition` before SIR lowering runs.
/// 2. `GroupRef` chain exceeding `MAX_COMPILE_GRAPH_DEPTH` fails cleanly with
///    `DFDLErrorKind::ImplementationLimit` rather than overflowing or silently degrading.
/// 3. Mutating a lowered `SemanticSchema` to clear a codec plan causes
///    `verify_invariants()` to return `DFDLErrorKind::InternalInvariant`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Acyclic schema component structure)
#[test]
fn test_gate5a_compilation_order_bounds_and_invariant_verification() {
    use crate::error::DFDLErrorKind;
    use crate::schema::builder::SchemaBuilder;

    // 1. Cyclic/dangling HIR graph fails cleanly in `SchemaBuilder::build()` before SIR lowering.
    // `seq_id` (`NodeId(0)`) lists `NodeId(0)` (itself) as a member, creating a direct 1-cycle.
    // DFDL schemas prohibit cyclic model groups without an intervening element/recursion guard.
    let mut cyc_builder = SchemaBuilder::new();
    // Register self-referential sequence `NodeId(0)`.
    let seq_id = cyc_builder
        .add_term_with_props(
            // Sequence QName `"seq"` allocated at `NodeId(0)`.
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Direct self-cycle: sequence 0 references itself as child member 0.
                members: vec![NodeId(0)],
            }),
            // Neutral default properties.
            ResolvedProperties::default(),
        )
        .unwrap();
    // Root element wraps the cyclic sequence (`CompiledType::Complex(seq_id)`).
    let root_id = cyc_builder
        .add_term_with_props(
            // Root element QName `"root"` allocated at `NodeId(1)`.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Top-level element anchoring the invalid cyclic model group.
                name: QName::local("root"),
                // Complex content pointing at cyclic `seq_id`.
                type_ir: CompiledType::Complex(seq_id),
                // Mandatory singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Cycle validation fires during `build_semantic()` and returns `SchemaDefinition`.
    cyc_builder.set_root(root_id);
    // Builder must catch the cycle before `SemanticLowerer` executes.
    let err = cyc_builder.build_semantic().unwrap_err();
    // Confirm error kind maps to `SchemaDefinition` (not `InternalInvariant` or stack overflow).
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);

    // 2. Chain exceeding `MAX_COMPILE_GRAPH_DEPTH` returns `ImplementationLimit` cleanly (never silently false).
    // This prevents unbounded compile-time recursion or truncated analysis when resolving deep `GroupRef` chains.
    let mut deep_builder = SchemaBuilder::new();
    // Create terminal leaf element at the bottom of the `GroupRef` chain.
    let leaf = deep_builder
        .add_term_with_props(
            // Terminal `xs:int` element at depth `MAX_COMPILE_GRAPH_DEPTH + 1`.
            QName::local("leaf"),
            TermKind::Element(CompiledElement {
                // Scalar 32-bit signed integer leaf element `[1..1]`.
                name: QName::local("leaf"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Wrap `leaf` in `MAX_COMPILE_GRAPH_DEPTH + 1` GroupRefs to exceed the compile-time depth cap.
    // Loop builds a linear chain whose hop count strictly exceeds `MAX_COMPILE_GRAPH_DEPTH`.
    let mut prev = leaf;
    for i in 0..=crate::limits::MAX_COMPILE_GRAPH_DEPTH {
        // Silence unused loop index; `0..=MAX` gives `MAX + 1` indirection hops.
        let _ = i;
        // Prepend one `GroupRef` indirection pointing directly at the previous node.
        prev = deep_builder
            .add_term_with_props(
                QName::local("g"),
                TermKind::GroupRef(prev),
                ResolvedProperties::default(),
            )
            .unwrap();
    }
    // Root element points to the outermost `GroupRef` (`prev`), forcing traversal depth > limit.
    let deep_root = deep_builder
        .add_term_with_props(
            // Root element wrapping the deep linear chain.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Top-level element entering at `prev` (outermost `GroupRef`).
                name: QName::local("root"),
                type_ir: CompiledType::Complex(prev),
                // Mandatory singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Assert: builder/lowerer reports `ImplementationLimit` rather than truncating or overflowing stack.
    deep_builder.set_root(deep_root);
    // Verify depth guard rejects the oversized graph cleanly with `ImplementationLimit`.
    let deep_err = deep_builder.build_semantic().unwrap_err();
    // Confirm depth limit guard surfaces `DFDLErrorKind::ImplementationLimit`.
    assert_eq!(deep_err.kind, DFDLErrorKind::ImplementationLimit);

    // 3. `SemanticSchema::verify_invariants` catches missing SIR plan slots.
    // Construct a minimal valid single-element HIR schema.
    let mut ok_builder = SchemaBuilder::new();
    // Valid scalar integer element at the root so all SIR tables are initially populated.
    let ok_root = ok_builder
        .add_term_with_props(
            // Root scalar element QName `"root"`.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Mandatory singleton `xs:int` element.
                name: QName::local("root"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Build finalized HIR before explicit lowering + mutation check.
    ok_builder.set_root(ok_root);
    let compiled = ok_builder.build().unwrap();
    // Lower to SIR and verify the intact schema passes all HIR/SIR structural invariant checks.
    let sem = super::lowering::SemanticLowerer::lower_ref(&compiled).unwrap();
    // Baseline verification must succeed before fault injection.
    assert!(sem.verify_invariants(compiled.terms()).is_ok());
    // Corrupt the lowered schema by evicting the root codec plan and assert `InternalInvariant` failure.
    // Simulates an incomplete lowering pass dropping a mandatory codec slot.
    let mut broken_sem = sem.clone();
    broken_sem.clear_codec_plan_for_test(ok_root);
    // Evicted codec plan must fail invariant validation cleanly.
    let inv_err = broken_sem.verify_invariants(compiled.terms()).unwrap_err();
    assert_eq!(inv_err.kind, DFDLErrorKind::InternalInvariant);
}

/// Verifies multi-context `GroupRef` lowering when a shared group member references
/// namespace-prefixed siblings in conflicting document orders across two call sites.
///
/// # Why This Matters
///
/// A single `SemanticTerm` represents a shared group definition across all `GroupRef`
/// call sites. If one call site resolves a sibling reference backward and another resolves
/// it forward, failing to merge contexts into `is_multi_context = true` and
/// `DependencyDirection::Unknown` would omit required unparser suspensions. Moreover,
/// namespace prefixes (`b:dup`) must strictly bind against `probe`'s lexical
/// `in_scope_namespaces` so `a:dup` (`urn:ns-a`) is excluded.
///
/// # Scenarios Covered
///
/// - Shared group `sharedSeq` contains `probe` with OVC `{ ../b:dup }`.
/// - Namespace prefix `b:` binds strictly to `urn:ns-b` (`NodeId(2)`), ignoring `a:dup`
///   (`urn:ns-a`, `NodeId(1)`).
/// - Under parent `p1`, `b:dup` precedes `gref_1` (Backward); under parent `p2`, `gref_2`
///   precedes `b:dup` (Forward).
/// - Lowering marks `probe` as `is_multi_context = true`, degrades dependency direction to
///   `DependencyDirection::Unknown`, and sets `term_suspension_requirement` to `Requirement::Unknown`
///   (`term_can_suspend_refined == true`).
///
/// # Multi-Context Call Graph
///
/// ```text
/// root (11) -> rootSeq (10)
///   ├── p1 (7) -> p1Seq (6) -> [a:dup (1), b:dup (2), gref1 (4) -> sharedSeq (3) -> probe (0)]
///   │                                                             ^ Backward: b:dup precedes probe
///   └── p2 (9) -> p2Seq (8) -> [gref2 (5) -> sharedSeq (3) -> probe (0), b:dup (2)]
///                                ^ Forward: b:dup follows probe
/// ```
///
/// # Why Lattice Degradation Is Required
///
/// A single `SemanticTerm` represents `probe` across all callers of `sharedSeq`. Even though `p1`
/// unparses `b:dup` before `gref1` (`Backward`), `p2` unparses `b:dup` after `gref2` (`Forward`).
/// Conservatively joining `{Backward, Forward}` -> `DependencyDirection::Unknown` and
/// `Requirement::Unknown` forces the unparser to suspend whenever `b:dup` may still be pending.
///
/// # Normative References
///
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Reused model groups & `GroupRef`)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Namespace-qualified path steps)
#[test]
fn test_gate5b_multi_context_group_ref_and_namespace_resolution() {
    use crate::types::UnqualifiedPathStepPolicy;

    // Baseline 1-bit manual-aligned binary properties.
    // Manual bit alignment keeps layout strictly tied to element sequence order.
    let clean_bin = ResolvedProperties {
        // Binary wire representation.
        representation: Representation::Binary,
        // 1-bit manual alignment avoids implicit alignment padding.
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        // Implicit fixed type widths for `xs:int` (4 bytes).
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };

    // Reused group referenced under both parent `first` (where `anchor` precedes `probe`)
    // and parent `second` (where `probe` precedes `anchor`), creating conflicting order!
    // Bind `a` -> `urn:ns-a` and `b` -> `urn:ns-b` on `probe`.
    let ns_bindings = vec![
        // Prefix `a` mapped to distractor namespace `urn:ns-a`.
        (alloc::string::String::from("a"), alloc::string::String::from("urn:ns-a")),
        // Prefix `b` mapped to target namespace `urn:ns-b`.
        (alloc::string::String::from("b"), alloc::string::String::from("urn:ns-b")),
    ];
    // `probe` references `../b:dup` using in-scope namespace prefix `b` -> `urn:ns-b`.
    // Lexical `in_scope_namespaces` binds `b:` explicitly to `urn:ns-b` at compile time.
    let probe = simple_elem_term(
        // Term ID 0 inside reusable `sharedSeq`.
        0,
        // Element name inside `sharedSeq`.
        "probe",
        // Output value is a 32-bit signed integer copied from `../b:dup`.
        DfdlSimpleType::Int,
        // Required singleton occurrence `[1..1]`, non-nillable.
        1,
        Some(1),
        false,
        ResolvedProperties {
            // Lexical prefix map active on `probe` during XPath compilation.
            in_scope_namespaces: ns_bindings.clone(),
            // Dynamic OVC path navigating up out of `sharedSeq` to sibling `b:dup` in enclosing parent.
            output_value_calc_prop: Some(DfdlProp::parse_str("{ ../b:dup }").unwrap()),
            ..clean_bin.clone()
        },
    );
    // `a:dup` in `urn:ns-a` must NOT match `b:dup`.
    // Matching local name `"dup"` with a distinct namespace URI tests strict prefix resolution.
    let dup_a = CompiledTerm {
        // Term ID 1: distractor sibling element sharing local name `"dup"`.
        id: NodeId(1),
        // Qualified term name under prefix `a` (`urn:ns-a`).
        name: QName::with_namespace("urn:ns-a", "dup", Some("a")),
        kind: TermKind::Element(CompiledElement {
            // Same local name `"dup"`, distinct namespace `"urn:ns-a"` to verify prefix filtering.
            name: QName::with_namespace("urn:ns-a", "dup", Some("a")),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // `b:dup` in `urn:ns-b` is the unique target of `../b:dup`.
    // Same local name `"dup"` under namespace `"urn:ns-b"` should resolve uniquely here.
    let dup_b = CompiledTerm {
        // Term ID 2: true resolution target for `{ ../b:dup }`.
        id: NodeId(2),
        // Qualified term name under prefix `b` (`urn:ns-b`).
        name: QName::with_namespace("urn:ns-b", "dup", Some("b")),
        kind: TermKind::Element(CompiledElement {
            // Target namespace `"urn:ns-b"` matches `b:` in `probe`'s `in_scope_namespaces`.
            name: QName::with_namespace("urn:ns-b", "dup", Some("b")),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Reusable group holding `probe`, referenced via `gref_1` and `gref_2`.
    // Both callers reuse the identical `NodeId(3)` sequence, creating a multi-context term graph.
    let shared_seq = CompiledTerm {
        // Term ID 3: shared model-group definition referenced twice.
        id: NodeId(3),
        name: QName::local("sharedSeq"),
        kind: TermKind::Sequence(CompiledSequence {
            // Wraps `probe` (`NodeId(0)`) inside a reusable model group.
            members: vec![NodeId(0)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // First GroupRef call site (placed after `dup_b` in `p1Seq`).
    // Call site 1 observes `../b:dup` strictly in backward document order.
    let gref_1 = CompiledTerm {
        // Term ID 4: `GroupRef` in context `p1`.
        id: NodeId(4),
        name: QName::local("gref1"),
        // Points into shared sequence `NodeId(3)`.
        kind: TermKind::GroupRef(NodeId(3)),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Second GroupRef call site (placed before `dup_b` in `p2Seq`).
    // Call site 2 observes `../b:dup` strictly in forward document order.
    let gref_2 = CompiledTerm {
        // Term ID 5: `GroupRef` in context `p2`.
        id: NodeId(5),
        name: QName::local("gref2"),
        // Points into the exact same shared sequence `NodeId(3)`.
        kind: TermKind::GroupRef(NodeId(3)),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Parent 1: `dup_a` and `dup_b` BEFORE `gref_1` (backward reference `{ ../b:dup }` from `probe`).
    let p1_seq = CompiledTerm {
        // Term ID 6: sequence in `p1` where `b:dup` precedes `gref1`.
        id: NodeId(6),
        name: QName::local("p1Seq"),
        kind: TermKind::Sequence(CompiledSequence {
            // `dup_b` (`NodeId(2)`) appears at index 1, before `gref_1` (`NodeId(4)`) at index 2.
            members: vec![NodeId(1), NodeId(2), NodeId(4)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Parent 1 complex element wrapping `p1_seq`.
    let p1 = CompiledTerm {
        // Term ID 7: backward-reference caller element.
        id: NodeId(7),
        name: QName::local("p1"),
        kind: TermKind::Element(CompiledElement {
            // Complex context 1 where `b:dup` is unparsed before entering `sharedSeq`.
            name: QName::local("p1"),
            type_ir: CompiledType::Complex(NodeId(6)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Parent 2: `gref_2` BEFORE `dup_b` (so `../b:dup` is Forward in `p2`, Backward in `p1`!).
    let p2_seq = CompiledTerm {
        // Term ID 8: sequence in `p2` where `gref2` precedes `b:dup`.
        id: NodeId(8),
        name: QName::local("p2Seq"),
        kind: TermKind::Sequence(CompiledSequence {
            // `gref_2` (`NodeId(5)`) appears at index 0, before `dup_b` (`NodeId(2)`) at index 1.
            members: vec![NodeId(5), NodeId(2)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Parent 2 complex element wrapping `p2_seq`.
    let p2 = CompiledTerm {
        // Term ID 9: forward-reference caller element.
        id: NodeId(9),
        name: QName::local("p2"),
        kind: TermKind::Element(CompiledElement {
            // Complex context 2 where `b:dup` is unparsed *after* exiting `sharedSeq`.
            name: QName::local("p2"),
            type_ir: CompiledType::Complex(NodeId(8)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Root sequence combines `p1` and `p2` so both call-site contexts reach `sharedSeq`.
    let root_seq = CompiledTerm {
        // Term ID 10: top-level sequence hosting both call-site parents.
        id: NodeId(10),
        name: QName::local("rootSeq"),
        kind: TermKind::Sequence(CompiledSequence {
            // Connects conflicting parent contexts `[p1, p2]` under one schema graph.
            members: vec![NodeId(7), NodeId(9)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Root element `NodeId(11)` hosting the two conflicting parent contexts.
    let root = CompiledTerm {
        // Term ID 11: document root node passed to `try_lower_with_context`.
        id: NodeId(11),
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            // Top-level document root for context-sensitive dependency merging.
            name: QName::local("root"),
            type_ir: CompiledType::Complex(NodeId(10)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin),
    };

    // Act: lower with `NoNamespace` unqualified path policy.
    // Under `UnqualifiedPathStepPolicy::NoNamespace`, unprefixed steps match only elements
    // without a target namespace, while prefixed steps resolve via `probe`'s `in_scope_namespaces`.
    let terms = vec![
        // Flat term table indexed by `NodeId(0..=11)`.
        probe, dup_a, dup_b, shared_seq, gref_1, gref_2, p1_seq, p1, p2_seq, p2, root_seq, root,
    ];
    let sem = SemanticSchema::try_lower_with_context(
        // Root entry point `NodeId(11)`.
        NodeId(11),
        // Complete compiled HIR slice.
        &terms,
        // Empty external variable map (test uses path steps only).
        &crate::expr::variables::VariableMap::new(),
        // Enforce strict XML namespace matching on unprefixed vs. prefixed path steps.
        UnqualifiedPathStepPolicy::NoNamespace,
    )
    .unwrap();

    // Assert: multi-context flag set, `b:dup` resolves strictly to `NodeId(2)`, direction degrades to `Unknown`.
    // Because `probe` sits inside `sharedSeq` reached from both `p1` (Backward) and `p2` (Forward),
    // the single `SemanticTerm` must conservatively advertise `Unknown` suspension requirement.
    let probe_ep = sem.expr_plan(NodeId(0)).unwrap();
    // Shared group membership propagates `is_multi_context = true` down to leaf `probe`.
    assert!(probe_ep.is_multi_context, "reused group member must be marked multi-context");
    let ovc_deps = probe_ep.ovc_deps.as_ref().unwrap();
    // Confirm only a single path dependency entry (`../b:dup`) was extracted.
    assert_eq!(ovc_deps.path_refs.len(), 1);
    // Prefix `b` resolved exclusively to `urn:ns-b` (`NodeId(2)`), excluding `urn:ns-a` (`NodeId(1)`).
    assert_eq!(
        ovc_deps.path_refs[0].target_nodes,
        vec![NodeId(2)],
        "b:dup must resolve strictly to urn:ns-b node (not urn:ns-a)"
    );
    // Joining `Backward` (from `p1`) and `Forward` (from `p2`) yields `DependencyDirection::Unknown`.
    assert_eq!(
        ovc_deps.path_refs[0].direction,
        DependencyDirection::Unknown,
        "conflicting backward/forward contexts must degrade to Unknown"
    );
    // `Requirement::Unknown` causes `term_can_suspend_refined` to return `true` defensively.
    // Confirms both lattice requirement and boolean helper preserve conservative suspension soundness.
    assert_eq!(sem.term_suspension_requirement(NodeId(0)), Requirement::Unknown);
    assert!(sem.term_can_suspend_refined(NodeId(0)));
}

/// Verifies discovery of length functions inside path predicates, completeness of the
/// `SemanticSchema::expr_inventory()`, parse-only `inputValueCalc` non-suspension, and
/// conservative `Requirement::Unknown` for `dfdl:property(...)`.
///
/// # Why This Matters
///
/// Expression analyzers that walk only top-level AST expressions miss length functions
/// nested inside XPath predicate filters (`../item[dfdl:valueLength(., 'bytes') gt 1]`),
/// and omitting `AssertMessage` or `Discriminator` from `ExprInventory` leaves runtime
/// engines without precompiled AST handles. Additionally, `inputValueCalc` executes only
/// during parsing and must never spuriously mark an element as unparse-suspendable.
///
/// # Scenarios Covered
///
/// - OVC `{ ../item[dfdl:valueLength(., 'bytes') gt 1] }` sets `uses_length_fn = true` and
///   `unparsed_start_bits_requirement() == Requirement::Required`.
/// - `expr_inventory()` records `OutputValueCalc`, `Assert(0)`, `AssertMessage(0)`,
///   `Discriminator`, and `InputValueCalc` origins.
/// - Parse-only `inputValueCalc` element yields `term_suspension_requirement() == Requirement::NotRequired`.
/// - `dfdl:property('byteOrder')` forces `unparsed_start_bits_requirement() == Requirement::Unknown`.
///
/// # Why Nested Predicate Scanning & Complete Expression Inventory Matter
///
/// A length function hidden inside an XPath filter predicate (`../item[dfdl:valueLength(., 'bytes') gt 1]`)
/// still requires the unparser to record `unparsed_start_bits`. Meanwhile, recording every expression
/// origin (`OutputValueCalc`, `Assert`, `AssertMessage`, `Discriminator`, `InputValueCalc`) in a
/// single `expr_inventory()` enables uniform compile-time validation without ad-hoc AST rescans.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert` & message expressions)
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:discriminator`)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength` in predicates)
/// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) (`dfdl:property`)
#[test]
fn test_gate5b_predicate_length_fn_and_complete_expr_inventory() {
    use crate::schema::ir::{CompiledAssert, FailureType, TestKind};
    use crate::types::UnqualifiedPathStepPolicy;

    let clean_bin = ResolvedProperties {
        // Explicit 1-bit aligned manual binary properties so framing stays neutral.
        representation: Representation::Binary,
        // Manual 1-bit alignment avoids implicit byte padding noise.
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        // Implicit `xs:int` size = 32 bits.
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };

    // Unbounded array `item` queried by path expressions.
    let item = simple_elem_term(0, "item", DfdlSimpleType::Int, 0, None, false, clean_bin.clone());
    // Expression calls `dfdl:valueLength(., 'bytes')` INSIDE a path predicate!
    // Also carries an assert, assert message, and discriminator to populate `expr_inventory()`.
    // `predHolder` (`NodeId(1)`): hosts OVC with predicate `valueLength`, expression assert + message, and discriminator.
    let pred_holder = simple_elem_term(
        // Allocate `NodeId(1)` for multi-expression holder element.
        1,
        "predHolder",
        // Signed 32-bit computed integer.
        DfdlSimpleType::Int,
        // Required singleton occurrence `[1..1]`, non-nillable.
        1,
        Some(1),
        false,
        ResolvedProperties {
            // Length call lives inside the `[...]` XPath filter rather than top-level arguments.
            output_value_calc_prop: Some(
                DfdlProp::parse_str("{ ../item[dfdl:valueLength(., 'bytes') gt 1] }").unwrap(),
            ),
            // Assert carries both a compiled test expression and an expression-valued failure message.
            asserts: vec![CompiledAssert {
                // Evaluate `. ge 0` as XPath boolean predicate on logical value.
                test_kind: TestKind::Expression,
                // Source expression asserting non-negative parsed integer value.
                test_expr: alloc::string::String::from("{ . ge 0 }"),
                // Pre-parsed assertion AST verified during lowering.
                test_ast: crate::expr::parse_expr(". ge 0").ok(),
                // Regular expression slot unused for `TestKind::Expression`.
                compiled_regex: None,
                // Message expression must be indexed separately under `ExprOrigin::AssertMessage(0)`.
                message: Some(alloc::string::String::from("{ fn:concat('bad:', .) }")),
                // Emit fatal `ProcessingError` if assertion fails.
                failure_type: FailureType::ProcessingError,
            }],
            // Discriminator expression exercises yet another `ExprInventory` origin slot.
            // Expression discriminator `{ fn:true() }` commits choice/array PoU on evaluation.
            discriminator_test_kind: TestKind::Expression,
            // Source expression string for `ExprOrigin::Discriminator`.
            discriminator: Some(alloc::string::String::from("{ fn:true() }")),
            // Compiled AST stored inside `ExprInventory`.
            discriminator_ast: crate::expr::parse_expr("fn:true()").ok().map(alloc::boxed::Box::new),
            ..clean_bin.clone()
        },
    );
    // Parse-only IVC element (`NodeId(2)`) must never trigger unparse suspension.
    let ivc_only = simple_elem_term(
        // Allocate `NodeId(2)` for parse-only computed element.
        2,
        "ivcOnly",
        // Signed 32-bit integer computed solely on parse.
        DfdlSimpleType::Int,
        // Mandatory singleton `[1..1]`, non-nillable.
        1,
        Some(1),
        false,
        ResolvedProperties {
            // IVC reads sibling `../item[1]` strictly on parse; unparse ignores `inputValueCalc`.
            input_value_calc_prop: Some(DfdlProp::parse_str("{ ../item[1] }").unwrap()),
            ..clean_bin.clone()
        },
    );
    // Sequence (`NodeId(3)`) combining `[item, predHolder, ivcOnly]`.
    let seq = CompiledTerm {
        // Ordered schema sequence ID `3`.
        id: NodeId(3),
        name: QName::local("seq"),
        kind: TermKind::Sequence(CompiledSequence {
            // Document order `[item(0), predHolder(1), ivcOnly(2)]`.
            members: vec![NodeId(0), NodeId(1), NodeId(2)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Root complex element (`NodeId(4)`) wrapping `seq`.
    let root = CompiledTerm {
        // Top-level document root ID `4`.
        id: NodeId(4),
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            // Singleton root anchoring `seq` for Schema 1 lowering.
            name: QName::local("root"),
            // Complex sequence wrapping `[item, predHolder, ivcOnly]`.
            type_ir: CompiledType::Complex(NodeId(3)),
            // Mandatory singleton root occurrence `[1..1]`, non-nillable.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };

    // Act: lower with root context and `NoNamespace` path policy.
    // Populates `ExprInventory`, path dependencies, and start-bit requirements across all 5 terms.
    let sem = SemanticSchema::try_lower_with_context(
        // Entry root `NodeId(4)`.
        NodeId(4),
        // Complete compiled HIR term slice for Schema 1.
        &[item.clone(), pred_holder, ivc_only, seq, root],
        // Empty external variable map.
        &crate::expr::variables::VariableMap::new(),
        // Match unprefixed `../item` strictly under no-namespace step policy.
        UnqualifiedPathStepPolicy::NoNamespace,
    )
    .unwrap();

    // Predicate length function must be discovered -> `Requirement::Required`!
    // Scanning into `[ ... ]` XPath predicates ensures length functions hidden inside index
    // filters still enable `unparsed_start_bits` recording during unparsing.
    let ep1 = sem.expr_plan(NodeId(1)).unwrap();
    // Both predicate-level flag and schema-wide `Requirement::Required` must fire.
    assert!(ep1.ovc_deps.as_ref().unwrap().uses_length_fn);
    assert_eq!(sem.unparsed_start_bits_requirement(), Requirement::Required);
    assert!(sem.needs_unparsed_start_bits());

    // Complete `ExprId` inventory captures OVC, Assert, AssertMessage, Discriminator, and IVC.
    let origins: alloc::vec::Vec<ExprOrigin> = sem
        .expr_inventory()
        .iter()
        .map(|e| e.origin)
        .collect();
    // Every expression-bearing DFDL property/statement on `predHolder` and `ivcOnly` must be registered.
    // Verify each distinct statement/expression slot has a first-class inventory entry.
    // Confirm `ExprOrigin::OutputValueCalc` registered for `predHolder`.
    assert!(origins.contains(&ExprOrigin::OutputValueCalc));
    // Confirm both assert test expression and assert message expression received inventory entries.
    assert!(origins.contains(&ExprOrigin::Assert(0)));
    assert!(origins.contains(&ExprOrigin::AssertMessage(0)));
    // Confirm expression discriminator and parse-only IVC expression were inventoried.
    assert!(origins.contains(&ExprOrigin::Discriminator));
    assert!(origins.contains(&ExprOrigin::InputValueCalc));

    // Parse-only IVC must NOT trigger unparse suspension (`inputValueCalc` never runs on unparse).
    // Verify both refined requirement and boolean query report non-suspension for IVC-only `NodeId(2)`.
    assert_eq!(sem.term_suspension_requirement(NodeId(2)), Requirement::NotRequired);
    assert!(!sem.term_can_suspend_refined(NodeId(2)));

    // `dfdl:property('byteOrder')` forces `Requirement::Unknown` on start-bit tracking
    // because the resolved property might dynamically depend on runtime state or return
    // expressions referencing `contentLength`/`valueLength`.
    let dyn_prop_elem = simple_elem_term(
        // Allocate `NodeId(1)` in Schema 2 for `dfdl:property('byteOrder')`.
        1,
        "dynProp",
        // Signed 32-bit integer computed via dynamic property lookup.
        DfdlSimpleType::Int,
        // Required singleton occurrence `[1..1]`, non-nillable.
        1,
        Some(1),
        false,
        ResolvedProperties {
            // Dynamic `dfdl:property('byteOrder')` defeats static elimination of length calls.
            output_value_calc_prop: Some(
                DfdlProp::parse_str("{ dfdl:property('byteOrder') }").unwrap(),
            ),
            ..clean_bin.clone()
        },
    );
    // Secondary sequence/root pair isolating `dynProp` (`NodeId(1)`).
    let seq2 = CompiledTerm {
        // Sequence ID `2` in Schema 2 combining `[item(0), dynProp(1)]`.
        id: NodeId(2),
        name: QName::local("seq"),
        kind: TermKind::Sequence(CompiledSequence {
            // Places `item` ahead of `dynProp`.
            members: vec![NodeId(0), NodeId(1)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Root element for the dynamic-property subschema.
    let root2 = CompiledTerm {
        // Root element ID `3` for Schema 2.
        id: NodeId(3),
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            // Singleton root wrapping `seq2` to test `dfdl:property` conservatism in isolation.
            name: QName::local("root"),
            // Complex sequence `seq2`.
            type_ir: CompiledType::Complex(NodeId(2)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin),
    };
    // Lower dynamic-property schema and verify `Requirement::Unknown`.
    // Reflective `dfdl:property(...)` precludes statically ruling out length functions -> `Unknown`.
    let sem_prop = SemanticSchema::try_lower_with_context(
        // Entry root `NodeId(3)` for Schema 2.
        NodeId(3),
        // Complete Schema 2 term list.
        &[item, dyn_prop_elem, seq2, root2],
        // Empty variable map.
        &crate::expr::variables::VariableMap::new(),
        UnqualifiedPathStepPolicy::NoNamespace,
    )
    .unwrap();
    // Both `Requirement::Unknown` and `needs_unparsed_start_bits() == true` hold defensively.
    assert_eq!(sem_prop.unparsed_start_bits_requirement(), Requirement::Unknown);
    assert!(sem_prop.needs_unparsed_start_bits());
}

/// Verifies `CompiledValidationPlan`, `StatementPlan`, and refined suspension behavior for
/// `dfdlx:repType`, enumeration facets, pattern asserts, expression discriminators, and
/// constant dynamic property expressions.
///
/// # Why This Matters
///
/// Combining `dfdlx:repType` enum mappings, pattern asserts, expression discriminators, and
/// constant property expressions (`{ 1.0 }`, `{ 'ieee' }`) tests that validation/statement
/// flags are populated accurately while refined suspension avoids blocking on constant
/// dynamic properties.
///
/// # Scenarios Covered
///
/// - Element `flag` with `repType`, `repValues`, and `enumeration` lowers to a
///   `CompiledValidationPlan` with `has_rep_type_mapping`, `has_enumeration`,
///   `has_facet_constraints`, and `has_any_logical_check()`.
/// - Pattern assert + expression discriminator populate `StatementPlan` flags
///   (`has_pattern_asserts`, `has_pattern_statements()`, `has_expr_discriminator`,
///   `affects_pou_commitment()`).
/// - Element `flt` with constant OVC `{ 1.0 }` and constant dynamic `binaryFloatRep`
///   `{ 'ieee' }` yields `term_can_suspend_refined == false`.
///
/// # Why Precomputing Validation, Statement & Suspension Flags Matters
///
/// Separately lowering validation facets (`has_rep_type_mapping`, `has_enumeration`,
/// `has_fixed_constraint`) and statement flags (`has_pattern_asserts`,
/// `affects_pou_commitment()`) lets `ParserEngine` skip facet/PoU hooks on ordinary fields.
/// Meanwhile, refined suspension analysis proves pure-constant expressions never allocate an
/// unparser suspension frame even when dynamic DFDL properties use braced XPath syntax.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Pattern asserts)
/// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Discriminator PoU commitment)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Simple type validation facets)
#[test]
fn test_gate5c_validation_plan_statement_plan_and_unified_suspension_api() {
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{CompiledAssert, FailureType, TestKind};

    // Arrange: build `flag` combining `repType` (`UnsignedByte`), `enumeration`, pattern assert, and expr discriminator.
    // Using `SchemaBuilder` exercises end-to-end HIR construction followed by `SemanticLowerer`.
    let mut builder = SchemaBuilder::new();
    let mut rep_props = ResolvedProperties {
        // Explicit binary representation with 32-bit/8-bit implicit primitive width.
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        // Manual alignment keeps layout framing-neutral.
        alignment_kind: AlignmentKind::Manual,
        ..Default::default()
    };
    // Map physical byte 1 <-> logical string `"ON"`, constrained further by enum `"ON"`.
    // Adding both `repType`/`repValues` and XSD `enumeration` exercises multi-layer logical validation.
    // Identify logical-to-physical mapping type name (`tns:u8`) and underlying unsigned-byte codec.
    rep_props.ext_mut().rep_type = Some(alloc::string::String::from("tns:u8"));
    rep_props.ext_mut().rep_simple_type = Some(DfdlSimpleType::UnsignedByte);
    rep_props
        .facets
        .rep_values
        // Map logical enum value `"ON"` <-> wire integer representation `1`.
        .push((alloc::string::String::from("ON"), alloc::string::String::from("1")));
    rep_props
        .facets
        .enumeration
        // Restrict logical Infoset values strictly to `"ON"`.
        .push(alloc::string::String::from("ON"));
    // Attach regex pattern assert (`[0-9]+`) failing with `ProcessingError`.
    // Pattern asserts validate lexical/physical representations prior to full logical facet checks.
    rep_props.asserts.push(CompiledAssert {
        // Regular-expression assertion rather than XPath boolean predicate.
        test_kind: TestKind::Pattern,
        // Matches one or more ASCII digits.
        test_expr: alloc::string::String::from("[0-9]+"),
        test_ast: None,
        compiled_regex: None,
        message: None,
        // Emit hard `ProcessingError` when input fails regex match.
        failure_type: FailureType::ProcessingError,
    });
    // Attach expression discriminator `{ fn:true() }` committing enclosing Point-of-Uncertainty.
    // A discriminator freezes enclosing choice/array backtracking once its test expression holds.
    rep_props.discriminator_test_kind = TestKind::Expression;
    rep_props.discriminator = Some(alloc::string::String::from("{ fn:true() }"));

    // Register `flag` (`xs:string` logical domain with `repType`).
    let child_id = builder
        .add_term_with_props(
            // Register element `flag` carrying validation facets, pattern assert, and discriminator.
            QName::local("flag"),
            TermKind::Element(CompiledElement {
                // Logical XSD string mapped to unsigned-byte wire encoding via `dfdlx:repType`.
                name: QName::local("flag"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Mandatory singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            rep_props,
        )
        .unwrap();

    // Arrange: `flt` has constant OVC `{ 1.0 }` and constant dynamic `binaryFloatRep` `{ 'ieee' }`;
    // neither expression references forward sibling nodes, so suspension is unnecessary.
    let dyn_float_id = builder
        .add_term_with_props(
            // Register second sibling `flt` with constant OVC and constant dynamic property expressions.
            QName::local("flt"),
            TermKind::Element(CompiledElement {
                // Binary `xs:float` whose OVC and dynamic float-rep properties are pure constants.
                name: QName::local("flt"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Float),
                // Mandatory singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Binary IEEE float representation.
                representation: Representation::Binary,
                // Constant OVC value `1.0` without infoset dependencies.
                output_value_calc_prop: Some(DfdlProp::parse_str("{ 1.0 }").unwrap()),
                // Dynamic `binaryFloatRep` property evaluating constantly to `BinaryFloatRep::Ieee`.
                ext: Some(alloc::boxed::Box::new(crate::schema::ir::ColdExtProperties {
                    // Constant dynamic string `'ieee'` folded without infoset/variable reads.
                    binary_float_rep_prop: Some(
                        DfdlProp::parse_with("{ 'ieee' }", |_| Ok(BinaryFloatRep::Ieee)).unwrap(),
                    ),
                    ..Default::default()
                })),
                ..Default::default()
            },
        )
        .unwrap();

    // Wrap `[flag, flt]` inside a root sequence and complex root element, then build SIR.
    // Root sequence preserves sibling order `[flag, flt]`.
    let seq_id = builder
        .add_term_with_props(
            // Sequence QName `"seq"` holding `[flag, flt]`.
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Document order `[flag, flt]` inside root record.
                members: vec![child_id, dyn_float_id],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Root complex element sets entrypoint for `build_semantic()`.
    let root_id = builder
        .add_term_with_props(
            // Top-level document root element enclosing `seq`.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Singleton document root hosting `[flag, flt]`.
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq_id),
                // Mandatory singleton root occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    builder.set_root(root_id);
    // Act: build HIR + lower directly to verified `SemanticSchema`.
    let schema = builder.build_semantic().unwrap();

    // Assert: `ValidationPlan` flags reflect `repType` mapping, enumeration, and absence of `fixed` value.
    // `has_any_logical_check()` notifies the validator engine whether logical value checks must run.
    let vp = schema.validation_plan(child_id).unwrap();
    // Confirm `repType` enum/value mapping and XSD `enumeration` flags are enabled without `fixed`.
    assert!(vp.has_rep_type_mapping);
    assert!(vp.has_enumeration);
    assert!(vp.has_facet_constraints);
    // No `fixed` attribute on `flag`, while combined logical-check predicate stays active.
    assert!(!vp.has_fixed_constraint);
    assert!(vp.has_any_logical_check());

    // Assert: `StatementPlan` flags reflect pattern assert, pattern statement summary, and discriminator PoU.
    // Having an expression discriminator marks `affects_pou_commitment() == true`, preventing speculative
    // PoU elision on enclosing choices or optional occurrences.
    let sp = schema.statement_plan(child_id).unwrap();
    // Confirm pattern-kind assertions set both `has_pattern_asserts` and `has_pattern_statements()`.
    assert!(sp.has_pattern_asserts);
    assert!(sp.has_pattern_statements());
    // Expression discriminator sets both `has_expr_discriminator` and PoU commitment summary flag.
    assert!(sp.has_expr_discriminator);
    assert!(sp.affects_pou_commitment());

    // Assert: neither `flag` (no OVC) nor `flt` (constant OVC + constant `binaryFloatRep`) suspends.
    // Even though `flt` has dynamic expressions in both OVC and `binaryFloatRep`, neither reads
    // forward infoset paths or unsettled variables.
    // Refined suspension clears both terms to `false`.
    assert!(!schema.term_can_suspend_refined(child_id));
    assert!(!schema.term_can_suspend_refined(dyn_float_id));
}

/// Verifies `UnqualifiedPathStepPolicy` resolution (`NoNamespace`, `DefaultNamespace`,
/// `PreferDefaultNamespace`) and Clark-notation (`{uri}local`) path-step matching.
///
/// # Scenarios Covered
///
/// - Clark-notation step `{urn:alt}tag` matches `{urn:alt}tag` exclusively regardless of
///   the unqualified path-step policy.
/// - `NoNamespace`: `{ ../tag }` resolves solely to local `tag` (`NodeId(0)`), while
///   prefixed `{ ../alt:tag }` resolves to `{urn:alt}tag` (`NodeId(2)`).
/// - `DefaultNamespace`: `{ ../tag }` resolves solely to `{urn:default}tag` (`NodeId(1)`).
/// - `PreferDefaultNamespace`: `{ ../tag }` conservatively over-approximates both
///   `NodeId(0)` and `NodeId(1)` while excluding `{urn:alt}tag`.
///
/// # Why Unqualified Path Policies Govern Static Suspension Soundness
///
/// Depending on whether an XML Schema sets `elementFormDefault="unqualified"` or
/// `"qualified"`, an unprefixed XPath step `../tag` can target either a no-namespace local
/// element or an element in the default namespace. Parameterizing lowering by
/// `UnqualifiedPathStepPolicy` prevents false backward/forward resolution misses.
///
/// # Normative References
///
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (XPath namespace resolution in DFDL expressions)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (QName & default element namespace rules)
#[test]
fn test_gate5b_unqualified_path_step_policies_and_clark_notation() {
    use crate::types::UnqualifiedPathStepPolicy;

    // Arrange: bind `"" -> urn:default` and `"alt" -> urn:alt` in scope.
    // `""` sets the XML default element namespace; `"alt"` binds the explicit prefix `alt:`.
    let mut clean_bin = ResolvedProperties {
        // Explicit 1-bit aligned manual binary properties keep layout independent of framing.
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };
    // Bind default namespace and explicit `alt:` prefix in scope for all terms built by `mk_ns_elem`.
    clean_bin.in_scope_namespaces.push((
        // Default XML namespace prefix (`""`) maps unprefixed qualified elements to `urn:default`.
        alloc::string::String::from(""),
        alloc::string::String::from("urn:default"),
    ));
    clean_bin.in_scope_namespaces.push((
        // Explicit prefix `"alt"` maps `alt:tag` steps to `urn:alt`.
        alloc::string::String::from("alt"),
        alloc::string::String::from("urn:alt"),
    ));

    // Local helper closure building a 32-bit binary `xs:int` element with optional namespace URI and OVC expression.
    //
    // Arguments: `id` (NodeId slot), `ns` (optional XML namespace URI), `local` (element name),
    // `ovc` (optional `{ ... }` outputValueCalc string).
    let mk_ns_elem = |id: u32, ns: Option<&str>, local: &str, ovc: Option<&str>| {
        // Choose namespace-qualified vs. no-namespace QName based on `ns`.
        let qn = match ns {
            // Namespace-qualified QName with explicit URI and no lexical prefix.
            Some(uri) => QName::with_namespace(uri, local, None),
            // Unqualified local QName belonging to no namespace.
            None => QName::local(local),
        };
        let mut props = clean_bin.clone();
        // Attach parsed OVC property when supplied by the caller.
        if let Some(expr) = ovc {
            // Compile `{ ../tag }` or `{ ../alt:tag }` into `outputValueCalc`.
            props.output_value_calc_prop = Some(DfdlProp::parse_str(expr).unwrap());
        }
        // Return scalar `[1..1]` integer term bound to `id` and resolved QName.
        CompiledTerm {
            id: NodeId(id),
            name: qn.clone(),
            kind: TermKind::Element(CompiledElement {
                // Element shares `qn` namespace metadata with its enclosing `CompiledTerm`.
                name: qn,
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            properties: alloc::sync::Arc::new(props),
        }
    };

    // Siblings under root (`NodeId(0..=4)`):
    // 0: local `tag` (no namespace)
    // 1: `{urn:default}tag` (default namespace `"" -> urn:default`)
    // 2: `{urn:alt}tag` (prefixed namespace `"alt" -> urn:alt`)
    // 3: unq_probe `{ ../tag }` (unqualified child step sensitive to policy)
    // 4: prefixed_probe `{ ../alt:tag }` (prefixed child step bound via in-scope `"alt"`)
    // Create the three `tag` candidates plus two probing elements referencing them.
    // Unqualified `tag` with `ns = None` (`NodeId(0)`).
    let local_tag = mk_ns_elem(0, None, "tag", None);
    // Default-namespace `tag` in `urn:default` (`NodeId(1)`).
    let default_tag = mk_ns_elem(1, Some("urn:default"), "tag", None);
    // Alternate-namespace `tag` in `urn:alt` (`NodeId(2)`).
    let alt_tag = mk_ns_elem(2, Some("urn:alt"), "tag", None);
    // Unprefixed step `{ ../tag }` whose target varies with `UnqualifiedPathStepPolicy` (`NodeId(3)`).
    let unq_probe = mk_ns_elem(3, None, "unqProbe", Some("{ ../tag }"));
    // Explicitly prefixed `{ ../alt:tag }` immune to unqualified policy (`NodeId(4)`).
    let prefixed_probe = mk_ns_elem(4, None, "prefixedProbe", Some("{ ../alt:tag }"));

    // Assert: Clark-notation step `{urn:alt}tag` matches `{urn:alt}tag` exclusively, ignoring unqualified policy.
    // Explicit `{uri}local` syntax bypasses any `UnqualifiedPathStepPolicy` ambiguity.
    let clark_step = crate::types::PathStep::new(
        // Downward child axis selection matching an explicit `{uri}local` target.
        crate::types::PathAxis::Child,
        crate::types::StepTarget::parse("{urn:alt}tag"),
        None,
        None,
    );
    // Reject local `tag` even under `DefaultNamespace`.
    // No-namespace element cannot match explicit `urn:alt`.
    assert!(!crate::schema::ir::path_match::step_matches_element_term(
        &clark_step,
        &local_tag,
        &clean_bin.in_scope_namespaces,
        UnqualifiedPathStepPolicy::DefaultNamespace,
    ));
    // Reject `{urn:default}tag` even under `DefaultNamespace`.
    // Default namespace binding never overrides explicit Clark URI `urn:alt`.
    assert!(!crate::schema::ir::path_match::step_matches_element_term(
        &clark_step,
        &default_tag,
        &clean_bin.in_scope_namespaces,
        UnqualifiedPathStepPolicy::DefaultNamespace,
    ));
    // Match `{urn:alt}tag` even under `NoNamespace`.
    // Exact URI + local-name equality succeeds regardless of unqualified-step policy.
    assert!(crate::schema::ir::path_match::step_matches_element_term(
        &clark_step,
        &alt_tag,
        &clean_bin.in_scope_namespaces,
        UnqualifiedPathStepPolicy::NoNamespace,
    ));

    // Assemble root sequence and element containing all 5 siblings.
    // Members are sibling children under `root` so `../tag` resolves across all candidates.
    let seq = CompiledTerm {
        // Sequence `NodeId(5)` placing all 5 siblings directly below `root`.
        id: NodeId(5),
        name: QName::local("seq"),
        kind: TermKind::Sequence(CompiledSequence {
            // Exposes `[local_tag, default_tag, alt_tag, unq_probe, prefixed_probe]` under `root`.
            members: vec![NodeId(0), NodeId(1), NodeId(2), NodeId(3), NodeId(4)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Root complex container tying `seq` to an empty `VariableMap`.
    let root = CompiledTerm {
        // Root element `NodeId(6)` anchoring policy-parameterized lowering runs.
        id: NodeId(6),
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            // Document root enclosing the namespace-resolution sibling fixture.
            name: QName::local("root"),
            // Complex child sequence `seq` (`NodeId(5)`).
            type_ir: CompiledType::Complex(NodeId(5)),
            // Mandatory singleton root `[1..1]`, non-nillable.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin),
    };
    // Flat schema table and empty variable context shared across all three policy lowers.
    let terms = vec![local_tag, default_tag, alt_tag, unq_probe, prefixed_probe, seq, root];
    let vmap = crate::expr::variables::VariableMap::new();

    // 1. `NoNamespace`: unqualified `tag` resolves strictly to no-namespace `NodeId(0)`; prefixed `alt:tag` -> `NodeId(2)`.
    // This enforces strict XML Schema `elementFormDefault="unqualified"` matching semantics.
    let sem_no_ns = SemanticSchema::try_lower_with_context(
        // Root `NodeId(6)`.
        NodeId(6),
        &terms,
        &vmap,
        // Unprefixed steps require `targetNamespace == None`.
        UnqualifiedPathStepPolicy::NoNamespace,
    )
    .unwrap();
    // Unqualified `../tag` matches `NodeId(0)` only.
    assert_eq!(
        sem_no_ns.expr_plan(NodeId(3)).unwrap().ovc_deps.as_ref().unwrap().path_refs[0].target_nodes,
        vec![NodeId(0)]
    );
    // Prefixed `../alt:tag` resolves via in-scope `"alt" -> urn:alt` to `NodeId(2)`.
    assert_eq!(
        sem_no_ns.expr_plan(NodeId(4)).unwrap().ovc_deps.as_ref().unwrap().path_refs[0].target_nodes,
        vec![NodeId(2)]
    );

    // 2. `DefaultNamespace`: unqualified `tag` resolves strictly to `{urn:default}tag` (`NodeId(1)`).
    // Mirrors XPath 2.0 default element/type namespace binding (`"" -> urn:default`).
    let sem_def_ns = SemanticSchema::try_lower_with_context(
        // Root `NodeId(6)`.
        NodeId(6),
        &terms,
        &vmap,
        // Unprefixed steps resolve strictly under in-scope default namespace `urn:default`.
        UnqualifiedPathStepPolicy::DefaultNamespace,
    )
    .unwrap();
    // Unqualified `../tag` now selects `{urn:default}tag` (`NodeId(1)`), skipping `NodeId(0)`.
    assert_eq!(
        sem_def_ns.expr_plan(NodeId(3)).unwrap().ovc_deps.as_ref().unwrap().path_refs[0].target_nodes,
        vec![NodeId(1)]
    );

    // 3. `PreferDefaultNamespace`: matches both local `tag` (`NodeId(0)`) and `{urn:default}tag` (`NodeId(1)`)
    //    as a sound conservative static over-approximation, while still excluding `{urn:alt}tag` (`NodeId(2)`).
    //    This allows static analysis to remain sound for schemas mixing qualified and unqualified local elements.
    let sem_pref = SemanticSchema::try_lower_with_context(
        // Root `NodeId(6)`.
        NodeId(6),
        &terms,
        &vmap,
        // Conservatively include both no-namespace and default-namespace siblings.
        UnqualifiedPathStepPolicy::PreferDefaultNamespace,
    )
    .unwrap();
    // Both no-namespace (`0`) and default-namespace (`1`) candidates are retained; `urn:alt` (`2`) stays excluded.
    assert_eq!(
        sem_pref.expr_plan(NodeId(3)).unwrap().ovc_deps.as_ref().unwrap().path_refs[0].target_nodes,
        vec![NodeId(0), NodeId(1)]
    );
}

/// Verifies end-to-end unparse and parse execution for backward `outputValueCalc`
/// (no start-bit tracking) versus forward `outputValueCalc` referencing `dfdl:valueLength`
/// inside a path predicate (requiring `unparsed_start_bits`).
///
/// # Why This Matters
///
/// Backward OVC expressions read previously unparsed siblings and require zero suspension
/// or start-bit tracking. Forward OVC expressions referencing `dfdl:valueLength` inside
/// a path predicate (`../body[dfdl:valueLength(../body[1], 'bytes') idiv 4]`) must both
/// trigger `needs_unparsed_start_bits() == true` and suspend until `body[1]` commits its
/// physical bit span to the `BitWriter`.
///
/// # Scenarios Covered
///
/// - **Case A (Backward OVC):** `mirror` evaluates `{ ../payload + 1 }` after `payload` (`41`),
///   requires `needs_unparsed_start_bits() == false`, unparses `[0,0,0,41, 0,0,0,42]`, and
///   round-trips cleanly through `ParserEngine`.
/// - **Case B (Forward OVC with predicate `dfdl:valueLength`):** `hdr` evaluates
///   `{ ../body[dfdl:valueLength(../body[1], 'bytes') idiv 4] }` before `body` (`99`),
///   enables `needs_unparsed_start_bits() == true`, suspends until `body` commits its 4-byte
///   representation, and unparses `[0,0,0,99, 0,0,0,99]`.
///
/// # Why Differential Verification Matters
///
/// Unparser suspensions only engage when a length function or forward sibling reference cannot be
/// resolved inline in document order. Contrasting Case A (`payload -> mirror`, zero suspensions,
/// no start-bit tracking) against Case B (`hdr -> body`, predicate length suspension, active
/// start-bit tracking) proves `needs_unparsed_start_bits()` gates runtime overhead precisely.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`outputValueCalc` backward vs. forward suspensions)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength` in unparser suspensions)
#[test]
fn test_gate5c_differential_unparse_backward_forward_and_predicate_value_length() {
    use crate::infoset::state::ElementState;
    use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
    use crate::io::{BitOrder, BitReader, BitWriter, ByteOrder, SliceByteSource, VecByteSink};
    use crate::kernel::parser::ParserEngine;
    use crate::kernel::unparser::UnparserEngine;
    use crate::schema::builder::SchemaBuilder;

    // Shared big-endian implicit-length binary properties with manual 1-bit alignment.
    let clean_bin = ResolvedProperties {
        // Explicit binary integer encoding (`BigEndian` network byte order).
        representation: Representation::Binary,
        // Manual 1-bit alignment eliminates alignment-skip noise in 32-bit offsets.
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        // Implicit `xs:int` size = 32 bits (4 bytes).
        length_kind: LengthKind::Implicit,
        // Big-endian network byte order for 32-bit scalar fields.
        byte_order: ByteOrder::BigEndian,
        ..Default::default()
    };

    // Case A: Pure backward OVC without any length function -> `NotRequired` for `unparsed_start_bits`.
    // Arrange Case A: build schema `[payload (Int), mirror (OVC = ../payload + 1)]`.
    let mut b_back = SchemaBuilder::new();
    // `payload` is a required 32-bit big-endian signed integer read directly from the infoset.
    let payload_id = b_back
        .add_term_with_props(
            QName::local("payload"),
            TermKind::Element(CompiledElement {
                // First child serialized directly from input infoset value `41`.
                name: QName::local("payload"),
                // 32-bit signed binary integer (`xs:int`).
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required scalar field `[1..1]`.
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable leaf element.
                is_nillable: false,
                default_value: None,
            }),
            clean_bin.clone(),
        )
        .unwrap();
    // `mirror` reads the preceding `payload` sibling and increments it by 1 on unparse.
    // Because `payload` precedes `mirror` in `seq_back`, this evaluates inline with zero suspension.
    let mirror_id = b_back
        .add_term_with_props(
            QName::local("mirror"),
            TermKind::Element(CompiledElement {
                // Second child omitted from input infoset and computed during unparse via OVC.
                name: QName::local("mirror"),
                // 32-bit signed integer carrying `payload + 1`.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Mandatory scalar occurrence `[1..1]`.
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable computed element.
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Backward sibling arithmetic (`41 + 1 = 42`) resolves synchronously at unparse time.
                output_value_calc_prop: Some(DfdlProp::parse_str("{ ../payload + 1 }").unwrap()),
                ..clean_bin.clone()
            },
        )
        .unwrap();
    // Enclosing ordered sequence placing `payload` before `mirror`.
    let seq_back = b_back
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Document order `[payload, mirror]` makes `../payload` a strictly backward dependency.
                members: vec![payload_id, mirror_id],
            }),
            clean_bin.clone(),
        )
        .unwrap();
    // Complex root element wrapping `seq_back`.
    let root_back = b_back
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Complex document root `[1..1]` hosting `seq_back`.
                name: QName::local("root"),
                // Wraps `[payload, mirror]` ordered sequence.
                type_ir: CompiledType::Complex(seq_back),
                // Required singleton root.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            clean_bin.clone(),
        )
        .unwrap();
    // Lower Case A and assert start-bit tracking is disabled.
    // `mirror`'s backward `../payload + 1` needs no unparsed bit-span recording.
    b_back.set_root(root_back);
    let schema_back = b_back.build_semantic().unwrap();
    // Confirm Case A skips unparsed start-bit bookkeeping.
    assert!(!schema_back.needs_unparsed_start_bits());

    // Construct an infoset document containing only `payload = 41` (`mirror` is synthesized by OVC).
    // Leaving `mirror` absent lets `UnparserEngine` compute `mirror = 41 + 1 = 42` during serialization.
    let mut root_el = InfosetElement::complex(QName::local("root"));
    // Populate single child `payload = 41` so `mirror` is synthesized strictly by OVC.
    root_el.children.push(InfosetNode::Element(InfosetElement::simple(
        // Element name matching schema `payload` term.
        QName::local("payload"),
        // Integer payload value `41` (`0x00000029`).
        ElementState::Value(DfdlValue::Int(41)),
    )));
    let doc_back = InfosetDocument::with_root(root_el);

    // Act & Assert Case A: unparse produces `[41, 42]` as big-endian 32-bit ints, and re-parse yields 2 children.
    // Because `mirror` reads backward `../payload`, `UnparserEngine` resolves it eagerly without creating
    // a suspension or recording `unparsed_start_bits`.
    let mut writer_a = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    UnparserEngine::new(&schema_back, &mut writer_a).unparse_document(&doc_back).unwrap();
    // Flush any pending bits before extracting the byte vector.
    writer_a.flush().unwrap();
    let bytes_a = writer_a.into_sink().into_vec();
    // 41 (`0x29`) followed by `41 + 1 = 42` (`0x2A`) in 4-byte big-endian format.
    assert_eq!(bytes_a, vec![0, 0, 0, 41, 0, 0, 0, 42]);

    // Parse back the unparsed bytes to verify both `payload` and `mirror` are recovered.
    // `BitReader` consumes the big-endian 8-byte buffer and reconstructs `payload` + `mirror`.
    let mut reader_a = BitReader::new(
        // Wrap unparsed bytes in read-only source.
        SliceByteSource::new(&bytes_a),
        // Match MSB-first bit ordering used during unparse.
        BitOrder::MostSignificantBitFirst,
        // Match big-endian integer byte ordering.
        ByteOrder::BigEndian,
    );
    let mut parser_a = ParserEngine::new(&schema_back, &mut reader_a);
    let parsed_a = parser_a.parse_document().unwrap();
    // Infoset root must contain both `payload` and `mirror`.
    assert_eq!(parsed_a.root.unwrap().children.len(), 2);

    // Case B: Forward OVC using predicate `dfdl:valueLength` -> `Required` for `unparsed_start_bits`.
    // Arrange Case B: `hdr` precedes `body` and indexes `../body[...]` using `dfdl:valueLength`.
    let mut b_fwd = SchemaBuilder::new();
    // `hdr` uses `dfdl:valueLength(../body[1], 'bytes') idiv 4` (`= 1`) to select `../body[1]`.
    // Notice that `body` has not been unparsed yet when `hdr` is visited, so `hdr` suspends until
    // `body[1]` finishes serializing and records its 4-byte (`4 idiv 4 = 1`) bit span.
    let hdr_id = b_fwd
        .add_term_with_props(
            QName::local("hdr"),
            TermKind::Element(CompiledElement {
                // Header element synthesized on unparse after forward-referenced `body[1]` completes.
                name: QName::local("hdr"),
                // 32-bit signed integer evaluated via suspended OVC expression.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required singleton occurrence `[1..1]`.
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable scalar header.
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Predicate expression `dfdl:valueLength(../body[1], 'bytes') idiv 4` evaluates to 1 (`4 idiv 4`).
                output_value_calc_prop: Some(
                    DfdlProp::parse_str("{ ../body[dfdl:valueLength(../body[1], 'bytes') idiv 4] }")
                        .unwrap(),
                ),
                ..clean_bin.clone()
            },
        )
        .unwrap();
    // `body` is a parsed-occurrence array (`1..=2`) placed after `hdr`.
    // Using an array confirms 1-based XPath predicate indexing (`../body[1]`) works across suspensions.
    let body_id = b_fwd
        .add_term_with_props(
            QName::local("body"),
            TermKind::Element(CompiledElement {
                // Array `1..=2` so XPath predicate indexing `../body[1]` selects an array occurrence.
                name: QName::local("body"),
                // 32-bit signed integer element value (`99`).
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Minimum 1 occurrence; upper bound 2 permits multi-element XPath array semantics.
                min_occurs: 1,
                max_occurs: Some(2),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Parsed occurrence count accepts 1 item from the infoset without extra count properties.
                occurs_count_kind: OccursCountKind::Parsed,
                ..clean_bin.clone()
            },
        )
        .unwrap();
    // Sequence orders `hdr` before `body`, forcing forward suspension.
    // `hdr` precedes `body` on the wire so `dfdl:valueLength(../body[1], 'bytes')` cannot be known upfront.
    let seq_fwd = b_fwd
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Forward order `[hdr, body]` forces `hdr` to suspend until `body[1]` commits its bytes.
                members: vec![hdr_id, body_id],
            }),
            clean_bin.clone(),
        )
        .unwrap();
    // Complex root element wrapping `seq_fwd`.
    let root_fwd = b_fwd
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Singleton root element for forward-suspension Case B.
                name: QName::local("root"),
                // Complex child sequence ordering `hdr` ahead of `body`.
                type_ir: CompiledType::Complex(seq_fwd),
                // Required singleton root occurrence.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            clean_bin,
        )
        .unwrap();
    // Lower Case B and verify start-bit tracking is required.
    // Start-bit capture must activate because `hdr`'s predicate calls `dfdl:valueLength`.
    b_fwd.set_root(root_fwd);
    let schema_fwd = b_fwd.build_semantic().unwrap();
    assert!(
        // Length function inside predicate must flip `needs_unparsed_start_bits` on.
        schema_fwd.needs_unparsed_start_bits(),
        "dfdl:valueLength inside forward OVC predicate must require unparsed_start_bits"
    );

    // Act & Assert Case B: unparse `body = 99` and verify suspended `hdr` resolves to `99` as well.
    // The 8-byte output confirms `hdr` reserved 32 bits, `body` emitted `[0,0,0,99]`, and then
    // the flushed suspension patched `hdr`'s 32-bit placeholder with `[0,0,0,99]`.
    // Only `body = 99` is populated in the input infoset; `hdr` is omitted and synthesized by OVC.
    let mut root_fwd_el = InfosetElement::complex(QName::local("root"));
    // Populate single `body` occurrence with `99` (`0x63`).
    root_fwd_el.children.push(InfosetNode::Element(InfosetElement::simple(
        // Element name matching `body` array node.
        QName::local("body"),
        // Integer payload value `99`.
        ElementState::Value(DfdlValue::Int(99)),
    )));
    let doc_fwd = InfosetDocument::with_root(root_fwd_el);
    let mut writer_b = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    // Unparse triggers suspension on `hdr`, writes `body`, then backpatches `hdr` from `body[4 idiv 4]`.
    UnparserEngine::new(&schema_fwd, &mut writer_b).unparse_document(&doc_fwd).unwrap();
    // Flush buffered bits before inspecting the output vector.
    writer_b.flush().unwrap();
    let bytes_b = writer_b.into_sink().into_vec();
    // Both `hdr` (patched via suspension) and `body` serialize as big-endian `99`.
    assert_eq!(bytes_b, vec![0, 0, 0, 99, 0, 0, 0, 99]);
}

/// Verifies that when a shared `GroupRef` target exceeds `MAX_COMPILE_NODE_CONTEXTS`
/// distinct parent paths, context overflow propagates downward to descendant elements.
///
/// # Why This Matters
///
/// Without propagating overflow to descendants, the `MAX_COMPILE_NODE_CONTEXTS + 2`-th
/// parent (which places `sib` *after* `gref`, making `{ ../sib }` a forward reference)
/// would be truncated from `sharedSeq`'s context list, falsely classifying `probe` as
/// purely backward and omitting runtime suspension.
///
/// # Invariants Verified
///
/// - Descendant `probe` inherits `is_multi_context = true`.
/// - `ovc_deps.has_unknown_path_dep == true`, `has_forward_path_dep == true`, and
///   `path_refs[0].direction == DependencyDirection::Unknown`.
/// - `term_suspension_requirement(probe_id) == Requirement::Unknown` and
///   `term_can_suspend_refined(probe_id) == true`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Reused model groups)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`outputValueCalc` unparse suspension safety)
#[test]
fn test_gate5b_ancestor_context_overflow_propagates_to_descendants() {
    use crate::limits::MAX_COMPILE_NODE_CONTEXTS;
    use crate::types::UnqualifiedPathStepPolicy;

    // Manual 1-bit aligned implicit binary properties so ordering depends strictly on sequence position.
    // Bit-packed manual alignment ensures sequence position alone drives forward vs. backward order.
    let clean_bin = ResolvedProperties {
        // Explicit binary representation with implicit 32-bit `xs:int` size.
        representation: Representation::Binary,
        // Manual 1-bit alignment prevents automatic byte alignment padding between members.
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };

    // Flat schema term table (`NodeId(0..)` allocated monotonically).
    let mut terms = Vec::new();
    let mut next_id = 0u32;

    // Nested element inside the shared group: `probe` references `../sib` (under each parent).
    // Note `probe` itself sits only inside `sharedSeq`; its multi-context overflow comes from `sharedSeq`!
    let probe_id = NodeId(next_id);
    next_id += 1;
    terms.push(simple_elem_term(
        // Allocate `NodeId(0)` for inner computed leaf `probe`.
        probe_id.0,
        "probe",
        // Signed 32-bit OVC integer resolved from sibling `../sib`.
        DfdlSimpleType::Int,
        // Mandatory scalar occurrence `[1..1]`, non-nillable.
        1,
        Some(1),
        false,
        ResolvedProperties {
            // Relative upward step `../sib` resolves under whichever enclosing `parent` invokes `sharedSeq`.
            output_value_calc_prop: Some(DfdlProp::parse_str("{ ../sib }").unwrap()),
            ..clean_bin.clone()
        },
    ));

    // Shared group sequence wrapping `probe`, referenced `MAX_COMPILE_NODE_CONTEXTS + 2` times.
    // Exceeding `MAX_COMPILE_NODE_CONTEXTS` triggers context-overflow propagation down to `probe`.
    let shared_seq_id = NodeId(next_id);
    next_id += 1;
    terms.push(CompiledTerm {
        // Shared group sequence ID targeted by every parent's `GroupRef`.
        id: shared_seq_id,
        name: QName::local("sharedSeq"),
        kind: TermKind::Sequence(CompiledSequence {
            // Contains only `probe_id` so overflow on `sharedSeq` must propagate to its child.
            members: vec![probe_id],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    });

    // Sibling element `sib` placed either before or after `gref` in each parent.
    // Reusing one `sib` node across parents varies its relative offset per enclosing `pSeq`.
    let sib_id = NodeId(next_id);
    next_id += 1;
    terms.push(simple_elem_term(
        // Shared sibling leaf `sib` (`NodeId(2)`).
        sib_id.0,
        "sib",
        // Plain 32-bit integer value read by `probe`'s OVC.
        DfdlSimpleType::Int,
        // Mandatory singleton `[1..1]`, non-nillable.
        1,
        Some(1),
        false,
        clean_bin.clone(),
    ));

    // Create `MAX_COMPILE_NODE_CONTEXTS + 2` parent contexts referencing `shared_seq_id`.
    // Adding `+ 2` guarantees the final forward-ordered parent lies strictly past the cap.
    let total_parents = MAX_COMPILE_NODE_CONTEXTS + 2;
    let mut parent_ids = Vec::with_capacity(total_parents);
    for idx in 0..total_parents {
        // Dedicated `GroupRef` wrapper linking parent `idx` into `sharedSeq`.
        let gref_id = NodeId(next_id);
        next_id += 1;
        terms.push(CompiledTerm {
            // Unique call-site `GroupRef` ID for parent iteration `idx`.
            id: gref_id,
            name: QName::local("gref"),
            // Every parent `idx` reuses the single shared model group `shared_seq_id`.
            kind: TermKind::GroupRef(shared_seq_id),
            properties: alloc::sync::Arc::new(clean_bin.clone()),
        });
        let p_seq_id = NodeId(next_id);
        next_id += 1;
        // First 17 parents put `sib` BEFORE `gref` (Backward), 18th puts `sib` AFTER `gref` (Forward)
        // when `shared_seq_id` overflows MAX_COMPILE_NODE_CONTEXTS!
        let members = if idx + 1 < total_parents {
            // Backward order: `sib` unparses before `sharedSeq`.
            vec![sib_id, gref_id]
        } else {
            // Forward order beyond context cap: `sib` unparses after `sharedSeq`.
            vec![gref_id, sib_id]
        };
        // Register parent sequence `idx` with backward or final forward member ordering.
        terms.push(CompiledTerm {
            // Per-parent sequence container ID.
            id: p_seq_id,
            name: QName::local("pSeq"),
            kind: TermKind::Sequence(CompiledSequence { members }),
            properties: alloc::sync::Arc::new(clean_bin.clone()),
        });
        // Wrap each `p_seq` in a parent element `parent`.
        let p_id = NodeId(next_id);
        next_id += 1;
        terms.push(CompiledTerm {
            // Distinct complex wrapper ID establishing context path `idx`.
            id: p_id,
            name: QName::local("parent"),
            kind: TermKind::Element(CompiledElement {
                // Distinct parent element instance `idx` creating another context path into `sharedSeq`.
                name: QName::local("parent"),
                // Complex sequence `[sib, gref]` or `[gref, sib]`.
                type_ir: CompiledType::Complex(p_seq_id),
                // Mandatory occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            properties: alloc::sync::Arc::new(clean_bin.clone()),
        });
        // Collect all `total_parents` element IDs under the root sequence.
        parent_ids.push(p_id);
    }

    // Root sequence and root element aggregating all `total_parents` parent contexts.
    // All parents descend from `rootSeq`, making `root` reach `sharedSeq` through `total_parents` paths.
    let root_seq_id = NodeId(next_id);
    next_id += 1;
    terms.push(CompiledTerm {
        // Root ordered sequence spanning all `MAX_COMPILE_NODE_CONTEXTS + 2` parents.
        id: root_seq_id,
        name: QName::local("rootSeq"),
        kind: TermKind::Sequence(CompiledSequence {
            // Lists all `total_parents` callers sequentially under `root`.
            members: parent_ids,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    });
    // Complex root element serving as lowering entrypoint.
    let root_id = NodeId(next_id);
    terms.push(CompiledTerm {
        // Top-level document root anchoring graph traversal for context collection.
        id: root_id,
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            // Top-level complex root anchoring graph traversal for context collection.
            name: QName::local("root"),
            // Complex root sequence linking all context fanout branches.
            type_ir: CompiledType::Complex(root_seq_id),
            // Required singleton document root `[1..1]`, non-nillable.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin),
    });

    // Act: lower with root context so context overflow propagates down into `probe_id`.
    // Because `sharedSeq` is entered from `MAX_COMPILE_NODE_CONTEXTS + 2` distinct call sites,
    // its context list overflows and marks both `sharedSeq` and descendant `probe_id` as overflowed.
    let sem = SemanticSchema::try_lower_with_context(
        // Entry root `NodeId` driving top-down context walk.
        root_id,
        // Complete compiled HIR term table.
        &terms,
        // Empty variable map (schema uses relative infoset paths only).
        &crate::expr::variables::VariableMap::new(),
        // Match unprefixed `../sib` directly under `NoNamespace` policy.
        UnqualifiedPathStepPolicy::NoNamespace,
    )
    .unwrap();

    // Assert: `probe_id` is marked multi-context, `Unknown` path dependency, and suspendable.
    // Even though the first 17 contexts were backward, the overflowed 18th forward context
    // cannot be ignored without risking unsound suspension omission.
    let ep = sem.expr_plan(probe_id).unwrap();
    // Overflowed ancestor marks descendant `probe` as multi-context even though each `gref` enters `sharedSeq`.
    assert!(
        // Downward context-overflow propagation sets `is_multi_context` on leaf descendants.
        ep.is_multi_context,
        "descendant of overflowed GroupRef must inherit context_overflow / is_multi_context"
    );
    let ovc_deps = ep.ovc_deps.as_ref().unwrap();
    // Both `has_unknown_path_dep` and `has_forward_path_dep` are conservatively flagged.
    // Unknown dependency triggers conservative forward-path + suspension flags simultaneously.
    assert!(ovc_deps.has_unknown_path_dep);
    assert!(ovc_deps.has_forward_path_dep);
    // Path direction degrades from `Backward` (in the first 17 parents) to `Unknown`.
    assert_eq!(ovc_deps.path_refs[0].direction, DependencyDirection::Unknown);
    // Refined suspension query reports `Unknown` -> `term_can_suspend_refined == true`.
    assert_eq!(sem.term_suspension_requirement(probe_id), Requirement::Unknown);
    assert!(sem.term_can_suspend_refined(probe_id));
}

/// Verifies that sparse `NodeId` tables (containing unused ID gaps) safely return `None`
/// across all SIR accessors, and that `requires_representation` and
/// `has_required_zero_repr_work` are accurately precomputed on `TermAnalysis`.
///
/// # Scenarios Covered
///
/// - `NodeId` gaps (`1`, `3`, `6`) and out-of-bounds (`99`) return `None` from
///   `semantic_term`, `term_analysis`, `expr_plan`, `suspension_plan`, `framing_plan`,
///   and `statement_plan`.
/// - Required simple element (`NodeId(0)`): `requires_representation = true`,
///   `has_required_zero_repr_work = false`.
/// - Required IVC element (`NodeId(4)`): `has_representation = false`,
///   `requires_representation = false`, `has_required_zero_repr_work = true`.
/// - Sequence combining optional simple + mandatory IVC (`NodeId(5)`):
///   `requires_representation = false`, `has_required_zero_repr_work = true`.
/// - Empty delimited sequence (`NodeId(7)`): `requires_representation = true`.
/// - Mixed optional/required choice (`NodeId(8)`) vs. all-required choice (`NodeId(9)`).
/// - Complex element with `lengthKind="explicit"` (`NodeId(10)`): both
///   `requires_representation = true` and `has_required_zero_repr_work = true`.
///
/// # Why Sparse Indexing & Zero-Repr Accounting Matter
///
/// Incremental/filtered HIR builders leave unused `NodeId` gaps; SIR lookup tables store
/// `Option<...>` slots directly by `NodeId` index and must return `None` rather than panicking
/// or aliasing defaults. Meanwhile, distinguishing wire representation (`requires_representation`)
/// from mandatory non-represented evaluation (`has_required_zero_repr_work`, such as `inputValueCalc`)
/// prevents speculative sequence parsers from wrongly skipping calculated required elements.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Required vs. non-represented terms)
#[test]
fn test_sparse_node_ids_return_none_and_repr_work_precomputed() {
    use crate::schema::ir::{DfdlProp, LengthKind, LengthUnits};

    let clean = ResolvedProperties::default();
    // Constant IVC expression `{ 1 }` (non-represented work).
    // Marks the owning term `Presence::Calculated` so wire-representation checks stay false.
    let ivc_props = ResolvedProperties {
        // Pure `inputValueCalc = "{ 1 }"` skips bitstream reading completely.
        input_value_calc_prop: Some(DfdlProp::Constant("1".to_string())),
        ..Default::default()
    };
    // Explicit 4-byte complex element length.
    // Complex elements with explicit length consume wire bytes even if children are optional/IVC.
    let explicit_complex_props = ResolvedProperties {
        // Fixed explicit byte envelope wraps inner children regardless of their wire size.
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_prop: Some(DfdlProp::Constant(4)),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    // Static initiator `[` makes an otherwise empty sequence require representation.
    // Per DFDL §9.2, delimiter framing turns a zero-member group into a represented term.
    let delim_props = ResolvedProperties {
        // Initiator token `"["` consumes input characters on wire entry.
        initiator_prop: Some(DfdlProp::Constant("[".to_string())),
        ..Default::default()
    };

    // NodeIds intentionally leave gaps (NodeId(1), NodeId(3), NodeId(6)) to test sparse slot safety.
    // Table indexing uses `node_id.0`, so empty gaps must map to `None` cleanly without shifting IDs.
    let terms = vec![
        // NodeId(0): required simple Int (`requires_representation = true`).
        CompiledTerm {
            // Dense starting slot `NodeId(0)`.
            id: NodeId(0),
            name: QName::local("simple"),
            kind: TermKind::Element(CompiledElement {
                // Mandatory singleton scalar element consuming 4 physical wire bytes.
                name: QName::local("simple"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required scalar `[1..1]` strictly requires physical bitstream bytes.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            properties: alloc::sync::Arc::new(clean.clone()),
        },
        // NodeId(2): optional simple Int (`minOccurs = 0`, skipping gap `NodeId(1)`).
        CompiledTerm {
            // Sparse slot leaving `NodeId(1)` unpopulated.
            id: NodeId(2),
            name: QName::local("optSimple"),
            kind: TermKind::Element(CompiledElement {
                // Optional presence (`0..=1`) -> `requires_representation` is `false`.
                name: QName::local("optSimple"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Zero minimum occurrences lets parser match empty input cleanly.
                min_occurs: 0,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            properties: alloc::sync::Arc::new(clean.clone()),
        },
        // NodeId(4): required IVC Int (`has_representation = false`, zero-repr work, skipping gap `NodeId(3)`).
        CompiledTerm {
            // Sparse slot leaving `NodeId(3)` unpopulated.
            id: NodeId(4),
            name: QName::local("ivcElem"),
            kind: TermKind::Element(CompiledElement {
                // Required calculated element: consumes 0 wire bits yet must execute on parse.
                name: QName::local("ivcElem"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required IVC occurrence contributes `has_required_zero_repr_work = true`.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            properties: alloc::sync::Arc::new(ivc_props),
        },
        // NodeId(5): sequence `[optSimple, ivcElem]` -> no strict repr required, but has zero-repr work.
        CompiledTerm {
            // Sequence aggregates optional wire work (`NodeId(2)`) and required IVC work (`NodeId(4)`).
            id: NodeId(5),
            name: QName::local("seqAllOptAndIvc"),
            kind: TermKind::Sequence(CompiledSequence {
                // Combines optional wire term + required zero-repr IVC term.
                members: vec![NodeId(2), NodeId(4)],
            }),
            properties: alloc::sync::Arc::new(clean.clone()),
        },
        // NodeId(7): empty sequence with initiator `[` -> strictly requires representation (skipping gap `NodeId(6)`).
        CompiledTerm {
            // Sparse slot leaving `NodeId(6)` unpopulated.
            id: NodeId(7),
            name: QName::local("delimSeq"),
            kind: TermKind::Sequence(CompiledSequence {
                // Zero members, yet `delim_props` forces initiator wire bytes.
                members: vec![],
            }),
            properties: alloc::sync::Arc::new(delim_props),
        },
        // NodeId(8): choice with one optional branch (`NodeId(2)`) -> does not strictly require repr.
        CompiledTerm {
            // One optional alternative allows matching zero wire bytes across the choice.
            id: NodeId(8),
            name: QName::local("choiceMixed"),
            kind: TermKind::Choice(CompiledChoice {
                // Branch `NodeId(2)` is optional (`minOccurs = 0`), relaxing choice requirement.
                branches: vec![NodeId(0), NodeId(2)],
            }),
            properties: alloc::sync::Arc::new(clean.clone()),
        },
        // NodeId(9): choice where all branches (`NodeId(0)`, `NodeId(7)`) require representation.
        CompiledTerm {
            // Every branch consumes wire bytes, so choice itself requires representation.
            id: NodeId(9),
            name: QName::local("choiceAllReq"),
            kind: TermKind::Choice(CompiledChoice {
                // Both required scalar `NodeId(0)` and delimited sequence `NodeId(7)` require wire bytes.
                branches: vec![NodeId(0), NodeId(7)],
            }),
            properties: alloc::sync::Arc::new(clean.clone()),
        },
        // NodeId(10): complex element with `lengthKind="explicit"` wrapping `seqAllOptAndIvc`.
        CompiledTerm {
            // Explicit 4-byte framing envelope forces wire representation despite non-required children.
            id: NodeId(10),
            name: QName::local("explicitComplex"),
            kind: TermKind::Element(CompiledElement {
                // Complex element holding zero-repr sequence `NodeId(5)` inside a 4-byte box.
                name: QName::local("explicitComplex"),
                type_ir: CompiledType::Complex(NodeId(5)),
                // Required singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            properties: alloc::sync::Arc::new(explicit_complex_props),
        },
    ];

    // Act: lower sparse term slice and validate invariants.
    // `SemanticSchema` stores `Option<SemanticTerm>` indexed by `NodeId(n).0`, so gaps (`1`, `3`, `6`)
    // occupy `None` slots rather than shifting IDs or panicking on bounds.
    let sem = SemanticSchema::lower_with_context(
        // Entry term `NodeId(0)` for sparse lower check.
        NodeId(0),
        // Sparse vector containing intentional ID gaps `1`, `3`, `6`.
        &terms,
        &crate::expr::variables::VariableMap::new(),
    );
    // Invariant verifier must tolerate sparse ID slots cleanly.
    assert!(sem.verify_invariants(&terms).is_ok());

    // Sparse `NodeId` gaps must return `None` across all accessors instead of synthesized `Default` values.
    // Checking both interior gaps (`1`, `3`, `6`) and an out-of-range ID (`99`) proves bounds safety.
    for gap in [NodeId(1), NodeId(3), NodeId(6), NodeId(99)] {
        // Core term and analysis accessors must return `None` for missing slots.
        assert!(sem.semantic_term(gap).is_none());
        assert!(sem.term_analysis(gap).is_none());
        // Expression and suspension accessors must likewise return `None` without panicking.
        assert!(sem.expr_plan(gap).is_none());
        assert!(sem.suspension_plan(gap).is_none());
        // Framing and statement accessors must never synthesize fallback plans for empty gaps.
        assert!(sem.framing_plan(gap).is_none());
        assert!(sem.statement_plan(gap).is_none());
    }

    // Simple element requires representation and has no zero-repr work (`requires_representation == true`).
    // Engine must read/write bitstream data and cannot treat this term as zero-width.
    let a0 = sem.term_analysis(NodeId(0)).unwrap();
    // Consumes physical bitstream bytes; no mandatory zero-repr calculated subtree.
    assert!(a0.requires_representation);
    assert!(!a0.has_required_zero_repr_work);

    // IVC element has no physical representation, but has required zero-repr work
    // (must still be evaluated to insert the calculated element into the Infoset).
    let a4 = sem.term_analysis(NodeId(4)).unwrap();
    // Zero wire representation, yet required `inputValueCalc` execution flags `has_required_zero_repr_work`.
    assert!(!a4.has_representation);
    assert!(!a4.requires_representation);
    assert!(a4.has_required_zero_repr_work);

    // Sequence containing optional simple (skipped) + mandatory IVC:
    // does not strictly require wire representation, yet has required zero-repr work (`ivcElem`).
    let a5 = sem.term_analysis(NodeId(5)).unwrap();
    // Optional wire child leaves sequence non-represented, while IVC child propagates zero-repr work.
    assert!(!a5.requires_representation);
    assert!(a5.has_required_zero_repr_work);

    // Delimited empty sequence strictly requires representation (must match/emit initiator `[`).
    let a7 = sem.term_analysis(NodeId(7)).unwrap();
    // Static initiator `[` forces physical representation even with 0 child terms.
    assert!(a7.requires_representation);
    assert!(!a7.has_required_zero_repr_work);

    // Choice with an optional branch does not strictly require representation; all-required choice does.
    // Branch disjunction requires representation only when every alternative requires representation.
    assert!(!sem.term_analysis(NodeId(8)).unwrap().requires_representation);
    assert!(sem.term_analysis(NodeId(9)).unwrap().requires_representation);

    // Complex element with `lengthKind="explicit"` requires representation (4 bytes) AND preserves
    // child zero-repr work (`seqAllOptAndIvc` -> `ivcElem`).
    // Explicit container length forces wire framing even when children are purely calculated/optional.
    let a10 = sem.term_analysis(NodeId(10)).unwrap();
    // Explicit 4-byte container consumes bytes AND retains child `ivcElem` evaluation obligation.
    assert!(a10.requires_representation);
    assert!(a10.has_required_zero_repr_work);
}

/// Verifies direct `ExprId` handles on `TermExprPlan` for every `ExprOrigin` category,
/// and validates that `context_overflow` emits a conservative diagnostic warning during
/// `validate_query_style_paths`.
///
/// # Why This Matters
///
/// Direct `ExprId` fields on `TermExprPlan` give runtime engines O(1) expression lookup
/// without scanning `ExprInventory`. Meanwhile, when a shared complex type or group is
/// reached through more than `MAX_COMPILE_NODE_CONTEXTS` distinct parent paths, context
/// tracking caps memory usage by setting `context_overflow = true` and surfacing an
/// actionable schema warning instead of silently dropping forward-dependency checks.
///
/// # Scenarios Covered
///
/// 1. All 9 direct expression origins (`Length`, `OccursCount`, `DynamicProperty("initiator")`,
///    `DynamicProperty("terminator")`, `Discriminator`, `Assert(0)`, `AssertMessage(0)`,
///    `SetVariable(0)`, `NewVariableInstance(0)`) populate `TermExprPlan` fields and match
///    `schema.term_expr_entry(root, origin)`.
/// 2. Creating `MAX_COMPILE_NODE_CONTEXTS + 4` distinct parent holders referencing `leaf`
///    sets `context_overflow = true` on `leaf`'s `TermExprPlan` and records a warning
///    containing `"context limit reached"` and `"leaf"`.
///
/// # Why Direct `ExprId` Handles & Overflow Diagnostics Matter
///
/// Caching direct `ExprId` indices directly on `TermExprPlan` gives runtime property/statement
/// hooks O(1) slice access into `expr_inventory()` without hashing or linear scans. Meanwhile,
/// emitting explicit warnings upon `MAX_COMPILE_NODE_CONTEXTS` overflow alerts schema authors when
/// extreme reuse triggers conservative dependency degradation.
///
/// # Normative References
///
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Statements & variable expressions)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
#[test]
fn test_gate_b_direct_expr_id_handles_and_context_overflow_warning() {
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{CompiledAssert, FailureType, TestKind};

    // Arrange: attach dynamic expressions to every direct `ExprOrigin` slot on `root`.
    // Exercises property, delimiting, discriminator, assert, assert-message, and variable bindings together.
    let mut b = SchemaBuilder::new();
    let props = ResolvedProperties {
        // Explicit length controlled by `{ 4 }` (`ExprOrigin::Length`).
        // Precompiled expression determines exact runtime framing bit/byte extent.
        length_kind: LengthKind::Explicit,
        length_prop: Some(DfdlProp::expression(
            // Expression text evaluated at parse/unparse time.
            "{ 4 }",
            // Pre-parsed XPath AST yielding literal integer `4`.
            crate::expr::parse_expr("4").unwrap(),
        )),
        // Expression-driven array count `{ 1 }` (`ExprOrigin::OccursCount`).
        // Precompiled expression controls variable-count array cardinality at parse time.
        occurs_count_kind: OccursCountKind::Expression,
        occurs_count_prop: Some(DfdlProp::expression(
            // Dynamic array count string.
            "{ 1 }",
            // Pre-parsed XPath AST yielding count `1`.
            crate::expr::parse_expr("1").unwrap(),
        )),
        // Dynamic framing delimiters (`ExprOrigin::DynamicProperty("initiator" | "terminator")`).
        // Both initiator and terminator hold `{ '...' }` expressions registered in `TermExprPlan`.
        initiator_prop: Some(DfdlProp::parse_str("{ '[' }").unwrap()),
        terminator_prop: Some(DfdlProp::parse_str("{ ']' }").unwrap()),
        // Expression discriminator (`ExprOrigin::Discriminator`).
        // Commits enclosing Point-of-Uncertainty when `.` evaluates cleanly and `{ fn:true() }` holds.
        discriminator_test_kind: TestKind::Expression,
        discriminator: Some(String::from("{ fn:true() }")),
        discriminator_ast: Some(alloc::boxed::Box::new(
            // Compiled boolean discriminator AST.
            crate::expr::parse_expr("fn:true()").unwrap(),
        )),
        // Expression assert + dynamic failure message (`ExprOrigin::Assert(0)` & `AssertMessage(0)`).
        // Registers both the boolean assertion test and its deferred error-message expression.
        asserts: alloc::vec![CompiledAssert {
            // Evaluate assertion test using compiled XPath AST.
            test_kind: TestKind::Expression,
            // Assert predicate string verifying strictly positive parsed value.
            test_expr: String::from("{ . gt 0 }"),
            test_ast: Some(crate::expr::parse_expr(". gt 0").unwrap()),
            // No regex needed for expression-kind assertions.
            compiled_regex: None,
            // Message expression evaluated only when `. gt 0` returns false.
            message: Some(String::from("{ 'bad val' }")),
            // Hard processing failure on failed predicate.
            failure_type: FailureType::ProcessingError,
        }],
        // Variable assignment (`ExprOrigin::SetVariable(0)`).
        // Stores variable QName, compiled AST (`1 + 2`), and raw expression text.
        set_variables_compiled: alloc::vec![(
            // Target variable QName `$v`.
            QName::local("v"),
            // Compiled addition expression AST.
            Some(crate::expr::parse_expr("1 + 2").unwrap()),
            // Source expression string retained for diagnostics.
            String::from("{ 1 + 2 }"),
        )],
        // Scoped variable initializer (`ExprOrigin::NewVariableInstance(0)`).
        // Allocates `nv` variable scope and evaluates `{ 9 }` upon entering `root`.
        new_variable_instances_compiled: alloc::vec![(
            // Scoped variable QName `$nv`.
            QName::local("nv"),
            // Compiled literal initializer `9`.
            Some(crate::expr::parse_expr("9").unwrap()),
            // Optional initializer expression string.
            Some(String::from("{ 9 }")),
        )],
        ..Default::default()
    };

    // Register root element holding all 9 expression origins and lower to SIR.
    let root = b
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Singleton scalar `xs:int` element hosting all 9 direct expression origins.
                name: QName::local("root"),
                // Plain 32-bit signed integer simple content.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props,
        )
        .unwrap();
    // Designate root and lower through `SchemaBuilder::build_semantic()`.
    b.set_root(root);
    let schema = b.build_semantic().unwrap();

    // Assert: every direct `ExprId` handle on `TermExprPlan` is populated.
    // Storing direct `ExprId` handles avoids linear scans over `expr_inventory()` during parse/unparse.
    let ep = schema.expr_plan(root).unwrap();
    // Direct length and occurrence-count expressions (`ExprOrigin::Length`, `ExprOrigin::OccursCount`).
    assert!(ep.length_expr.is_some());
    assert!(ep.occurs_count_expr.is_some());
    // Dynamic framing delimiter expressions (`initiator`, `terminator`).
    assert!(ep.initiator_expr.is_some());
    assert!(ep.terminator_expr.is_some());
    // Statement expressions: discriminator, 1 assert `(test, message)`, 1 `setVariable`, 1 `NVI`.
    assert!(ep.discriminator_expr.is_some());
    // Assert pair (`Some(test)`, `Some(message)`) populated for the single attached assert.
    assert_eq!(ep.assert_exprs.len(), 1);
    assert!(ep.assert_exprs[0].0.is_some());
    assert!(ep.assert_exprs[0].1.is_some());
    // Variable statement expressions populated for `setVariable` and `newVariableInstance`.
    assert_eq!(ep.set_var_exprs.len(), 1);
    assert!(ep.set_var_exprs[0].is_some());
    assert_eq!(ep.nvi_exprs.len(), 1);
    assert!(ep.nvi_exprs[0].is_some());

    // Assert: `direct_expr_id(origin)` resolves identically to `schema.term_expr_entry(root, origin)`.
    // Verifies 1-to-1 consistency between `TermExprPlan` fast handles and the central `ExprInventory`.
    for origin in [
        // Property expressions on element framing & array occurrences.
        ExprOrigin::Length,
        ExprOrigin::OccursCount,
        ExprOrigin::DynamicProperty("initiator"),
        ExprOrigin::DynamicProperty("terminator"),
        // Attached DFDL statements (discriminator, assert + message, variable actions).
        ExprOrigin::Discriminator,
        ExprOrigin::Assert(0),
        ExprOrigin::AssertMessage(0),
        ExprOrigin::SetVariable(0),
        ExprOrigin::NewVariableInstance(0),
    ] {
        // Verify `TermExprPlan::direct_expr_id(origin)` returns an ID identical to `term_expr_entry`.
        let direct_id = ep.direct_expr_id(origin).flatten().unwrap();
        let entry = schema.term_expr_entry(root, origin).unwrap();
        // Assert ID and owner back-reference parity against `expr_inventory()`.
        assert_eq!(entry.id, direct_id);
        assert_eq!(entry.owner, root);
    }

    // Synthetic `context_overflow`: create > `MAX_COMPILE_NODE_CONTEXTS` distinct paths to `leaf`.
    // Each `h{i}` complex element creates a separate ancestor context reaching `leaf`.
    // `+ 4` guarantees overflow detection triggers reliably regardless of off-by-one boundary semantics.
    let fanout = crate::limits::MAX_COMPILE_NODE_CONTEXTS + 4;
    let mut ob = SchemaBuilder::new();
    // Shared leaf element entered from every holder `h0..h{fanout-1}`.
    let leaf = ob
        .add_term_with_props(
            QName::local("leaf"),
            TermKind::Element(CompiledElement {
                // Target leaf shared across `fanout` distinct complex element callers.
                name: QName::local("leaf"),
                // Plain 32-bit signed integer reused at `fanout` distinct parent paths.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Build `fanout` distinct complex elements `h{i}` all pointing to `leaf`.
    // Loop exceeds `MAX_COMPILE_NODE_CONTEXTS` to verify overflow detection and warning emission.
    let mut seq_members = Vec::with_capacity(fanout);
    for i in 0..fanout {
        // Distinct parent holder `h{i}` wraps shared `leaf` (`CompiledType::Complex(leaf)`).
        let holder = ob
            .add_term_with_props(
                QName::local(&alloc::format!("h{i}")),
                TermKind::Element(CompiledElement {
                    // Unique wrapper element name `h0`, `h1`, ... so each path is distinct.
                    name: QName::local(&alloc::format!("h{i}")),
                    // Wrapper points directly at shared `leaf` so every `h{i}` adds one compile context.
                    type_ir: CompiledType::Complex(leaf),
                    // Mandatory singleton `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Append holder to `rootSeq` member list.
        seq_members.push(holder);
    }
    // Group all `fanout` holders into `rootSeq` and wrap with `overRoot`.
    // Connecting all holders under `rootSeq` reaches `leaf` along `fanout` paths from `overRoot`.
    let root_seq = ob
        .add_term_with_props(
            QName::local("rootSeq"),
            TermKind::Sequence(CompiledSequence {
                // Linearly sequences every holder element under `overRoot`.
                members: seq_members,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Top-level complex root element enclosing `rootSeq`.
    let over_root = ob
        .add_term_with_props(
            QName::local("overRoot"),
            TermKind::Element(CompiledElement {
                // Root element for context-overflow diagnostic verification.
                name: QName::local("overRoot"),
                // Complex container grouping all `fanout` paths.
                type_ir: CompiledType::Complex(root_seq),
                // Mandatory singleton root `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Finalize HIR cleanly first, then invoke `SemanticLowerer::lower_ref` + path validation explicitly.
    ob.set_root(over_root);
    let over_hir = ob.build().unwrap();
    // Lower HIR and run `validate_query_style_paths` to materialize context-overflow warnings.
    let mut over_schema = super::lowering::SemanticLowerer::lower_ref(&over_hir).unwrap();
    // Assert: `leaf` records `context_overflow` and `validate_query_style_paths` emits a diagnostic warning.
    // Confirms `context_overflow` flag is preserved on `TermExprPlan` immediately after lowering.
    assert!(over_schema.expr_plan(leaf).unwrap().context_overflow);
    // Run post-lowering query-path validation pass to emit user-facing warnings onto `over_schema`.
    over_hir.validate_query_style_paths(&mut over_schema).unwrap();
    // Warning text must name both the condition (`"context limit reached"`) and the overflowing node (`"leaf"`).
    // Preserving both tokens makes schema diagnostics actionable for authors of deep/reused schemas.
    assert!(
        // Assert diagnostic list contains explicit context-overflow warning mentioning `"leaf"`.
        over_schema
            .warnings()
            .iter()
            .any(|w| w.contains("context limit reached") && w.contains("leaf")),
        "expected conservative overflow warning, got {:?}",
        over_schema.warnings()
    );
}

/// Verifies that `SemanticSchema::verify_invariants` detects and rejects corrupted
/// SIR graph links, out-of-bounds pool/expression handles, incompatible codec plans,
/// and inconsistent optimization/effect flags.
///
/// # Why This Matters
///
/// Runtime engines (`ParserEngine`, `UnparserEngine`, `dfdl-jit`) trust lowered SIR invariants
/// without re-validating HIR on every element step. This test proves `verify_invariants()`
/// catches graph tampering, dangling pool handles, and contradictory fast-path flags before
/// execution.
///
/// # Mutations Tested (All Must Return `DFDLErrorKind::InternalInvariant`)
///
/// 1. Corrupting `SequencePlan::members[0].member_id` to `NodeId(999)`.
/// 2. Corrupting `ChoicePlan::branches[0].branch_id` to `NodeId(999)`.
/// 3. Corrupting `TermExprPlan::length_expr` to `ExprId(99_999)` and
///    `SemanticTerm::expr_plan_id` to `TermExprPlanId(99_999)`.
/// 4. Replacing an `Int` element's `PhysicalCodecPlan` with `BinaryFloat`.
/// 5. Setting `local_effects = EffectFlags::HAS_DYNAMIC_EXPRESSION` while retaining a
///    constant-length fast-path bit length.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Schema component consistency)
#[test]
fn test_sir06_verify_invariants_rejects_graph_expr_codec_and_opt_mismatches() {
    use crate::error::DFDLErrorKind;
    use crate::io::BitOrder;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::semantic::{ExprId, SemanticTermKind};

    // Baseline 1-bit manually aligned implicit-length binary properties.
    // 1-bit manual alignment ensures codec fast-path guards see pure 32-bit `xs:int` fields.
    let bin_props = ResolvedProperties {
        // Raw binary integer encoding.
        representation: Representation::Binary,
        // 1-bit manual alignment eliminates alignment skip bits.
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        // Implicit `xs:int` width = 32 bits (4 bytes).
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };

    // Arrange: build a valid schema containing a simple Int `f`, a choice `ch -> alt`, and `seq`.
    let mut b = SchemaBuilder::new();
    // Register required 32-bit implicit `xs:int` field `f`.
    // Holds `constant_content_and_value_bits() == Some(32)` so effect tampering trips check #5.
    let f_id = b
        .add_term_with_props(
            QName::local("f"),
            TermKind::Element(CompiledElement {
                // Scalar 32-bit binary integer field used for codec & effect invariant tests.
                name: QName::local("f"),
                // Declared simple type `Int` must match a binary integer codec (rejected if swapped to `BinaryFloat`).
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            bin_props.clone(),
        )
        .unwrap();
    // Register choice branch `alt` (`xs:int`) matched by dispatch key `"1"`.
    // Provides a concrete target inside `ChoicePlan::branches` for mutation check #2.
    let alt_id = b
        .add_term_with_props(
            QName::local("alt"),
            TermKind::Element(CompiledElement {
                // Choice branch element selected when `choiceDispatchKey` yields `"1"`.
                name: QName::local("alt"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Static branch dispatch key matched against enclosing `ch`'s `{ '1' }`.
                choice_branch_key: Some(String::from("1")),
                ..bin_props.clone()
            },
        )
        .unwrap();
    // Register choice `ch` dispatching statically via `{ '1' }` onto `alt`.
    let ch_id = b
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice {
                // Single alternative branch targeted by dispatch key `"1"`.
                branches: vec![alt_id],
            }),
            ResolvedProperties {
                // Constant string expression selects branch `"1"` directly.
                choice_dispatch_key: Some(String::from("{ '1' }")),
                ..bin_props.clone()
            },
        )
        .unwrap();
    // Register enclosing sequence `seq -> [f, ch]`.
    // Provides `SequencePlan::members` entries for mutation check #1.
    let seq_id = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Ordered member pair verified against `SequencePlan::members`.
                members: vec![f_id, ch_id],
            }),
            bin_props.clone(),
        )
        .unwrap();
    // Register complex root element wrapping `seq`.
    let root_id = b
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Complex document root `[1..1]` hosting `seq`.
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            bin_props,
        )
        .unwrap();
    // Finalize HIR and lower to SIR.
    b.set_root(root_id);
    let hir = b.build().unwrap();
    let schema = super::lowering::SemanticLowerer::lower_ref(&hir).unwrap();
    // Baseline unmutated schema must pass all cross-IR and structural invariant checks.
    assert!(schema.verify_invariants(hir.terms()).is_ok());

    // 1. SequencePlan member mismatch
    // Mutating member 0's ID to a nonexistent `NodeId(999)` breaks HIR-vs-SIR graph consistency.
    // Verifier cross-checks each `SequencePlan` member list element-for-element against `CompiledSequence`.
    let mut bad_seq = schema.clone();
    bad_seq.mutate_semantic_term_for_test(seq_id, |s| {
        // Rewrite member 0 inside the lowered `SequencePlan` to point outside the term table.
        if let SemanticTermKind::Sequence(ref mut sp) = s.kind {
            sp.members[0].member_id = NodeId(999);
        }
    });
    // Cross-verification against `hir.terms()` must reject the desynchronized member ID.
    assert_eq!(
        bad_seq.verify_invariants(hir.terms()).unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 2. ChoicePlan branch mismatch
    // Mutating branch 0's ID to `NodeId(999)` breaks `ChoicePlan` consistency against `CompiledChoice`.
    // Ensures corrupted choice dispatch targets cannot reach parse/unparse execution.
    let mut bad_ch = schema.clone();
    bad_ch.mutate_semantic_term_for_test(ch_id, |s| {
        // Rewrite branch 0 inside the lowered `ChoicePlan` to a bogus `NodeId`.
        if let SemanticTermKind::Choice(ref mut cp) = s.kind {
            cp.branches[0].branch_id = NodeId(999);
        }
    });
    // Reject corrupted choice branch link with `InternalInvariant`.
    assert_eq!(
        bad_ch.verify_invariants(hir.terms()).unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 3. Out-of-bounds direct `ExprId` handle & out-of-bounds `TermExprPlanId`
    // Verify both invalid `ExprId` handles inside `TermExprPlan` and invalid `TermExprPlanId`
    // pool indices on `SemanticTerm` are caught before runtime expression indexing.
    // First, inject an out-of-bounds `ExprId` inside `f`'s expression plan.
    let mut bad_expr = schema.clone();
    bad_expr.mutate_expr_plan_for_test(f_id, |ep| {
        // Assign an out-of-bounds handle past the end of `expr_inventory()`.
        ep.length_expr = Some(ExprId(99_999));
    });
    // Dangling `ExprId(99_999)` exceeds `expr_inventory().len()`.
    assert_eq!(
        bad_expr.verify_invariants(hir.terms()).unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );
    // Corrupt `expr_plan_id` pool index on `SemanticTerm` directly.
    // Second, test the outer pool-table indirection itself (`SemanticTerm::expr_plan_id`).
    let mut bad_ep_pool = schema.clone();
    bad_ep_pool.mutate_semantic_term_for_test(f_id, |s| {
        // Assign an out-of-bounds index past the end of `expr_plans`.
        s.expr_plan_id = Some(super::expr_plan::TermExprPlanId(99_999));
    });
    // Dangling `TermExprPlanId(99_999)` exceeds `expr_plans.len()`.
    assert_eq!(
        bad_ep_pool.verify_invariants(hir.terms()).unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 4. Incompatible `PhysicalCodecPlan` vs `DfdlSimpleType`
    // Assigning a `BinaryFloat` codec to an `xs:int` element must trigger `InternalInvariant`.
    // Guards type safety between logical XSD simple type and lowered codec variant.
    let mut bad_codec = schema.clone();
    bad_codec.mutate_semantic_term_for_test(f_id, |s| {
        if let SemanticTermKind::SimpleElement { ref mut codec, .. } = s.kind {
            // Substitute a 32-bit IEEE float codec where the HIR element declares `DfdlSimpleType::Int`.
            *codec = PhysicalCodecPlan::BinaryFloat {
                // Single-precision 32-bit float with static IEEE format and big-endian MSB-first wire layout.
                is_double: false,
                float_rep: super::expr_plan::RuntimeValue::Static(BinaryFloatRep::Ieee),
                explicit_bits: None,
                dynamic_length: false,
                byte_order: super::expr_plan::RuntimeValue::Static(ByteOrder::BigEndian),
                bit_order: BitOrder::MostSignificantBitFirst,
            };
        }
    });
    // Codec-vs-type mismatch must fail loudly rather than panicking or mis-decoding at runtime.
    assert_eq!(
        bad_codec.verify_invariants(hir.terms()).unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 5. Violated `constant_content_and_value_bits` effect flag guard
    // Injecting `HAS_DYNAMIC_EXPRESSION` contradicts `constant_content_and_value_bits() == Some(32)`.
    // Fast-path width caching is only sound when local effects contain no dynamic expressions.
    let mut bad_opt = schema.clone();
    bad_opt.mutate_semantic_term_for_test(f_id, |s| {
        // Tamper with effect flags without clearing constant fast-path length optimization.
        s.analysis.local_effects = EffectFlags::HAS_DYNAMIC_EXPRESSION;
    });
    // Contradictory optimization/effect state must fail invariant verification.
    assert_eq!(
        bad_opt.verify_invariants(hir.terms()).unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );
}

/// Differential execution and invariant verification for `FixedBinarySequencePlan`
/// (fused fixed-width binary sequence fast path) across sub-byte fields, mixed
/// endianness, floats, booleans, and fixed-length ASCII strings.
///
/// # Why This Matters
///
/// `FixedBinarySequencePlan` compiles an eligible ordered sequence into a flat linear
/// bit-step vector, eliminating recursive term traversal overhead. Because this fast path
/// handles sub-byte bit shifting, sign extension, mixed endianness, floats, booleans, and
/// ASCII strings with facets, differential parity against the general engine across all
/// validation modes, truncation offsets, and encoding errors is critical for soundness.
///
/// # Scenarios Covered
///
/// 1. Lowering eligibility: 9 heterogeneous fields totaling 184 bits (23 bytes) qualify
///    for `FixedBinarySequencePlan` with `required_alignment_bits = 8` and
///    `any_step_has_facets = true`.
/// 2. Negative invariant check: corrupting `fbp.total_bits` causes `verify_invariants`
///    to fail with `DFDLErrorKind::InternalInvariant`.
/// 3. Differential parse/unparse parity between the fused fast path and general engine
///    (`with_force_general_exec(true)`) across `ValidationMode::{Off, Limited, Full}`.
/// 4. Truncation parity across every prefix length `0..23` bytes.
/// 5. Malformed ASCII parity (`0xFF` with `encodingErrorPolicy="error"`) yields
///    `DFDLErrorKind::Parse` on both engines.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`encodingErrorPolicy="error"`)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Sub-byte & mixed-endian binary integers)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (IEEE binary floats & doubles)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary booleans)
#[test]
fn test_gate_e_fused_fixed_binary_differential_and_invariants() {
    use crate::error::DFDLErrorKind;
    use crate::io::bitstream::{BitReader, BitWriter};
    use crate::io::sink::VecByteSink;
    use crate::io::source::SliceByteSource;
    use crate::io::traits::BitOrder;
    use crate::kernel::{ParserEngine, UnparserEngine, ValidationMode};
    use crate::schema::builder::SchemaBuilder;

    // Helper closure constructing explicit-bit-length MSB-first binary properties.
    // Sets two's complement integer encoding, explicit bit width, and 1-bit alignment so adjacent
    // sub-byte fields (`3`, `5`, `12` bits) pack seamlessly across byte boundaries.
    let bin_props = |bits: usize, signed: bool, bo: ByteOrder| -> ResolvedProperties {
        // Explicit-width binary layout used across integers, floats, doubles, and booleans.
        let p = ResolvedProperties {
            // Raw binary representation (`Representation::Binary`).
            representation: Representation::Binary,
            // Two's complement / unsigned raw integer representation (not BCD or Packed).
            binary_number_rep: BinaryNumberRep::Binary,
            // Static endianness (`BigEndian` or `LittleEndian`) copied to both fields.
            byte_order: bo,
            byte_order_prop: DfdlProp::Constant(bo),
            // Standard MSB-first bit ordering required for `FixedBinarySequencePlan`.
            bit_order: BitOrder::MostSignificantBitFirst,
            // Explicit bit width (`bits`) overrides implicit type size.
            length_kind: LengthKind::Explicit,
            length: Some(bits),
            length_prop: Some(DfdlProp::Constant(bits)),
            // Measured in bits (`LengthUnits::Bits`) to allow sub-byte (3, 5, 12-bit) fields.
            length_units: LengthUnits::Bits,
            // 1-bit alignment prevents automatic byte padding between adjacent sub-byte fields.
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            ..Default::default()
        };
        // Silence unused `signed` helper parameter (`Signed` vs. `Unsigned` comes from `DfdlSimpleType`).
        let _ = signed;
        p
    };

    // Synthetic mixed-endian + sub-byte + float + double + bool + ASCII sequence (total = 32 + 16 + 32 + 64 + 8 + 32 = 184 bits = 23 bytes).
    // Combines 9 distinct physical codecs so fused step emission is tested end-to-end across byte boundaries.
    let mut b = SchemaBuilder::new();
    // Field 1: 3-bit big-endian unsigned integer (`sub3`, bit span `[0..3)`).
    // Tests extracting unaligned top 3 bits of byte 0 (`0b101` = 5).
    // Unsigned sub-byte extraction must mask without sign extension.
    let f1 = b.add_term_with_props(
        QName::local("sub3"),
        TermKind::Element(CompiledElement {
            // 3-bit unsigned integer spans top nibble bits 7..5 of wire byte 0.
            name: QName::local("sub3"),
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
            // Fixed singleton occurrence `[1..1]` required for flat sequence step fusion.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        bin_props(3, false, ByteOrder::BigEndian),
    ).unwrap();
    // Field 2: 5-bit big-endian signed integer (`sub5`, bit span `[3..8)`, completes byte 0).
    // Tests two's complement sign extension from bit 4 (`0b11110` = -2).
    // Completing byte 0 validates carryless continuation across unaligned bit offsets.
    let f2 = b.add_term_with_props(
        QName::local("sub5"),
        TermKind::Element(CompiledElement {
            // Signed 5-bit two's complement scalar spans bits `[3..8)` before byte-1 boundary.
            name: QName::local("sub5"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Byte),
            // Required singleton occurrence `[1..1]`.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        bin_props(5, true, ByteOrder::BigEndian),
    ).unwrap();
    // Field 3: 12-bit big-endian unsigned integer (`sub12a`, bit span `[8..20)` across byte boundary).
    // Spans full byte 1 (`0xAB`) plus upper nibble of byte 2 (`0xC` -> `0xABC` = 2748).
    // Multi-byte big-endian bitfield tests MSB-first shifting across byte 1 and 2.
    let f3 = b.add_term_with_props(
        QName::local("sub12a"),
        TermKind::Element(CompiledElement {
            // Requires `UnsignedShort` container since 12 bits exceed `UnsignedByte` range (`0..4095`).
            name: QName::local("sub12a"),
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
            // Required singleton occurrence `[1..1]`.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        bin_props(12, false, ByteOrder::BigEndian),
    ).unwrap();
    // Field 4: 12-bit big-endian signed integer (`sub12b`, bit span `[20..32)`, completes 32-bit word 0).
    // Spans lower nibble of byte 2 (`0x7`) plus full byte 3 (`0xFE` -> `0x7FE` = 2046).
    // Unaligned signed bitfield re-aligns the stream onto byte 4 after bit 31.
    let f4 = b.add_term_with_props(
        QName::local("sub12b"),
        TermKind::Element(CompiledElement {
            // Signed 12-bit `xs:short` starting at nibble offset 4 of byte 2.
            name: QName::local("sub12b"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Short),
            // Required singleton occurrence `[1..1]`.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        bin_props(12, true, ByteOrder::BigEndian),
    ).unwrap();
    // Field 5: 16-bit little-endian unsigned integer (`leU16`, bit span `[32..48)`).
    // Exercises little-endian byte swapping (`0x1234` encoded as `[0x34, 0x12]`).
    // Verifies byte-order transitions mid-sequence without flushing the fused plan.
    let f5 = b.add_term_with_props(
        QName::local("leU16"),
        TermKind::Element(CompiledElement {
            // Little-endian 16-bit integer breaks big-endian homogeneity to verify per-step endianness.
            name: QName::local("leU16"),
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
            // Required singleton occurrence `[1..1]`.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        bin_props(16, false, ByteOrder::LittleEndian),
    ).unwrap();
    // Field 6: 32-bit little-endian IEEE 754 single-precision float (`leF32`, bit span `[48..80)`).
    // Exercises little-endian IEEE-754 `f32` decoding/encoding (`-3.5f32`).
    let mut f6_props = bin_props(32, false, ByteOrder::LittleEndian);
    // Keep mutable binding uniform with neighbor field builders.
    let _ = &mut f6_props;
    let f6 = b.add_term_with_props(
        QName::local("leF32"),
        TermKind::Element(CompiledElement {
            // 32-bit IEEE binary float in little-endian wire byte order.
            name: QName::local("leF32"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Float),
            // Required singleton occurrence `[1..1]`.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        f6_props,
    ).unwrap();
    // Field 7: 64-bit big-endian IEEE 754 double-precision float (`beF64`, bit span `[80..144)`).
    // Exercises big-endian IEEE-754 `f64` decoding/encoding (`12.25f64`).
    let f7_props = bin_props(64, false, ByteOrder::BigEndian);
    let f7 = b.add_term_with_props(
        QName::local("beF64"),
        TermKind::Element(CompiledElement {
            // 64-bit IEEE binary double in big-endian wire byte order.
            name: QName::local("beF64"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Double),
            // Required singleton occurrence `[1..1]`.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        f7_props,
    ).unwrap();
    // Field 8: 8-bit binary boolean (`flag`, true=1, false=0, bit span `[144..152)`).
    // Exercises `BinaryBoolean` fast-path step with explicit integer representations `1` / `0`.
    let mut f8_props = bin_props(8, false, ByteOrder::BigEndian);
    // Explicit 1/0 boolean wire reps ensure unambiguous round-trip parse and unparse.
    f8_props.boolean = Some(alloc::boxed::Box::new(crate::schema::ir::BooleanProperties {
        // Wire integer `1` represents logical `true`.
        binary_boolean_true_rep: BinaryBooleanRep::Value(1),
        // Wire integer `0` represents logical `false`.
        binary_boolean_false_rep: BinaryBooleanRep::Value(0),
        ..Default::default()
    }));
    // Register boolean leaf `flag` at `bit [144..152)`.
    let f8 = b.add_term_with_props(
        QName::local("flag"),
        TermKind::Element(CompiledElement {
            // 8-bit binary boolean decoded strictly via `1 -> true` and `0 -> false`.
            name: QName::local("flag"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
            // Required singleton occurrence `[1..1]`.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        f8_props,
    ).unwrap();
    // Field 9: 4-byte ASCII string (`tag`, bit span `[152..184)`) with `maxLength = 4` facet
    // and strict `encodingErrorPolicy="error"` so non-ASCII `0xFF` triggers `DFDLErrorKind::Parse`.
    let mut f9_props = ResolvedProperties {
        // Note: `xs:string` forces Text effective representation even if `representation=Binary` is inherited.
        representation: Representation::Binary,
        // Fixed single-byte ASCII charset so 4 characters map to an exact 32-bit step.
        encoding: EncodingKind::Ascii,
        encoding_prop: DfdlProp::Constant(EncodingKind::Ascii),
        // Match enclosing MSB-first bit order across byte boundaries.
        bit_order: BitOrder::MostSignificantBitFirst,
        // Explicit 4-byte length overrides implicit/delimited string sizing.
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_prop: Some(DfdlProp::Constant(4)),
        // 4 bytes * 8 = 32 bits of fixed ASCII characters.
        length_units: LengthUnits::Bytes,
        // Byte-aligned text field boundary matches accumulated 152 bits (`152 % 8 == 0`).
        alignment: 1,
        alignment_units: AlignmentUnits::Bytes,
        // Enforce strict ASCII validation (`0x00..=0x7F` only).
        encoding_error_policy_error: true,
        ..Default::default()
    };
    // Facet `maxLength = 4` triggers `any_step_has_facets = true` on `FixedBinarySequencePlan`.
    f9_props.facets.max_length = Some(4);
    // Register 4-byte ASCII string leaf `tag` at `bit [152..184)`.
    let f9 = b.add_term_with_props(
        QName::local("tag"),
        TermKind::Element(CompiledElement {
            // 4-byte ASCII string validated against `maxLength = 4` and `encodingErrorPolicy="error"`.
            name: QName::local("tag"),
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        f9_props,
    ).unwrap();

    // Enclosing ordered byte-aligned sequence (`required_alignment_bits = 8`) and root element `Rec`.
    let seq_props = ResolvedProperties {
        // Explicit binary ordered sequence qualifying for fixed-width step fusion.
        representation: Representation::Binary,
        bit_order: BitOrder::MostSignificantBitFirst,
        // 1-byte alignment folds into `FixedBinarySequencePlan::required_alignment_bits = 8`.
        alignment: 1,
        alignment_units: AlignmentUnits::Bytes,
        sequence_kind: SequenceKind::Ordered,
        ..Default::default()
    };
    // Sequence concatenating all 9 fixed-width binary/ASCII steps in wire order.
    let seq_id = b.add_term_with_props(
        QName::local("Seq"),
        TermKind::Sequence(CompiledSequence {
            // Linear sequence order matches exact bitstream field positions `0..184`.
            members: vec![f1, f2, f3, f4, f5, f6, f7, f8, f9],
        }),
        seq_props,
    ).unwrap();
    // Complex root element `Rec` wrapping `Seq`.
    let root_id = b.add_term_with_props(
        QName::local("Rec"),
        TermKind::Element(CompiledElement {
            // Top-level complex record container `[1..1]` entered by parser/unparser engines.
            name: QName::local("Rec"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        ResolvedProperties {
            // Match byte alignment and MSB-first binary properties of `Seq`.
            representation: Representation::Binary,
            bit_order: BitOrder::MostSignificantBitFirst,
            alignment: 1,
            alignment_units: AlignmentUnits::Bytes,
            ..Default::default()
        },
    ).unwrap();
    // Build HIR and lower to `SemanticSchema`.
    // `build().unwrap()` resolves implicit alignment and interns property sets before lowering.
    b.set_root(root_id);
    let hir = b.build().unwrap();
    let schema = super::lowering::SemanticLowerer::lower_ref(&hir).unwrap();

    // 1. `SequencePlan` must qualify for `FixedBinarySequencePlan` with exact `total_bits = 184`.
    // Total bit layout across 9 fields:
    //   [0..3)   sub3   (BE u3)
    //   [3..8)   sub5   (BE i5)
    //   [8..20)  sub12a (BE u12)
    //   [20..32) sub12b (BE i12)
    //   [32..48) leU16  (LE u16)
    //   [48..80) leF32  (LE f32)
    //   [80..144) beF64 (BE f64)
    //   [144..152) flag (8b bool)
    //   [152..184) tag  (4B ASCII with maxLength=4)
    let seq_plan = schema.sequence_plan(seq_id).unwrap();
    let fb = seq_plan.fixed_binary.as_ref().expect("synthetic sequence must qualify");
    // 184 bits == 23 bytes total across all 9 flattened steps.
    // Confirms sub-byte, IEEE float, bool, and fixed ASCII fields all lowered into one linear plan.
    assert_eq!(fb.total_bits, 184);
    assert_eq!(fb.steps.len(), 9);
    // Enclosing byte-aligned sequence requires 8-bit start alignment (`required_alignment_bits == 8`).
    assert_eq!(fb.required_alignment_bits, 8);
    // Field 9's `maxLength = 4` facet sets `any_step_has_facets = true` so `ValidationMode::Limited` runs.
    assert!(fb.any_step_has_facets);

    // 2. Negative invariant check: corrupt total_bits -> verify_invariants fails.
    // Adding 8 bits to `fbp.total_bits` causes a mismatch against the sum of step bit widths.
    let mut bad_sem = schema.clone();
    bad_sem.mutate_semantic_term_for_test(seq_id, |s| {
        if let crate::schema::semantic::SemanticTermKind::Sequence(ref mut sp) = s.kind {
            if let Some(ref mut fbp) = sp.fixed_binary {
                // Corrupt `total_bits` from 184 to 192 while leaving step array unchanged.
                fbp.total_bits = fbp.total_bits.saturating_add(8);
            }
        }
    });
    // Invariant verifier catches `fbp.total_bits != sum(steps)` and fails loudly.
    assert_eq!(
        bad_sem.verify_invariants(hir.terms()).unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 3. Build canonical 23-byte payload.
    // Pack sub-byte integers MSB-first across the first 4 bytes (`0..32` bits).
    let mut payload = vec![
        0b101_11110, // sub3=5, sub5=-2 (0b11110)
        0xAB,
        0xC7,
        0xFE, // sub12a=0xABC (2748), sub12b=0x7FE (2046)
    ];
    // Append little-endian u16, little-endian f32, big-endian f64, boolean 1, and ASCII `"ABCD"`.
    payload.extend_from_slice(&0x1234u16.to_le_bytes()); // leU16
    payload.extend_from_slice(&(-3.5f32).to_bits().to_le_bytes()); // leF32
    payload.extend_from_slice(&12.25f64.to_bits().to_be_bytes()); // beF64
    payload.push(1); // flag = true
    payload.extend_from_slice(b"ABCD"); // tag
    // Assert exact wire length equals `184 / 8 = 23` bytes.
    assert_eq!(payload.len(), 23);

    // 4. Differential parse & unparse check across `ValidationMode`s.
    // Both `Off`, `Limited` (facet-checked), and `Full` modes must match the general engine
    // on infoset output, diagnostic count, and byte-exact unparsed wire output.
    for mode in [ValidationMode::Off, ValidationMode::Limited, ValidationMode::Full] {
        // Parse via fused `FixedBinarySequencePlan` fast path.
        // Fast path reads all 9 steps directly without per-element term recursion.
        let mut r_fast = BitReader::new(SliceByteSource::new(&payload), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut e_fast = ParserEngine::new(&schema, &mut r_fast);
        // Apply validation mode (`Off`, `Limited`, or `Full`) to fused parser.
        e_fast.set_validation_mode(mode);
        let doc_fast = e_fast.parse_document_with_diagnostics().unwrap();

        // Parse via general fallback engine and assert identical infosets & diagnostics.
        // `with_force_general_exec(true)` bypasses the fused plan to verify reference semantics.
        let mut r_gen = BitReader::new(SliceByteSource::new(&payload), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut e_gen = ParserEngine::new(&schema, &mut r_gen).with_force_general_exec(true);
        // Apply matching validation mode to oracle general parser.
        e_gen.set_validation_mode(mode);
        let doc_gen = e_gen.parse_document_with_diagnostics().unwrap();
        // Infoset documents and emitted validation/parse diagnostics must match identically.
        assert_eq!(doc_fast.0, doc_gen.0);
        assert_eq!(doc_fast.1.len(), doc_gen.1.len());

        // Unparse via fused fast path.
        // Serializes sub-byte fields, endianness switches, IEEE floats, boolean, and ASCII tag.
        let mut w_fast = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u_fast = UnparserEngine::new(&schema, &mut w_fast);
        // Enforce identical facet validation mode during fast-path unparsing.
        u_fast.set_validation_mode(mode);
        u_fast.unparse_document(&doc_fast.0).unwrap();

        // Unparse via general engine and verify byte-for-byte identity with input payload.
        // Exercises standard per-member term dispatch as oracle against fused fast-path unparsing.
        let mut w_gen = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u_gen = UnparserEngine::new(&schema, &mut w_gen).with_force_general_exec(true);
        // Enforce matching validation mode on general-engine unparse oracle.
        u_gen.set_validation_mode(mode);
        u_gen.unparse_document(&doc_gen.0).unwrap();

        // Both fast-path and general unparser must reproduce the exact 23-byte wire payload.
        let b_fast = w_fast.into_sink().into_vec();
        let b_gen = w_gen.into_sink().into_vec();
        // Byte-for-byte comparison guarantees zero bit-packing or endianness regressions.
        assert_eq!(b_fast, payload);
        assert_eq!(b_gen, payload);
    }

    // 5. Differential parity across every truncation offset `0..payload.len()`.
    // Ensures short-read EOF errors match the general engine's `DFDLErrorKind` at every byte boundary,
    // including mid-field truncations inside multi-byte floats, doubles, and ASCII strings.
    for trunc in 0..payload.len() {
        // Slice prefix `[0..trunc)` to simulate EOF before complete 23-byte frame.
        let slice = payload.get(..trunc).unwrap_or(&[]);
        // Run fused fast-path parser on truncated prefix.
        // Truncations test partial-byte bit-reader errors before step completion.
        let mut r_fast = BitReader::new(SliceByteSource::new(slice), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut e_fast = ParserEngine::new(&schema, &mut r_fast);
        // Expect parse/EOF error on fast-path engine.
        let err_fast = e_fast.parse_document().unwrap_err();

        // Run general engine on the same truncated prefix and assert identical error classification.
        let mut r_gen = BitReader::new(SliceByteSource::new(slice), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut e_gen = ParserEngine::new(&schema, &mut r_gen).with_force_general_exec(true);
        // Expect matching error kind from general-engine fallback.
        let err_gen = e_gen.parse_document().unwrap_err();
        // Fast path and general engine must agree on exact EOF/Parse error kind at byte `trunc`.
        assert_eq!(err_fast.kind, err_gen.kind, "truncation mismatch at {trunc}");
    }

    // 6. Malformed ASCII byte parity (`encodingErrorPolicy="error"`) cleanly matches general parser.
    // Overwrite byte 22 (`'D'` in `"ABCD"`) with non-ASCII `0xFF` and verify `DFDLErrorKind::Parse`
    // on both engines rather than silent replacement character substitution.
    let mut bad_ascii = payload;
    if let Some(b) = bad_ascii.get_mut(22) {
        // High bit set (`0xFF >= 0x80`) is invalid under strict 7-bit ASCII decoding.
        *b = 0xFF;
    }
    // Parse with both engines on the non-ASCII wire buffer and compare error kinds.
    // Fused fast-path must fail strictly rather than clamping/replacing invalid ASCII octets.
    let err_f = ParserEngine::new(&schema, &mut BitReader::new(SliceByteSource::new(&bad_ascii), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian)).parse_document().unwrap_err();
    // Forced general-engine oracle checks the same strict `encodingErrorPolicy="error"` rule.
    let err_g = ParserEngine::new(&schema, &mut BitReader::new(SliceByteSource::new(&bad_ascii), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian)).with_force_general_exec(true).parse_document().unwrap_err();
    // Both engines must abort with `DFDLErrorKind::Parse` rather than substituting U+FFFD.
    assert_eq!(err_f.kind, DFDLErrorKind::Parse);
    assert_eq!(err_f.kind, err_g.kind);
}

/// Verifies W01 wrapper-sequence alignment folding and W02 exhaustive negative
/// eligibility reasons (`FixedBinaryIneligibilityReason`) for `FixedBinarySequencePlan`.
///
/// # Why This Matters
///
/// Flattening nested sequences into a single `FixedBinarySequencePlan` is only sound if
/// every inner wrapper sequence's alignment boundary divides the cumulative bit offset
/// reached before that wrapper (`cum_bits % align_bits == 0`). When divisibility fails,
/// lowering must reject the fast path with `WrapperAlignmentRequired`. Likewise, recording
/// precise `FixedBinaryIneligibilityReason` diagnostics aids profiling and guarantees every
/// unsupported feature falls back safely to the general engine.
///
/// # Scenarios Covered
///
/// 1. **W01 WrapperAlignmentRequired:** Wrapper sequence `wrap4` requiring 4-byte (32-bit)
///    alignment at cumulative offset 8 bits is rejected with `WrapperAlignmentRequired`.
/// 2. **W01 Wrapper alignment folding:** Wrapper sequence `wrap2` requiring 2-byte (16-bit)
///    alignment at cumulative offset 16 bits succeeds, folding `required_alignment_bits = 16`
///    and `total_bits = 24`.
/// 3. **W02 Negative reasons:**
///    - Empty sequence -> `EmptySequence`.
///    - Unordered sequence -> `UnorderedSequence`.
///    - Hidden group ref, `ParseOnly` policy, `stringAsXml`, and `repType` ->
///      `UnsupportedElementContract`.
///    - BCD integer codec -> `UnsupportedScalarCodec`.
///    - `LeastSignificantBitFirst` bit order -> `BitOrderOrAlignmentMismatch`.
///
/// # Why Wrapper Divisibility Matters
///
/// `FixedBinarySequencePlan` aligns once on entry using `required_alignment_bits`. A nested
/// wrapper sequence at cumulative offset `cum_bits` can omit runtime skip instructions only when
/// `cum_bits % wrapper_align == 0` for every aligned entry point—guaranteeing `lcm(outer, wrapper)`
/// preserves zero inner padding.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment & bit order)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Ordered vs. unordered sequences)
#[test]
fn test_w01_w02_wrapper_alignment_and_negative_eligibility_reasons() {
    use super::sequence::FixedBinaryIneligibilityReason;
    use crate::io::traits::BitOrder;
    use crate::schema::builder::SchemaBuilder;

    // Helper closure constructing explicit-bit-width MSB-first big-endian binary properties.
    // All alignment defaults to 1 bit (`AlignmentUnits::Bits`) unless explicitly tightened by a wrapper.
    let base_bin = |bits: usize| ResolvedProperties {
        // Standard two's-complement big-endian MSB-first binary layout.
        representation: Representation::Binary,
        binary_number_rep: BinaryNumberRep::Binary,
        // Big-endian byte order paired with constant DFDL property sentinel.
        byte_order: ByteOrder::BigEndian,
        byte_order_prop: DfdlProp::Constant(ByteOrder::BigEndian),
        // MSB-first bit numbering required by fixed-binary step fusion.
        bit_order: BitOrder::MostSignificantBitFirst,
        // Fixed explicit length in bits (`bits`).
        length_kind: LengthKind::Explicit,
        length: Some(bits),
        length_prop: Some(DfdlProp::Constant(bits)),
        length_units: LengthUnits::Bits,
        // 1-bit alignment introduces zero padding unless overridden by a wrapper sequence.
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        // Ordered sequence order guarantees deterministic static bit offsets.
        sequence_kind: SequenceKind::Ordered,
        ..Default::default()
    };

    // Helper closure building a required (`[1..1]`), non-nillable scalar `TermKind::Element` with no default value.
    let elem = |name: &str, st: DfdlSimpleType| {
        TermKind::Element(CompiledElement {
            // Element QName matching local test identifier.
            name: QName::local(name),
            // Simple atomic XSD/DFDL leaf type (`UnsignedByte`, `UnsignedShort`, `String`, etc.).
            type_ir: CompiledType::Simple(st),
            // Fixed singleton cardinality avoids optionality/occurs loops in fast binary lowering.
            min_occurs: 1,
            max_occurs: Some(1),
            // Non-nillable contract avoids nil-indicator checking overhead.
            is_nillable: false,
            // No default value synthesis needed on missing occurrences.
            default_value: None,
        })
    };

    // 1. W01 negative case: wrapper sequence with 4-byte (32-bit) alignment at cum_bits=8.
    //    Because `8 % 32 != 0`, inner alignment cannot be folded into outer sequence start alignment.
    let mut b = SchemaBuilder::new();
    // `b0` consumes 8 bits `[0..8)`, placing wrapper `wrap4` at cumulative bit offset 8.
    let b0 = b.add_term_with_props(QName::local("b0"), elem("b0", DfdlSimpleType::UnsignedByte), base_bin(8)).unwrap();
    // `b1` is the 8-bit leaf inside `wrap4`.
    let b1 = b.add_term_with_props(QName::local("b1"), elem("b1", DfdlSimpleType::UnsignedByte), base_bin(8)).unwrap();
    // `wrap4` demands 32-bit boundary alignment (4 bytes), failing divisibility at bit offset 8.
    // Explicitly configure 4-byte alignment on the wrapper sequence itself.
    let mut wrap4_props = base_bin(8);
    wrap4_props.alignment = 4;
    wrap4_props.alignment_units = AlignmentUnits::Bytes;
    // Register misaligned wrapper sequence at cumulative offset 8.
    let wrap4 = b.add_term_with_props(
        QName::local("wrap4"),
        TermKind::Sequence(CompiledSequence { members: vec![b1] }),
        wrap4_props,
    ).unwrap();
    // `outer` sequence concatenates `[b0 (8b), wrap4 (align 32b)]`.
    let seq_bad = b.add_term_with_props(
        QName::local("outer"),
        TermKind::Sequence(CompiledSequence { members: vec![b0, wrap4] }),
        base_bin(8),
    ).unwrap();
    // Root complex element wrapping `outer` so full semantic lowering runs.
    let root_bad = b.add_term_with_props(
        QName::local("root"),
        TermKind::Element(CompiledElement {
            // Top-level record enclosing `outer` for case 1.
            name: QName::local("root"),
            // Complex sequence `seq_bad`.
            type_ir: CompiledType::Complex(seq_bad),
            // Required singleton root occurrence.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        base_bin(8),
    ).unwrap();
    // Build schema and inspect `fixed_binary_ineligibility` on `outer`.
    b.set_root(root_bad);
    let s_bad = b.build_semantic().unwrap();
    let sp_bad = s_bad.sequence_plan(seq_bad).unwrap();
    // Assert: ineligible due to misaligned wrapper sequence at cum_bits = 8 (`8 % 32 != 0`).
    // Confirm fast path stays `None` and diagnostic records `WrapperAlignmentRequired`.
    assert!(sp_bad.fixed_binary.is_none());
    assert_eq!(
        // Wrapper sequence at bit offset 8 cannot eliminate runtime 32-bit alignment skip.
        sp_bad.fixed_binary_ineligibility,
        // Exact negative diagnostic reason emitted by sequence fast-path planner.
        Some(FixedBinaryIneligibilityReason::WrapperAlignmentRequired)
    );

    // 2. W01 positive case: wrapper sequence with 2-byte (16-bit) alignment at cum_bits=16.
    //    Because `16 % 16 == 0`, the wrapper requirement preserves phase and folds into outer start alignment.
    let mut b2 = SchemaBuilder::new();
    // `c0` consumes 16 bits `[0..16)`, placing `wrap2` at cumulative bit offset 16 (2-byte aligned).
    let c0 = b2.add_term_with_props(QName::local("c0"), elem("c0", DfdlSimpleType::UnsignedShort), base_bin(16)).unwrap();
    // `c1` consumes 8 bits `[16..24)` inside `wrap2` for a combined fixed layout of 24 bits.
    let c1 = b2.add_term_with_props(QName::local("c1"), elem("c1", DfdlSimpleType::UnsignedByte), base_bin(8)).unwrap();
    // Configure `wrap2` with 2-byte (16-bit) alignment requirement.
    // At offset 16, `16 % 16 == 0` holds whenever the outer sequence starts on a 16-bit boundary.
    let mut wrap2_props = base_bin(8);
    wrap2_props.alignment = 2;
    wrap2_props.alignment_units = AlignmentUnits::Bytes;
    // Register divisible wrapper sequence at cumulative offset 16.
    let wrap2 = b2.add_term_with_props(
        QName::local("wrap2"),
        TermKind::Sequence(CompiledSequence { members: vec![c1] }),
        wrap2_props,
    ).unwrap();
    // `outer2` sequence concatenates `[c0 (16b), wrap2 (align 16b)]`.
    let seq_ok = b2.add_term_with_props(
        QName::local("outer2"),
        TermKind::Sequence(CompiledSequence { members: vec![c0, wrap2] }),
        base_bin(8),
    ).unwrap();
    // Root complex element wrapping `outer2`.
    let root_ok = b2.add_term_with_props(
        QName::local("root2"),
        TermKind::Element(CompiledElement {
            // Top-level record enclosing `outer2` for case 2.
            name: QName::local("root2"),
            // Complex sequence `seq_ok`.
            type_ir: CompiledType::Complex(seq_ok),
            // Required singleton root occurrence.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        base_bin(8),
    ).unwrap();
    // Build schema and extract folded `FixedBinarySequencePlan`.
    b2.set_root(root_ok);
    let s_ok = b2.build_semantic().unwrap();
    // Assert: wrapper alignment requirement folds into outer plan's `required_alignment_bits = 16`,
    // and total flattened bit length is `16 + 8 = 24` bits.
    let fb_ok = s_ok.sequence_plan(seq_ok).unwrap().fixed_binary.as_ref().unwrap();
    // LCM folding promotes `required_alignment_bits` to 16 bits across the 24-bit flattened plan.
    assert_eq!(fb_ok.required_alignment_bits, 16);
    assert_eq!(fb_ok.total_bits, 24);

    // 3. W02 exhaustive negative ineligibility audit: Empty, Unordered, HiddenGroupRef,
    //    ParseOnly, stringAsXml, repType, UnsupportedScalarCodec (BCD), and BitOrderOrAlignmentMismatch.
    // Helper closure constructing a minimal single-sequence schema to probe `fixed_binary_ineligibility`.
    // Wraps a test leaf (or empty / hidden group child) inside `seq` under `root` and returns the
    // planner's recorded `Option<FixedBinaryIneligibilityReason>`.
    let make_single_seq_reason = |mut child_props: ResolvedProperties,
                                  child_st: DfdlSimpleType,
                                  seq_kind: SequenceKind,
                                  empty: bool,
                                  hidden: bool| -> Option<FixedBinaryIneligibilityReason> {
        let mut bx = SchemaBuilder::new();
        // Construct empty member list, hidden-group wrapper, or single scalar leaf element.
        let seq_children = if empty {
            // Zero members => `EmptySequence`.
            vec![]
        } else if hidden {
            // Build an inner hidden group sequence `hseq -> hl` referenced via `hidden_group_ref`.
            // Register hidden scalar child `hl`.
            let h_leaf = bx
                .add_term_with_props(QName::local("hl"), elem("hl", child_st), base_bin(8))
                .unwrap();
            // Register inner model group sequence `hseq` wrapping `hl`.
            let h_seq = bx
                .add_term_with_props(
                    QName::local("hseq"),
                    TermKind::Sequence(CompiledSequence { members: vec![h_leaf] }),
                    base_bin(8),
                )
                .unwrap();
            // Mark outer sequence member with `hidden_group_ref` to trigger `UnsupportedElementContract`.
            child_props.ext_mut().hidden_group_ref = Some(alloc::string::String::from("hg"));
            let h_elem = bx
                .add_term_with_props(
                    QName::local("he"),
                    TermKind::Sequence(CompiledSequence { members: vec![h_seq] }),
                    child_props,
                )
                .unwrap();
            vec![h_elem]
        } else {
            // Single plain scalar element `ch` with caller-supplied properties under test.
            vec![bx
                .add_term_with_props(QName::local("ch"), elem("ch", child_st), child_props)
                .unwrap()]
        };
        // Outer sequence configured with caller-selected `SequenceKind` (`Ordered` or `Unordered`).
        let mut outer_seq_props = base_bin(8);
        outer_seq_props.sequence_kind = seq_kind;
        // Register target sequence under test (`seq`) whose `SequencePlan::fixed_binary_ineligibility` we inspect.
        let s_id = bx
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: seq_children }),
                outer_seq_props,
            )
            .unwrap();
        // Root element wrapping `seq` so `build_semantic()` lowers the full schema.
        // Without a root complex container, `SemanticLowerer` skips sequence-level planning.
        let r_id = bx
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Test harness root wrapper element.
                    name: QName::local("root"),
                    // Complex type pointing at the probe sequence `seq`.
                    type_ir: CompiledType::Complex(s_id),
                    // Mandatory singleton occurrence.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                base_bin(8),
            )
            .unwrap();
        // Lower schema and return the recorded fixed-binary fast-path ineligibility code.
        bx.set_root(r_id);
        let sch = bx.build_semantic().unwrap();
        sch.sequence_plan(s_id).unwrap().fixed_binary_ineligibility
    };

    // Case 3a: zero members -> `EmptySequence`.
    // Fast-path planner rejects empty sequences because they have zero fixed-binary steps to fuse.
    assert_eq!(
        // Probe empty ordered sequence (`empty = true`).
        make_single_seq_reason(base_bin(8), DfdlSimpleType::UnsignedByte, SequenceKind::Ordered, true, false),
        // Expected negative code for zero-member sequences.
        Some(FixedBinaryIneligibilityReason::EmptySequence)
    );
    // Case 3b: `SequenceKind::Unordered` -> `UnorderedSequence` (DFDL §14.1 unordered floating/tagged lookup).
    // Unordered sequences cannot map to a fixed sequential bit-offset step vector.
    assert_eq!(
        // Probe unordered sequence containing one scalar byte child.
        make_single_seq_reason(base_bin(8), DfdlSimpleType::UnsignedByte, SequenceKind::Unordered, false, false),
        // Expected negative code for unordered sequences.
        Some(FixedBinaryIneligibilityReason::UnorderedSequence)
    );
    // Case 3c: `hiddenGroupRef` requires infoset omission/synthesis -> `UnsupportedElementContract`.
    // Fused fixed-binary parser emits every step into the Infoset directly without hidden-group pruning.
    assert_eq!(
        // Probe sequence wrapping a hidden group reference (`hidden = true`).
        make_single_seq_reason(base_bin(8), DfdlSimpleType::UnsignedByte, SequenceKind::Ordered, false, true),
        // Hidden group refs disqualify fixed-binary step fusion.
        Some(FixedBinaryIneligibilityReason::UnsupportedElementContract)
    );
    // Case 3d: `parseUnparsePolicy="parseOnly"` omits unparse symmetry -> `UnsupportedElementContract`.
    // Asymmetric parse-only elements cannot use symmetric fixed-binary parse/unparse step fusion.
    // Build `ParseOnly` properties; fast path requires symmetric parse/unparse element contracts.
    let mut parse_only = base_bin(8);
    parse_only.parse_unparse_policy = crate::schema::ir::ParseUnparsePolicy::ParseOnly;
    assert_eq!(
        // Probe element with asymmetric `ParseOnly` policy.
        make_single_seq_reason(parse_only, DfdlSimpleType::UnsignedByte, SequenceKind::Ordered, false, false),
        // Parse-only contract cannot enter fixed-binary fast path.
        Some(FixedBinaryIneligibilityReason::UnsupportedElementContract)
    );
    // Case 3e: `stringAsXml="true"` requires Infoset XML subtree projection -> `UnsupportedElementContract`.
    // XML-escaped strings require parsing child XML trees rather than storing a scalar string value.
    // Configure a 2-byte aligned XML-in-string field; fused fast path handles only flat scalars.
    let mut str_xml = base_bin(16);
    str_xml.length_units = LengthUnits::Bytes;
    str_xml.length = Some(2);
    str_xml.length_prop = Some(DfdlProp::Constant(2));
    str_xml.string_as_xml = true;
    str_xml.alignment = 8;
    // Reject `stringAsXml="true"` with `UnsupportedElementContract`.
    assert_eq!(
        // Probe XML-in-string element.
        make_single_seq_reason(str_xml, DfdlSimpleType::String, SequenceKind::Ordered, false, false),
        // XML subtree projection disqualifies flat scalar fusion.
        Some(FixedBinaryIneligibilityReason::UnsupportedElementContract)
    );
    // Case 3f: `dfdlx:repType` enumeration/type-value mapping -> `UnsupportedElementContract`.
    // Requires physical-to-logical `repValues` translation not implemented in the fused scalar loop.
    // Attach external `repType` QName; fast path only handles native XSD simple representations.
    let mut rep_t = base_bin(8);
    rep_t.ext_mut().rep_type = Some(alloc::string::String::from("MyRep"));
    assert_eq!(
        // Probe element carrying `dfdlx:repType`.
        make_single_seq_reason(rep_t, DfdlSimpleType::UnsignedByte, SequenceKind::Ordered, false, false),
        // Logical/physical repType mapping disqualifies fused scalar execution.
        Some(FixedBinaryIneligibilityReason::UnsupportedElementContract)
    );
    // Case 3g: BCD integer representation uses non-standard binary decoding -> `UnsupportedScalarCodec`.
    // Nibbles decode in base-10 rather than raw binary shifts, falling back to `BcdInteger` codec.
    // Note BCD calendars have dedicated fast-path support, whereas standalone BCD integers fall back.
    let mut bcd_p = base_bin(16);
    bcd_p.binary_number_rep = BinaryNumberRep::Bcd;
    assert_eq!(
        // Probe 16-bit BCD unsigned integer element.
        make_single_seq_reason(bcd_p, DfdlSimpleType::UnsignedShort, SequenceKind::Ordered, false, false),
        // Scalar BCD integer falls outside binary/float/packed fast codecs.
        Some(FixedBinaryIneligibilityReason::UnsupportedScalarCodec)
    );
    // Case 3h: `LeastSignificantBitFirst` bit order disqualifies MSB-first fixed binary fast path -> `BitOrderOrAlignmentMismatch`.
    // Fused binary loop operates strictly in `MostSignificantBitFirst` bit ordering.
    // Switching bit order within or onto a sequence prevents flat MSB bit-buffer decoding.
    let mut lsbf_p = base_bin(8);
    lsbf_p.bit_order = BitOrder::LeastSignificantBitFirst;
    assert_eq!(
        // Probe LSBF element inside ordered sequence.
        make_single_seq_reason(lsbf_p, DfdlSimpleType::UnsignedByte, SequenceKind::Ordered, false, false),
        // LSBF bit order triggers `BitOrderOrAlignmentMismatch`.
        Some(FixedBinaryIneligibilityReason::BitOrderOrAlignmentMismatch)
    );
}

/// Verifies that `FixedBinarySequencePlan` lowering enforces the `MAX_FIXED_BINARY_STEPS_PER_PLAN`
/// (`512`) budget cap when a diamond DAG of `GroupRef`s causes exponential step expansion.
///
/// # Why This Matters
///
/// A compact HIR schema graph with shared `GroupRef`s can represent exponentially many
/// flattened field steps (`2^N`). Without enforcing `MAX_FIXED_BINARY_STEPS_PER_PLAN`,
/// flattening a diamond DAG into `FixedBinarySequencePlan` would exhaust memory or cause
/// quadratic compile times. Returning `StepBudgetExceeded` guarantees bounded compile-time
/// work and clean fallback to general recursive execution.
///
/// # Scenario Covered
///
/// - Builds an 11-level binary diamond DAG (`lvl{i}` references `lvl{i-1}` twice via two
///   `GroupRef`s), expanding to `2^11 = 2048` leaf steps (`> 512`).
/// - Asserts `fixed_binary` is `None` and `fixed_binary_ineligibility` is
///   `Some(FixedBinaryIneligibilityReason::StepBudgetExceeded)` without exponential blowup.
///
/// # Normative References
///
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Model groups & `GroupRef` reuse)
#[test]
fn test_w05_diamond_dag_step_budget_cap() {
    use super::sequence::FixedBinaryIneligibilityReason;
    use crate::io::traits::BitOrder;
    use crate::schema::builder::SchemaBuilder;

    // Shared 8-bit MSB-first ordered binary properties reused across every level of the DAG.
    // Explicit 8-bit width keeps every tier 100% fixed-binary eligible except for total step budget.
    let props = ResolvedProperties {
        // Explicit binary representation with raw two's complement decoding.
        representation: Representation::Binary,
        binary_number_rep: BinaryNumberRep::Binary,
        // Big-endian network byte order with MSB-first bit ordering required for fixed-binary fusion.
        byte_order: ByteOrder::BigEndian,
        byte_order_prop: DfdlProp::Constant(ByteOrder::BigEndian),
        bit_order: BitOrder::MostSignificantBitFirst,
        // Explicit 8-bit width per leaf element (`2048 * 8 = 16384` total virtual bits).
        length_kind: LengthKind::Explicit,
        length: Some(8),
        length_prop: Some(DfdlProp::Constant(8)),
        length_units: LengthUnits::Bits,
        // 1-bit alignment avoids intra-sequence padding across replicated DAG nodes.
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        sequence_kind: SequenceKind::Ordered,
        ..Default::default()
    };

    // Arrange: single 8-bit leaf sequence `lvl0` forming the base of the 11-tier DAG.
    // All 2048 virtual steps share this single leaf `NodeId`.
    let mut b = SchemaBuilder::new();
    let leaf = b
        .add_term_with_props(
            // Single underlying scalar byte reused across all `2^11` virtual step slots.
            QName::local("leaf"),
            TermKind::Element(CompiledElement {
                // Single shared 8-bit scalar replicated `2^11` times by diamond `GroupRef` fanout.
                name: QName::local("leaf"),
                // Unsigned 8-bit integer (`0..=255`).
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                // Mandatory singleton `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props.clone(),
        )
        .unwrap();
    // Base sequence `lvl0` contains 1 step (`2^0 = 1`).
    let mut prev_seq = b
        .add_term_with_props(
            // Tier-0 leaf sequence (`1` step wide).
            QName::local("lvl0"),
            TermKind::Sequence(CompiledSequence { members: vec![leaf] }),
            props.clone(),
        )
        .unwrap();

    // 11 doubling levels -> 2^11 = 2048 steps (> MAX_FIXED_BINARY_STEPS_PER_PLAN = 512).
    // Each level creates two GroupRefs pointing to the previous level's sequence (`prev_seq`),
    // keeping the HIR DAG tiny (34 nodes) while doubling the flattened step count at each tier
    // so early bailout on `StepBudgetExceeded` prevents exponential memory growth during lowering.
    for lvl in 1..=11 {
        // First fanout reference `g{lvl}a` -> `prev_seq`.
        let g1 = b
            .add_term_with_props(
                // Left half of diamond tier `lvl` referencing `lvl{lvl - 1}`.
                QName::local(&alloc::format!("g{lvl}a")),
                TermKind::GroupRef(prev_seq),
                props.clone(),
            )
            .unwrap();
        // Second fanout reference `g{lvl}b` -> `prev_seq` (doubles effective leaf count).
        let g2 = b
            .add_term_with_props(
                // Right half of diamond tier `lvl` referencing `lvl{lvl - 1}`.
                QName::local(&alloc::format!("g{lvl}b")),
                TermKind::GroupRef(prev_seq),
                props.clone(),
            )
            .unwrap();
        // Parent ordered sequence combining `[g1, g2]`.
        prev_seq = b
            .add_term_with_props(
                // Merged tier `lvl` sequence (`2^lvl` virtual leaf steps).
                QName::local(&alloc::format!("lvl{lvl}")),
                TermKind::Sequence(CompiledSequence { members: vec![g1, g2] }),
                props.clone(),
            )
            .unwrap();
    }
    // Root element points to `lvl11` (top of the diamond DAG).
    let root = b
        .add_term_with_props(
            // Document root anchoring top tier `lvl11`.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Singleton root element anchored at `lvl11` (2048 virtual leaves).
                name: QName::local("root"),
                // Complex type wraps top diamond node `lvl11`.
                type_ir: CompiledType::Complex(prev_seq),
                // Mandatory singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props,
        )
        .unwrap();
    // Act & Assert: lowering completes cleanly without OOM and records `StepBudgetExceeded`
    // (disabling the fast path so execution falls back gracefully to general recursion).
    b.set_root(root);
    let sch = b.build_semantic().unwrap();
    // Inspect top-level `SequencePlan` on `lvl11` (aborted once step counter exceeded `512`).
    let top_sp = sch.sequence_plan(prev_seq).unwrap();
    // Top sequence must decline fast-path fusion and record exact `StepBudgetExceeded` reason.
    assert!(top_sp.fixed_binary.is_none());
    assert_eq!(
        // Expect graceful step-cap fallback rather than exponential vector expansion.
        top_sp.fixed_binary_ineligibility,
        Some(FixedBinaryIneligibilityReason::StepBudgetExceeded)
    );
}

/// Verifies precompiled `BoundExprOp` fast-path specialization, differential evaluation parity
/// against full AST interpretation, and `verify_invariants` bounds checks.
///
/// # Why This Matters
///
/// Precomputing `BoundExprOp` during SIR lowering removes XPath AST tree-walking from
/// hot runtime hooks (fixed/variable lengths, `lookAhead` choice dispatch, and self-value
/// discriminators). Checking differential parity against `eval_expr` and testing invalid
/// `LookAheadU64` window bounds ensures specialization is both exact and memory-safe.
///
/// # Scenarios Covered
///
/// 1. `BoundExprOp::Literal` for constant length `{ 4 }`.
/// 2. `BoundExprOp::VarSlotLoad` for variable reference `{ $hdrLen }`.
/// 3. `BoundExprOp::LookAheadU64 { offset: 0, bits: 8, cast_to_string: true }` for
///    `{ xs:string(dfdlx:lookAhead(0, 8)) }`.
/// 4. `BoundExprOp::SelfEqLiteral(Long(42))` for discriminator `{ . eq 42 }`.
/// 5. Differential parity between `eval_compiled_expr(..., false)` (fast path) and
///    `eval_compiled_expr(..., true)` / `eval_expr(...)` (full AST interpreter).
/// 6. Negative invariant check: mutating `LookAheadU64 { offset: 500, bits: 32, .. }`
///    exceeds lookahead limits and fails `verify_invariants()`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
#[test]
fn test_w06_bound_expr_op_and_invariant_checks() {
    use super::expr_plan::BoundExprOp;
    use crate::expr::{eval_compiled_expr, eval_expr, parse_expr, ExprContext};
    use crate::infoset::InfosetBuilder;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{CompiledChoice, TestKind};
    use crate::types::InfosetPath;

    // Arrange: define `$hdrLen = 12` and register `xs:` / `dfdlx:` namespace bindings.
    // Pre-defining `$hdrLen` in `SchemaBuilder` assigns a deterministic `VarSlot` used by `VarSlotLoad`.
    let mut b = SchemaBuilder::new();
    b.define_variable(
        QName::local("hdrLen"),
        DfdlSimpleType::Int,
        Some(DfdlValue::Int(12)),
    );

    // Bind `xs:` (XSD cast functions like `xs:string`) and `dfdlx:` (Daffodil extension `dfdlx:lookAhead`).
    let ns = vec![
        (alloc::string::String::from("xs"), alloc::string::String::from(crate::expr::eval::functions::XSD_NS)),
        (alloc::string::String::from("dfdlx"), alloc::string::String::from(crate::expr::eval::functions::DFDLX_NS)),
    ];

    // Property set for literal length `{ 4 }` -> lowers to `BoundExprOp::Literal`.
    // Constant expression folds completely during expression specialization.
    let mut e_lit_props = ResolvedProperties {
        in_scope_namespaces: ns.clone(),
        ..Default::default()
    };
    e_lit_props.length_kind = LengthKind::Explicit;
    e_lit_props.length_prop = Some(DfdlProp::expression(
        alloc::string::String::from("{ 4 }"),
        parse_expr("4").unwrap(),
    ));
    // Property set for variable length `{ $hdrLen }` -> lowers to `BoundExprOp::VarSlotLoad`.
    // Pre-binds `$hdrLen` to its numeric `VarSlot` to avoid runtime QName hash lookup.
    let mut e_var_props = ResolvedProperties {
        in_scope_namespaces: ns.clone(),
        ..Default::default()
    };
    e_var_props.length_kind = LengthKind::Explicit;
    e_var_props.length_prop = Some(DfdlProp::expression(
        alloc::string::String::from("{ $hdrLen }"),
        parse_expr("$hdrLen").unwrap(),
    ));
    // Property set for lookAhead choice dispatch `{ xs:string(dfdlx:lookAhead(0, 8)) }`
    // -> lowers to `BoundExprOp::LookAheadU64 { offset: 0, bits: 8, cast_to_string: true }`.
    // Specializes cast + lookAhead directly so choice dispatch avoids XPath AST interpreter overhead.
    let mut e_la_str_props = ResolvedProperties {
        in_scope_namespaces: ns.clone(),
        ..Default::default()
    };
    e_la_str_props.choice_dispatch_key = Some(alloc::string::String::from("{ xs:string(dfdlx:lookAhead(0, 8)) }"));
    e_la_str_props.choice_dispatch_key_ast = Some(alloc::boxed::Box::new(parse_expr("xs:string(dfdlx:lookAhead(0, 8))").unwrap()));

    // Property set for self-comparison discriminator `{ . eq 42 }`
    // -> lowers to `BoundExprOp::SelfEqLiteral(DfdlValue::Long(42))`.
    // Discriminators testing `. eq <const>` run via direct self-value equality without AST traversal.
    let mut e_self_eq_props = ResolvedProperties {
        in_scope_namespaces: ns,
        ..Default::default()
    };
    // Mark expression-kind discriminator testing `. eq 42` alongside choice branch key `"42"`.
    e_self_eq_props.discriminator_test_kind = TestKind::Expression;
    e_self_eq_props.discriminator = Some(alloc::string::String::from("{ . eq 42 }"));
    e_self_eq_props.discriminator_ast = Some(alloc::boxed::Box::new(parse_expr(". eq 42").unwrap()));
    e_self_eq_props.choice_branch_key = Some(alloc::string::String::from("42"));

    // Assemble elements, choice, sequence, and root, then lower to SIR.
    // `eLit`: `UnsignedInt` with literal length `{ 4 }`.
    let l_id = b.add_term_with_props(
        QName::local("eLit"),
        TermKind::Element(CompiledElement {
            // Exercises constant folding into `BoundExprOp::Literal`.
            name: QName::local("eLit"),
            // Unsigned 32-bit binary integer element.
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
            // Required singleton occurrence `[1..1]`, non-nillable.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        e_lit_props,
    ).unwrap();
    // `eVar`: `UnsignedInt` with variable-backed length `{ $hdrLen }`.
    let v_id = b.add_term_with_props(
        QName::local("eVar"),
        TermKind::Element(CompiledElement {
            // Exercises slot pre-binding into `BoundExprOp::VarSlotLoad`.
            name: QName::local("eVar"),
            // Unsigned 32-bit binary integer element.
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
            // Required singleton occurrence `[1..1]`, non-nillable.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        e_var_props,
    ).unwrap();
    // `eSelf`: choice branch with key `"42"` and discriminator `{ . eq 42 }`.
    let s_id = b.add_term_with_props(
        QName::local("eSelf"),
        TermKind::Element(CompiledElement {
            // Exercises specialization into `BoundExprOp::SelfEqLiteral`.
            name: QName::local("eSelf"),
            // Signed 32-bit integer branch selected by `choiceBranchKey = "42"`.
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            // Required singleton occurrence `[1..1]`, non-nillable.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        e_self_eq_props,
    ).unwrap();
    // `ch`: Choice dispatching via `{ xs:string(dfdlx:lookAhead(0, 8)) }`.
    let c_id = b.add_term_with_props(
        QName::local("ch"),
        TermKind::Choice(CompiledChoice { branches: vec![s_id] }),
        e_la_str_props,
    ).unwrap();
    // Sequence grouping `[eLit, eVar, ch]` under `root`.
    let seq_id = b.add_term_with_props(
        QName::local("seq"),
        TermKind::Sequence(CompiledSequence { members: vec![l_id, v_id, c_id] }),
        ResolvedProperties::default(),
    ).unwrap();
    // Complex root element wrapping `seq`.
    let root = b.add_term_with_props(
        QName::local("root"),
        TermKind::Element(CompiledElement {
            // Singleton root wrapping `seq` for complete `SemanticLowerer` specialization pass.
            name: QName::local("root"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        ResolvedProperties::default(),
    ).unwrap();
    // Lower HIR via `SemanticLowerer::lower_ref` so `BoundExprOp` specialization executes.
    b.set_root(root);
    let hir = b.build().unwrap();
    let sch = super::lowering::SemanticLowerer::lower_ref(&hir).unwrap();

    // Assert: each expression is bound to its expected `BoundExprOp` variant.
    // Compiled `BoundExprOp` variants bypass full XPath AST interpretation on hot length,
    // lookahead dispatch, and discriminator paths.
    // `{ 4 }` compiles to `BoundExprOp::Literal`.
    let e_lit = sch.term_expr_entry(l_id, ExprOrigin::Length).unwrap();
    assert!(matches!(e_lit.bound_op, Some(BoundExprOp::Literal(_))));

    // `{ $hdrLen }` compiles to `BoundExprOp::VarSlotLoad` with pre-resolved slot.
    let e_var = sch.term_expr_entry(v_id, ExprOrigin::Length).unwrap();
    assert!(matches!(e_var.bound_op, Some(BoundExprOp::VarSlotLoad(_))));

    // `{ xs:string(dfdlx:lookAhead(0, 8)) }` compiles to `LookAheadU64` with string cast.
    // Confirms nested `xs:string(...)` around `dfdlx:lookAhead` folds into `cast_to_string = true`.
    let e_la = sch.term_expr_entry(c_id, ExprOrigin::ChoiceDispatchKey).unwrap();
    assert_eq!(
        e_la.bound_op,
        Some(BoundExprOp::LookAheadU64 {
            // Look ahead 0 bits past current cursor.
            offset: 0,
            // Read unsigned 8-bit byte for tag dispatch.
            bits: 8,
            // Wrap integer value in `xs:string(...)` to compare against `choiceBranchKey`.
            cast_to_string: true
        })
    );

    // `{ . eq 42 }` compiles to `SelfEqLiteral(Long(42))`.
    let e_disc = sch.term_expr_entry(s_id, ExprOrigin::Discriminator).unwrap();
    assert_eq!(e_disc.bound_op, Some(BoundExprOp::SelfEqLiteral(DfdlValue::Long(42))));

    // Differential eval parity for `LookAheadU64` + `VarSlotLoad` + `SelfEqLiteral`.
    /// Deterministic mock lookahead callback returning `(off + bits) ^ 0xAB` for differential tests.
    ///
    /// # Arguments
    ///
    /// - `off`: Bit offset ahead of current cursor.
    /// - `bits`: Number of bits to inspect (must fit in `u64`/`u128`).
    fn mock_la(off: usize, bits: usize) -> crate::error::DFDLResult<u128> {
        // Compute bit-mixed deterministic nibble pattern for bit-window assertions.
        Ok(((off as u128) + (bits as u128)) ^ 0xAB)
    }
    // Prepare `ExprContext` wired with `VariableMap` and mock lookahead function.
    // Root context path handles top-level length and choice-dispatch expressions.
    let root_p = InfosetPath::root();
    let mut ctx_fast = ExprContext::new(None, &root_p, &[]);
    // Inject schema variable slots so `VarSlotLoad` resolves `$hdrLen` directly.
    ctx_fast.variable_map = Some(sch.variable_map());
    // Attach mock bitstream lookahead oracle so `LookAheadU64` returns a predictable value.
    ctx_fast.lookahead_fn = Some(&mock_la);

    // Verify fast-path (`force_ast = false`) vs. forced AST (`force_ast = true`) equivalence
    // for `VarSlotLoad` and `LookAheadU64`.
    // Both paths must agree on `$hdrLen = 12` and cast `(0 + 8) ^ 0xAB` to identical string `"163"`.
    assert_eq!(
        // Fast specialized variable load (`$hdrLen` via `VarSlot`).
        eval_compiled_expr(e_var, &mut ctx_fast, false).unwrap(),
        // Reference full XPath AST variable lookup (`$hdrLen` by QName).
        eval_compiled_expr(e_var, &mut ctx_fast, true).unwrap()
    );
    assert_eq!(
        // Fast specialized lookahead + string cast (`"163"`).
        eval_compiled_expr(e_la, &mut ctx_fast, false).unwrap(),
        // Reference full XPath AST interpretation (`"163"`).
        eval_compiled_expr(e_la, &mut ctx_fast, true).unwrap()
    );

    // Verify `SelfEqLiteral` matches full AST evaluation against a populated `InfosetBuilder`.
    // `eSelf` is pushed with value `Int(42)`, so `{ . eq 42 }` must evaluate to `Boolean(true)` on both paths.
    // Confirms `DfdlValue::Int(42)` unboxes cleanly against `SelfEqLiteral(DfdlValue::Long(42))`.
    let mut ib = InfosetBuilder::new();
    ib.push_simple_value_with_location(QName::local("eSelf"), DfdlValue::Int(42), false, None)
        .unwrap();
    // Point current infoset cursor directly at `/eSelf` so `.` resolves to `Int(42)`.
    let self_p = InfosetPath::parse("/eSelf");
    let mut ctx_self = ExprContext::new(None, &self_p, &[]);
    // Attach active `InfosetBuilder` holding `/eSelf`.
    ctx_self.builder = Some(&ib);
    assert_eq!(
        // Specialized `SelfEqLiteral` equality test against `.` (`Int(42) == Long(42)` -> `true`).
        eval_compiled_expr(e_disc, &mut ctx_self, false).unwrap(),
        // Full XPath AST interpreter evaluation of `. eq 42`.
        eval_expr(e_disc.ast.as_ref().unwrap(), &mut ctx_self).unwrap()
    );

    // Negative invariant check: corrupt `BoundExprOp` bounds -> `verify_invariants` fails.
    // `offset: 500, bits: 32` violates the lookahead bit-window invariant (`offset + bits` exceeds bounds).
    // Prevents oversized compile-time lookahead offsets from slipping into runtime bitstream reads.
    let mut bad_sem = sch.clone();
    bad_sem.mutate_expr_inventory_for_test(|inv| {
        if let Some(first_la) = inv
            .iter_mut()
            .find(|e| matches!(e.bound_op, Some(BoundExprOp::LookAheadU64 { .. })))
        {
            first_la.bound_op = Some(BoundExprOp::LookAheadU64 {
                offset: 500,
                bits: 32,
                cast_to_string: false,
            });
        }
    });
    // Assert: every entry matches `SemanticLowerer` invariants, and corrupted `bad_sem` fails.
    assert!(bad_sem.verify_invariants(hir.terms()).is_err());
}

/// Verifies compiled `lookAhead` choice dispatch tables (`ChoiceParseDispatch::Direct`)
/// and the strict `single_byte_tag` / JIT-compatibility contract.
///
/// # Why This Matters
///
/// JIT choice dispatch requires inspecting an aligned 8-bit tag at bit offset `0` where
/// every branch has a unique single-byte integer tag. Coercing a literal `"T"` key (even if
/// `"T"` is ASCII `84`), coercing multi-key branches, or allowing non-zero `offset_bits`
/// into `single_byte_tag` would silently mis-dispatch choices or break `dfdl:choiceBranchKey`
/// semantics. For 16-bit lookAhead (`ext:lookAhead(0, 16)`), lowering must omit the 256-entry
/// `byte_lut` and populate sorted `int_keys` for O(log N) binary search.
///
/// # Scenarios Covered
///
/// - **Non-numeric / multi-key branches under `Direct` dispatch:** `"T"` (with initiator `"T"`)
///   and `"68 69"` with `choiceBranchKeyRanges="100 105"` must NOT coerce to `single_byte_tag`.
/// - **Non-zero offset `ext:lookAhead(8, 8)`:** `is_jit_dispatch_compatible() == false`;
///   `la.lookup_u64` matches integer keys `68`, `69`, and range `100..=105`, while rejecting `84` (`'T'`).
/// - **16-bit `ext:lookAhead(0, 16)`:** Populates sorted `int_keys` (`[(0x1234, NodeId(0))]`)
///   with `byte_lut = None` and `is_jit_dispatch_compatible() == false`.
///
/// # Why Single-Byte vs. Multi-Bit LookAhead Guards Exist
///
/// Only byte-aligned 8-bit lookAhead at `offset_bits == 0` with numeric 0..=255 keys can populate
/// the O(1) 256-entry `byte_lut` or JIT `single_byte_tag` fast path. Non-numeric string keys
/// (`"T"`), discrete multi-keys/ranges, shifted offsets (`offset_bits = 8`), and 16-bit keys must
/// fall back to `int_keys` binary search or generic XPath dispatch.
///
/// # Normative References
///
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Direct choice dispatch & branch key ranges)
#[test]
fn test_compiled_lookahead_dispatch_and_single_byte_tag_contract() {
    use crate::expr::parse_expr;
    use crate::schema::builder::SchemaBuilder;

    // Arrange: build a single-branch `Choice` (`ext:lookAhead(8, 8)`) and a 16-bit `lookAhead(0, 16)` choice.
    let mut b = SchemaBuilder::new();
    // Bind `fn:` and DFDL extension `ext:` namespaces for `ext:lookAhead` AST resolution.
    // Standard XPath + DFDL extension URIs allow the compiler to recognize `ext:lookAhead`.
    let ns_env = alloc::vec![
        (
            // Standard XPath 2.0 function prefix (`fn:string`).
            String::from("fn"),
            // Official W3C XPath Functions namespace URI.
            String::from("http://www.w3.org/2005/xpath-functions"),
        ),
        (
            // Daffodil / DFDL extension prefix (`ext:lookAhead`).
            String::from("ext"),
            // Official DFDL 1.0 extension namespace URI.
            String::from("http://www.ogf.org/dfdl/dfdl-1.0/extensions"),
        ),
    ];

    // Branch 0 (`t`): non-numeric branch key `"T"` with ASCII initiator `"T"`.
    // Under `Direct` dispatch, `"T"` is a literal dispatch key string (not an unsigned integer byte),
    // so it must NOT be coerced to `single_byte_tag = Some(84)`.
    let br_t_props = ResolvedProperties {
        // String key `"T"` equals ASCII byte 84, testing against accidental ASCII-byte coercion.
        choice_branch_key: Some(String::from("T")),
        // Static ASCII initiator `'T'` provides redundant framing but does not imply byte-tag JIT dispatch.
        initiator_prop: Some(crate::schema::ir::DfdlProp::Constant(String::from("T"))),
        ..Default::default()
    };
    // Required singleton unsigned-byte branch `t` (`NodeId(0)`).
    let br_t = simple_elem_term(0, "t", DfdlSimpleType::UnsignedByte, 1, Some(1), false, br_t_props);

    // Branch 1 (`n`): multi-key `"68 69"` plus inclusive range `100..=105`.
    // Multiple discrete branch keys likewise forbid collapsing to a single `single_byte_tag`.
    let br_num_props = ResolvedProperties {
        // Space-separated list `"68 69"` plus closed interval `"100 105"` map multiple integers to `n`.
        choice_branch_key: Some(String::from("68 69")),
        // Inclusive numeric key range `[100..=105]`.
        choice_branch_key_ranges: Some(String::from("100 105")),
        ..Default::default()
    };
    // Required singleton unsigned-byte branch `n` (`NodeId(1)`).
    let br_num = simple_elem_term(1, "n", DfdlSimpleType::UnsignedByte, 1, Some(1), false, br_num_props);

    // Choice dispatching at bit offset 8, reading 8 bits (`ext:lookAhead(8, 8)`).
    // Non-zero `offset_bits = 8` disqualifies JIT single-byte tag dispatch at offset 0.
    let ch_props = ResolvedProperties {
        // Dynamic XPath expression reading 1 byte starting at offset +8 bits and casting to string.
        choice_dispatch_key: Some(String::from("{ fn:string(ext:lookAhead(8, 8)) }")),
        // Compiled AST used by lowering to recognize direct lookAhead dispatch.
        choice_dispatch_key_ast: Some(alloc::boxed::Box::new(
            parse_expr("fn:string(ext:lookAhead(8, 8))").unwrap(),
        )),
        // Supply `fn:` and `ext:` namespace URI bindings so lowering recognizes `ext:lookAhead`.
        in_scope_namespaces: ns_env.clone(),
        ..Default::default()
    };
    // Compiled choice node spanning `[NodeId(0) (t), NodeId(1) (n)]`.
    let ch = CompiledTerm {
        // Choice node `NodeId(2)` dispatching between `t` and `n`.
        id: NodeId(2),
        name: QName::local("ch"),
        // Declare `[t(0), n(1)]` in exact HIR schema order.
        kind: TermKind::Choice(CompiledChoice {
            // Two candidate branches tested against `lookAhead(8, 8)` dispatch key.
            branches: alloc::vec![NodeId(0), NodeId(1)],
        }),
        properties: alloc::sync::Arc::new(ch_props),
    };
    // Insert branches and choice in matching `NodeId` order `(0, 1, 2)` and wrap in `root`.
    b.add_term_with_props(QName::local("t"), br_t.kind, (*br_t.properties).clone()).unwrap();
    b.add_term_with_props(QName::local("n"), br_num.kind, (*br_num.properties).clone()).unwrap();
    // Register choice `NodeId(2)` after both branch elements are added.
    let ch_id = b.add_term_with_props(QName::local("ch"), ch.kind, (*ch.properties).clone()).unwrap();
    // Root element wrapping choice `ch_id`.
    let root_id = b
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Singleton complex root anchoring `ch_id` so lowering runs full choice analysis.
                name: QName::local("root"),
                // Complex choice container.
                type_ir: CompiledType::Complex(ch_id),
                // Required singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Designate document root before building SIR.
    b.set_root(root_id);

    // Act: lower choice schema and inspect `ChoicePlan` dispatch metadata.
    let sem = b.build_semantic().unwrap();
    let cp = sem.choice_plan(ch_id).expect("choice plan");

    // `"T"` under `Direct` dispatch must NOT coerce into `single_byte_tag = 84`.
    assert_eq!(cp.branches[0].single_byte_tag, None);
    // Multi-key `"68 69"` must NOT coerce into a single-byte tag either.
    assert_eq!(cp.branches[1].single_byte_tag, None);
    // Non-zero offset `lookAhead(8, 8)` is NOT JIT compatible.
    assert!(!cp.is_jit_dispatch_compatible());

    // Assert `Direct` lookahead metadata and `lookup_u64` key/range matching.
    match &cp.parse_dispatch {
        ChoiceParseDispatch::Direct {
            // Captured specialized 8-bit shifted lookahead dispatcher.
            lookahead: Some(la),
            // Compiled numeric key ranges `[100..=105]` for branch 1.
            key_ranges,
            ..
        } => {
            // Confirm compiled lookahead parameters match `ext:lookAhead(8, 8)` with `fn:string`.
            // Bit offset 8 + width 8 + string cast flag preserve the exact expression contract.
            assert_eq!(la.offset_bits, 8);
            assert_eq!(la.bit_count, 8);
            assert!(la.cast_to_string);
            // `84` ('T') does not parse as numeric key when `lookAhead` dispatches via integer keys.
            assert_eq!(la.lookup_u64(84, key_ranges), None);
            // `68` and `69` match discrete keys in `choiceBranchKey="68 69"`.
            assert_eq!(la.lookup_u64(68, key_ranges), Some(NodeId(1)));
            assert_eq!(la.lookup_u64(69, key_ranges), Some(NodeId(1)));
            // `102` falls inside inclusive `choiceBranchKeyRanges="100 105"`.
            assert_eq!(la.lookup_u64(102, key_ranges), Some(NodeId(1)));
        }
        // Fail loudly if `Direct` dispatch did not populate `lookahead`.
        other => panic!("expected Direct lookahead dispatch, got {other:?}"),
    }

    // Also verify 16-bit lookAhead populates sorted `int_keys` without string formatting.
    let mut b16 = SchemaBuilder::new();
    // `4660` == `0x1234` in decimal, testing 16-bit integer dispatch lookup.
    // Single 16-bit dispatch key guarantees a sorted table entry rather than a 65536-byte LUT.
    let k16 = simple_elem_term(
        // Branch `a` (`NodeId(0)`) keyed by decimal `4660` (`0x1234`).
        0,
        "a",
        DfdlSimpleType::UnsignedShort,
        1,
        Some(1),
        false,
        ResolvedProperties {
            // Decimal string `"4660"` parses as `0x1234` inside `int_keys`.
            choice_branch_key: Some(String::from("4660")),
            ..Default::default()
        },
    );
    b16.add_term_with_props(QName::local("a"), k16.kind, (*k16.properties).clone()).unwrap();
    // Choice reading 16 bits at offset 0 (`ext:lookAhead(0, 16)`).
    let ch16_id = b16
        .add_term_with_props(
            QName::local("ch16"),
            TermKind::Choice(CompiledChoice {
                // Single 16-bit keyed branch `NodeId(0)`.
                branches: alloc::vec![NodeId(0)],
            }),
            ResolvedProperties {
                // 16-bit lookAhead expression omits `byte_lut` because key space exceeds 8 bits.
                choice_dispatch_key: Some(String::from("{ fn:string(ext:lookAhead(0, 16)) }")),
                // Pre-parsed AST for `ext:lookAhead(0, 16)` wrapped in `fn:string`.
                choice_dispatch_key_ast: Some(alloc::boxed::Box::new(
                    parse_expr("fn:string(ext:lookAhead(0, 16))").unwrap(),
                )),
                // Retain `fn:` and `ext:` prefix bindings in secondary builder.
                in_scope_namespaces: ns_env,
                ..Default::default()
            },
        )
        .unwrap();
    // Complex root wrapping `ch16_id`.
    let root16 = b16
        .add_term(
            QName::local("root16"),
            TermKind::Element(CompiledElement {
                // Singleton root element enclosing 16-bit dispatch choice.
                name: QName::local("root16"),
                // Complex choice container `ch16_id`.
                type_ir: CompiledType::Complex(ch16_id),
                // Required singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Designate root and lower 16-bit dispatch schema.
    b16.set_root(root16);
    // Lower the 16-bit choice schema and verify binary-search `int_keys`.
    let sem16 = b16.build_semantic().unwrap();
    let cp16 = sem16.choice_plan(ch16_id).unwrap();
    // 16-bit lookAhead uses `int_keys` instead of 256-entry `byte_lut`, and is not JIT-compatible.
    assert!(!cp16.is_jit_dispatch_compatible());
    if let ChoiceParseDispatch::Direct {
        // Expect populated 16-bit lookahead descriptor.
        lookahead: Some(la16),
        // Discrete-key range slice (empty here).
        key_ranges,
        ..
    } = &cp16.parse_dispatch
    {
        // `byte_lut` is omitted for `> 8`-bit lookAhead; binary search runs over `int_keys`.
        assert!(la16.byte_lut.is_none());
        // Sorted integer table maps `0x1234` (`4660`) -> `NodeId(0)`.
        assert_eq!(la16.int_keys, alloc::vec![(0x1234, NodeId(0))]);
        // Exact hit on `0x1234` returns `NodeId(0)`; unmapped `0x9999` returns `None`.
        assert_eq!(la16.lookup_u64(0x1234, key_ranges), Some(NodeId(0)));
        assert_eq!(la16.lookup_u64(0x9999, key_ranges), None);
    } else {
        // Fail loudly if `ChoiceParseDispatch::Direct` was not selected.
        panic!("expected Direct lookAhead(0, 16) dispatch");
    }
}

/// Verifies W07 pre-interning of `Arc<ResolvedProperties>` after implicit alignment
/// resolution in `SchemaBuilder::build()`.
///
/// # Why This Matters
///
/// `ResolvedProperties` is a large property bag during HIR construction. Pre-interning
/// *before* implicit alignment resolution would either leave unresolved defaults or fail
/// to deduplicate terms whose implicit alignment resolves to the same value (4 bytes for
/// binary `xs:int` vs. 1 byte for complex elements). Running pre-interning *after*
/// alignment resolution maximizes `Arc` sharing across sibling terms.
///
/// # Invariants Verified
///
/// - Simple binary `xs:int` siblings (`s1`, `s2`) resolve implicit alignment to `4` bytes
///   and share the exact same `Arc` allocation (`Arc::ptr_eq`).
/// - Complex element siblings (`c1`, `c2`) resolve implicit alignment to `1` byte and
///   likewise share a deduplicated `Arc` instance.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Implicit alignment by type & representation)
#[test]
fn test_w07_pre_intern_implicit_alignment_arc_sharing() {
    use alloc::sync::Arc;
    use crate::schema::builder::SchemaBuilder;

    // Arrange: template properties with `alignment_is_implicit = true` and `Bytes` units.
    // Leaving `alignment_is_implicit = true` asks `SchemaBuilder::build()` to derive DFDL §12.1 defaults.
    let mut b = SchemaBuilder::new();
    let mut imp_props = ResolvedProperties::default();
    // Opt into DFDL §12.1 implicit alignment computation for binary simple vs. complex terms.
    imp_props.ext_mut().alignment_is_implicit = true;
    // Binary representation drives 4-byte alignment on `xs:int` vs. 1-byte on complex elements.
    imp_props.representation = Representation::Binary;
    // Interpret computed implicit alignment count in bytes (`AlignmentUnits::Bytes`).
    imp_props.alignment_units = AlignmentUnits::Bytes;

    // Arrange: two identical simple binary `xs:int` elements (`s1`, `s2`) -> DFDL §12.1 implicit
    // alignment resolves to 4 bytes (32 bits) for binary `Int`.
    // Because both elements initially carry distinct clones of `imp_props` with `alignment = 1`
    // and `alignment_is_implicit = true`, `SchemaBuilder::build()` must resolve implicit alignment
    // first (`alignment = 4`) and then deduplicate their `Arc<ResolvedProperties>` pointers.
    // Register first binary `xs:int` (`s1`).
    let s1 = b
        .add_term_with_props(
            // Simple element `s1` allocated with its own initial property clone.
            QName::local("s1"),
            TermKind::Element(CompiledElement {
                // First binary `xs:int`: implicit alignment becomes 4 bytes during `build()`.
                name: QName::local("s1"),
                // 32-bit binary integer -> 4-byte implicit alignment per DFDL §12.1.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Mandatory singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            imp_props.clone(),
        )
        .unwrap();
    // Second identical `xs:int` element `s2` with its own cloned `imp_props` input.
    let s2 = b
        .add_term_with_props(
            // Simple element `s2` structurally identical to `s1`.
            QName::local("s2"),
            TermKind::Element(CompiledElement {
                // Second binary `xs:int`: post-resolution `Arc` must alias `s1`'s `Arc`.
                name: QName::local("s2"),
                // Same 32-bit binary integer type yields identical resolved alignment = 4.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Mandatory singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            imp_props.clone(),
        )
        .unwrap();
    // Wrapper sequences `seq1 -> [s1]` and `seq2 -> [s2]` for complex parent elements `c1` and `c2`.
    // Sequences preserve distinct NodeIds while complex parents compare post-resolution `Arc` identity.
    let seq1 = b
        .add_term_with_props(
            // Sequence wrapping `s1` inside `c1`.
            QName::local("seq1"),
            TermKind::Sequence(CompiledSequence { members: vec![s1] }),
            imp_props.clone(),
        )
        .unwrap();
    // Second wrapper sequence owning `s2`.
    let seq2 = b
        .add_term_with_props(
            // Sequence wrapping `s2` inside `c2`.
            QName::local("seq2"),
            TermKind::Sequence(CompiledSequence { members: vec![s2] }),
            imp_props.clone(),
        )
        .unwrap();
    // Two identical complex elements (`c1`, `c2`) -> DFDL §12.1 implicit alignment resolves to 1 byte
    // regardless of representation because complex elements have no single primitive width.
    let c1 = b
        .add_term_with_props(
            // First complex container `c1`.
            QName::local("c1"),
            TermKind::Element(CompiledElement {
                // First complex element: implicit alignment stays 1 byte even under binary rep.
                name: QName::local("c1"),
                // Complex content defined by `seq1`.
                type_ir: CompiledType::Complex(seq1),
                // Mandatory singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            imp_props.clone(),
        )
        .unwrap();
    // Second identical complex element `c2` wrapping `seq2`.
    let c2 = b
        .add_term_with_props(
            // Second complex container `c2` structurally identical to `c1`.
            QName::local("c2"),
            TermKind::Element(CompiledElement {
                // Second complex element: post-resolution `Arc` must alias `c1`'s `Arc`.
                name: QName::local("c2"),
                // Complex content defined by `seq2`.
                type_ir: CompiledType::Complex(seq2),
                // Mandatory singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            imp_props,
        )
        .unwrap();
    // Root sequence concatenates `[c1, c2]`, wrapped by `root`.
    let root_seq = b
        .add_term_with_props(
            // Top-level ordered sequence connecting `c1` and `c2`.
            QName::local("rseq"),
            TermKind::Sequence(CompiledSequence { members: vec![c1, c2] }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Complex document root container hosting `[c1, c2]`.
    let root = b
        .add_term_with_props(
            // Document root node passed to `SchemaBuilder::set_root`.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Singleton complex root enclosing `rseq`.
                name: QName::local("root"),
                type_ir: CompiledType::Complex(root_seq),
                // Mandatory singleton root occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Build finalized HIR schema (runs implicit alignment resolution followed by `Arc` interning).
    b.set_root(root);
    let sch = b.build().unwrap();

    // Assert: post-resolution identical `ResolvedProperties` share the exact same `Arc` pointer
    // (`Arc::ptr_eq`), confirming pre-interning runs AFTER implicit alignment resolution (4 B vs 1 B).
    // Simple binary `Int` resolves to 4-byte implicit alignment and shares one interned `Arc`.
    let t_s1 = sch.get_term(s1).unwrap();
    let t_s2 = sch.get_term(s2).unwrap();
    // Assert pointer equality (`Arc::ptr_eq`) and 4-byte resolved alignment on simple elements.
    assert!(Arc::ptr_eq(&t_s1.properties, &t_s2.properties));
    assert_eq!(t_s1.properties.alignment, 4);

    // Complex elements share a single deduplicated 1-byte aligned `Arc<ResolvedProperties>`.
    let t_c1 = sch.get_term(c1).unwrap();
    let t_c2 = sch.get_term(c2).unwrap();
    // Assert pointer equality (`Arc::ptr_eq`) and 1-byte resolved alignment on complex elements.
    assert!(Arc::ptr_eq(&t_c1.properties, &t_c2.properties));
    assert_eq!(t_c1.properties.alignment, 1);
}

/// Verifies `SemanticSchema::term_origin_namespaces` returns the term's default
/// `in_scope_namespaces` when no per-property override exists, and returns the
/// property-specific `binding_ns_envs` override when present (e.g., from a separate
/// `dfdl:format` / property-binding scope).
///
/// # Why This Matters
///
/// In DFDL §6, a named `dfdl:defineFormat` declared in an imported schema module can bind
/// a property expression (`dfdl:length="{ myns:fn() }"`) using XML namespace prefixes that
/// are NOT in scope at the element's declaration site. Recording per-property `binding_ns_envs`
/// guarantees XPath QName resolution uses the lexical prefixes where the property was written.
///
/// # Scenarios Covered
///
/// - `plain` (`NodeId` with empty `binding_ns_envs`): takes the early-return path to
///   its own `in_scope_namespaces` (`t -> urn:term`).
/// - `overridden` (`"length"` bound in `binding_ns_envs`): returns the property-specific
///   override map (`o -> urn:override`) rather than `t -> urn:term`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Property scoping & lexical namespace environments)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (In-scope XML namespace prefix bindings)
#[test]
fn test_term_origin_namespaces_early_return_and_override() {
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::semantic::ExprOrigin;

    // Bind distinct XML prefix environments: term-level `urn:term` vs. binding-site `urn:override`.
    // Simulates an element in module A inheriting an expression-valued property defined in module B.
    let mut b = SchemaBuilder::new();
    // Lexical prefixes active at element declaration site.
    let term_ns = alloc::vec![(String::from("t"), String::from("urn:term"))];
    // Lexical prefixes captured at external format/binding definition site.
    let override_ns = alloc::vec![(String::from("o"), String::from("urn:override"))];

    // Dynamic expression `{ 4 }` attached to `length` on both elements so `ExprOrigin::Length` exists.
    // Parsing `{ 4 }` produces a dynamic `DfdlProp` registered in `expr_inventory()`.
    // Closure parses integer constants when static, retaining expression ASTs on braced strings.
    let len_expr = crate::schema::ir::DfdlProp::parse_with("{ 4 }", |s| {
        // Fallback constant parser for non-braced literal integers.
        s.parse::<usize>().map_err(|_| {
            // Standard SchemaDefinition error when non-braced string fails integer parsing.
            crate::error::DFDLError::new_static(
                crate::error::DFDLErrorKind::SchemaDefinition,
                "invalid usize",
            )
        })
    })
    .ok();
    // Baseline property bundle inheriting solely term-level `in_scope_namespaces` (`t -> urn:term`).
    let props_plain = ResolvedProperties {
        // Term-level namespace bindings (`t -> urn:term`).
        in_scope_namespaces: term_ns.clone(),
        // Explicit dynamic expression length `{ 4 }` activates `ExprOrigin::Length`.
        length_kind: LengthKind::Explicit,
        length_prop: len_expr,
        ..Default::default()
    };

    // Clone and attach a binding-site namespace override specifically for `"length"`
    // (simulating a `dfdl:defineFormat` defined in another module with different XML prefixes).
    // Overrides only the `"length"` property key so other properties still resolve `term_ns`.
    let mut props_override = props_plain.clone();
    props_override
        .ext_mut()
        // Populate cold `binding_ns_envs` override entry keyed by property `"length"`.
        .binding_ns_envs
        .push((crate::expr::PropertyKeyName::from("length"), override_ns.clone()));

    // Register `plain` (uses enclosing term namespaces) and `overridden` (uses `"length"` override).
    // `plain` exercises the fast early-return path when no `binding_ns_envs` override exists.
    let e_plain = b
        .add_term_with_props(
            QName::local("plain"),
            TermKind::Element(CompiledElement {
                // Element `plain` has no binding override and resolves prefixes against `term_ns`.
                name: QName::local("plain"),
                // 32-bit signed integer simple content `[1..1]`.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props_plain,
        )
        .unwrap();
    // `overridden` has `"length"` bound to `override_ns` so `term_origin_namespaces` overrides `in_scope_namespaces`.
    let e_over = b
        .add_term_with_props(
            QName::local("overridden"),
            TermKind::Element(CompiledElement {
                // Element `overridden` attaches `override_ns` to `binding_ns_envs["length"]`.
                name: QName::local("overridden"),
                // 32-bit signed integer simple content `[1..1]`.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props_override,
        )
        .unwrap();
    // Wrap both elements inside a container sequence and root complex element.
    // Container sequence links both elements under the shared `root` schema.
    let seq = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Ordered container holding `[plain, overridden]`.
                members: alloc::vec![e_plain, e_over],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    let root = b
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Singleton document root enabling `build_semantic()` lowering.
                name: QName::local("root"),
                // Complex container grouping `[plain, overridden]`.
                type_ir: CompiledType::Complex(seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Lower to SIR and verify `term_origin_namespaces` lookup behavior.
    b.set_root(root);
    let sem = b.build_semantic().unwrap();

    // Assert: `plain` falls back early to term namespaces (`urn:term`); `overridden` returns `"length"` binding env (`urn:override`).
    // Un-overridden `plain` returns the element's lexical `in_scope_namespaces`.
    assert_eq!(
        // Fast path: absent `binding_ns_envs` entry falls back directly to term-scoped `term_ns`.
        sem.term_origin_namespaces(e_plain, ExprOrigin::Length),
        term_ns.as_slice()
    );
    // Overridden `overridden` returns the `"length"` property's `binding_ns_envs`.
    assert_eq!(
        // Override path: `"length"` origin matches `binding_ns_envs` and yields `override_ns`.
        sem.term_origin_namespaces(e_over, ExprOrigin::Length),
        override_ns.as_slice()
    );
}

/// Verifies encoding-pool deduplication (`EncodingId`), migrated `FramingPlan` encoding/length
/// fields, and `verify_self_invariants()` rejection of out-of-bounds `EncodingId` and
/// `NamespaceEnvId` handles.
///
/// # Why This Matters
///
/// `FramingPlan` interns `EncodingKind` and `in_scope_namespaces` into schema-wide
/// deduplicated pools indexed by compact `EncodingId` and `NamespaceEnvId` handles.
/// Out-of-bounds handles injected via deserialization or test mutation must be caught by
/// `verify_self_invariants()` rather than indexing out of bounds at runtime.
///
/// # Scenarios Covered
///
/// - Two siblings sharing `EncodingKind::Packed7Bit` (7-bit chars, 1-bit units, `Utf16Width::Variable`,
///   `unsignaled_utf_bits = 16`, `ignore_case = true`, `truncate_specified_length_string = true`)
///   deduplicate to identical `EncodingId`s and preserve all migrated framing attributes.
/// - Mutating `s.framing.encoding_id = EncodingId(999)` or `s.ns_env_id = NamespaceEnvId(999)`
///   triggers `DFDLErrorKind::InternalInvariant` in `verify_self_invariants()`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Encodings & `utf16Width`)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`truncateSpecifiedLengthString`)
#[test]
fn test_sir_encoding_pool_and_framing_migrated_fields() {
    use crate::encoding::EncodingKind;
    use crate::error::DFDLErrorKind;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::Utf16Width;
    use crate::schema::semantic::{EncodingId, NamespaceEnvId};

    // Arrange: configure sub-byte 7-bit packed encoding (`encoding_char_bits=7`, 1-bit units)
    // and migrated framing fields (`utf16Width`, `unsignaled_utf_bits`, `ignoreCase`, `truncateSpecifiedLengthString`).
    // Migrating these fields into `FramingPlan` ensures runtime encoders/decoders never touch HIR.
    let mut b = SchemaBuilder::new();
    let mut sub_props = ResolvedProperties {
        // 7-bit packed ASCII character stream.
        encoding: EncodingKind::Packed7Bit,
        // Each decoded character spans 7 wire bits.
        encoding_char_bits: Some(7),
        // Unit alignment granularity for packed 7-bit strings is 1 bit.
        encoding_unit_bits: 1,
        // Case-insensitive delimiter and nil matching.
        ignore_case: true,
        // Fixed 5-character explicit string length (`5 * 7 = 35` bits).
        length_kind: LengthKind::Explicit,
        length: Some(5),
        length_units: LengthUnits::Characters,
        // Truncate outbound strings longer than 5 characters on unparse per DFDL §13.2.
        truncate_specified_length_string: true,
        ..Default::default()
    };
    // Configure UTF-16 variable-width surrogate handling and 16-bit unsignaled UTF tag.
    sub_props.ext_mut().utf16_width = Utf16Width::Variable;
    sub_props.ext_mut().unsignaled_utf_bits = 16;

    // Two identical string siblings `s1` and `s2` exercise encoding pool deduplication.
    let e1 = b
        .add_term_with_props(
            // First test element `s1` carrying packed 7-bit string config.
            QName::local("s1"),
            TermKind::Element(CompiledElement {
                // First string field using 7-bit packed encoding (`[1..1]`, 5 chars).
                name: QName::local("s1"),
                // String simple type activates text encoding/length fields on `FramingPlan`.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Required singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            sub_props.clone(),
        )
        .unwrap();
    // Second string sibling `s2` carries identical encoding/framing properties.
    let e2 = b
        .add_term_with_props(
            // Second test element `s2` cloned from identical `sub_props`.
            QName::local("s2"),
            TermKind::Element(CompiledElement {
                // Second string field sharing identical properties to verify pool interning.
                name: QName::local("s2"),
                // String simple type shares the exact same `EncodingKind::Packed7Bit` slot.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Required singleton occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            sub_props,
        )
        .unwrap();
    // Sequence and root wrapper terms containing `[s1, s2]`.
    let seq = b
        .add_term_with_props(
            // Container sequence holding `[s1, s2]`.
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Ordered sequence pairing identical-encoding members `s1` and `s2`.
                members: vec![e1, e2],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    let root = b
        .add_term_with_props(
            // Top-level document root element enclosing `seq`.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Singleton complex root container for self-invariant validation.
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq),
                // Mandatory singleton root `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Designate root and lower HIR -> SIR cleanly.
    b.set_root(root);

    // Lower schema and assert clean structural self-invariants before mutating handles.
    let sem = b.build_semantic().unwrap();
    // Uncorrupted SIR pools and framing plans must satisfy all self-invariants.
    assert!(sem.verify_self_invariants().is_ok());

    // Assert: identical encodings deduplicate to the same `EncodingId`, and every migrated
    // field on `FramingPlan` matches the original HIR `ResolvedProperties`.
    let fp1 = sem.framing_plan(e1).unwrap();
    let fp2 = sem.framing_plan(e2).unwrap();
    // Identical `EncodingKind::Packed7Bit` across `s1` and `s2` collapses to one pool slot.
    assert_eq!(fp1.encoding_id, fp2.encoding_id);
    // Encoding pool lookup via `EncodingId` matches `term_encoding(e1)` convenience accessor.
    assert_eq!(sem.encoding(fp1.encoding_id), &EncodingKind::Packed7Bit);
    assert_eq!(sem.term_encoding(e1), &EncodingKind::Packed7Bit);
    // Bit-width, UTF-16 surrogate mode, case sensitivity, and explicit length fields match HIR inputs.
    // Char bit width = 7 and encoding alignment unit = 1 bit (sub-byte packed ASCII).
    assert_eq!(fp1.encoding_char_bits, Some(7));
    assert_eq!(fp1.encoding_unit_bits, 1);
    // UTF unsignaled bit count and delimiter/nil case-insensitivity flag survive migration.
    assert_eq!(fp1.unsignaled_utf_bits, 16);
    assert!(fp1.ignore_case);
    // UTF-16 width mode (`Variable`), length units (`Characters`), explicit count (`5`), and truncate flag.
    assert_eq!(fp1.utf16_width, Utf16Width::Variable);
    assert_eq!(fp1.length_units, LengthUnits::Characters);
    assert_eq!(fp1.explicit_length, Some(5));
    assert!(fp1.truncate_specified_length_string);

    // Negative test 1: out-of-bounds `EncodingId(999)` must fail `verify_self_invariants` with `InternalInvariant`.
    // Ensures corrupted encoding pool handles never index past `encodings.len()` at runtime.
    let mut bad_enc = sem.clone();
    bad_enc.mutate_semantic_term_for_test(e1, |s| {
        // Inject invalid `EncodingId(999)` outside the schema's encoding table.
        s.framing.encoding_id = EncodingId(999);
    });
    // Out-of-bounds `EncodingId` must fail loudly with `InternalInvariant`.
    assert_eq!(
        bad_enc.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // Negative test 2: out-of-bounds `NamespaceEnvId(999)` must fail `verify_self_invariants` with `InternalInvariant`.
    // Ensures corrupted namespace pool handles are caught by `verify_self_invariants()`.
    let mut bad_ns = sem.clone();
    bad_ns.mutate_semantic_term_for_test(e1, |s| {
        // Inject invalid `NamespaceEnvId(999)` outside the schema's namespace table.
        s.ns_env_id = NamespaceEnvId(999);
    });
    // Out-of-bounds `NamespaceEnvId` must fail loudly with `InternalInvariant`.
    assert_eq!(
        bad_ns.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );
}

/// Verifies namespace-environment pool interning (`NamespaceEnvId`) and `format_term_qname`
/// prefix resolution for unprefixed URI-qualified names vs. explicitly prefixed QNames.
///
/// # Why This Matters
///
/// Interning `in_scope_namespaces` into a deduplicated pool avoids storing duplicate
/// `(prefix, uri)` vectors on every `SemanticTerm`, while `format_term_qname` must still
/// reconstruct canonical XML QNames (`prefix:local`) for Infoset emission and diagnostics.
///
/// # Scenarios Covered
///
/// - Two elements with identical `in_scope_namespaces` share the same `NamespaceEnvId`.
/// - `elem_uri_only` (`{urn:example}alpha`, `prefix = None`) resolves prefix `"ex"` from
///   the interned namespace environment and formats as `"ex:alpha"`.
/// - `elem_prefixed` (`{urn:other}beta`, `prefix = Some("custom")`) preserves its explicit
///   prefix and formats as `"custom:beta"`.
///
/// # Normative References
///
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Namespace prefix resolution & QName formatting)
#[test]
fn test_sir_namespace_pool_format_term_qname_and_overrides() {
    use crate::schema::builder::SchemaBuilder;

    // Shared namespace map: default namespace `"" -> "urn:default"`, explicit prefix `"ex" -> "urn:example"`.
    // Cloned identically across both elements so namespace pool deduplication collapses them.
    let ns = vec![
        // Empty prefix maps unprefixed names in default namespace `"urn:default"`.
        (String::from(""), String::from("urn:default")),
        // Prefix `"ex"` binds `"urn:example"` so URI-only terms resolve back to `"ex:..."`.
        (String::from("ex"), String::from("urn:example")),
    ];
    // Identical `in_scope_namespaces` vectors share one interned `NamespaceEnvId` in `SemanticSchema`.
    let props_a = ResolvedProperties {
        // Assign shared prefix environment to first test element.
        in_scope_namespaces: ns.clone(),
        ..Default::default()
    };
    // Clone identical environment onto second test element to trigger deduplication.
    let props_b = props_a.clone();

    let mut b = SchemaBuilder::new();
    // Element with URI `"urn:example"` and `prefix = None`: resolves prefix `"ex"` from pool at format time.
    // Tests fallback prefix search through `ns_env_id` when QName carries URI without explicit prefix.
    let elem_uri_only = b
        .add_term_with_props(
            // Term QName carries namespace URI without explicit prefix (`prefix = None`).
            QName::with_namespace("urn:example", "alpha", None),
            TermKind::Element(CompiledElement {
                // Element `alpha` carries URI `"urn:example"` without an inline prefix string.
                name: QName::with_namespace("urn:example", "alpha", None),
                // Plain 32-bit integer simple content `[1..1]`.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props_a,
        )
        .unwrap();
    // Element with explicit QName prefix `"custom"` for `"urn:other"`: explicit prefix wins over pool.
    // Tests direct QName prefix retention even when `urn:other` is absent from `ns_env_id`.
    let elem_prefixed = b
        .add_term_with_props(
            // Term QName carries explicit prefix `"custom"` bound to `"urn:other"`.
            QName::with_namespace("urn:other", "beta", Some("custom")),
            TermKind::Element(CompiledElement {
                // Element `beta` carries explicit prefix `"custom"` which overrides pool lookup.
                name: QName::with_namespace("urn:other", "beta", Some("custom")),
                // Plain 32-bit integer simple content `[1..1]`.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props_b,
        )
        .unwrap();
    // Sequence and root wrapper elements.
    // Grouping both elements under `root` allows checking pool sharing across siblings.
    let seq = b
        .add_term_with_props(
            // Enclosing sequence `seq` grouping `[elem_uri_only, elem_prefixed]`.
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Sequences `[elem_uri_only, elem_prefixed]` inside the root schema.
                members: vec![elem_uri_only, elem_prefixed],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Complex singleton root wrapping `seq`.
    let root = b
        .add_term_with_props(
            // Top-level document root element enclosing `seq`.
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Required complex root `[1..1]`, non-nillable.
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
    // Lower HIR to SIR and assert deduplicated `NamespaceEnvId` + formatted QNames.
    b.set_root(root);

    let sem = b.build_semantic().unwrap();
    // Assert: term namespaces match input map; identical environments share one `NamespaceEnvId`.
    // Pool slice lookup matches original `(prefix, uri)` list identically.
    assert_eq!(sem.term_namespaces(elem_uri_only), ns.as_slice());
    assert_eq!(
        // Both elements must point at the exact same interned namespace environment handle.
        sem.semantic_term(elem_uri_only).unwrap().ns_env_id,
        sem.semantic_term(elem_prefixed).unwrap().ns_env_id
    );
    // Assert: URI-only element resolves `"ex"` via pool -> `"ex:alpha"`; explicit keeps `"custom:beta"`.
    // Formatting reconstructs `prefix:local` consistently for XML Infoset serializer output.
    assert_eq!(sem.format_term_qname(elem_uri_only).as_deref(), Some("ex:alpha"));
    assert_eq!(sem.format_term_qname(elem_prefixed).as_deref(), Some("custom:beta"));
}

/// Verifies SIR lowering of `newVariableInstance` variable bindings (`NviVarSpec`),
/// `useNilForDefault`, `fixed_value`, `effective_default_value()`, and `validate_facets()`.
///
/// # Why This Matters
///
/// DFDL §9.4 allows `xs:element/@fixed` to act as an effective default value when
/// `xs:element/@default` is omitted, while `dfdl:useNilForDefault` governs nillable
/// default synthesis. Simultaneously, `LoweredValidationConstraints::validate_facets`
/// must enforce inclusive numeric range constraints without retaining the full HIR
/// `SimpleTypeFacets` bag.
///
/// # Invariants Verified
///
/// - `occurrence().use_nil_for_default` preserves `true`.
/// - `fixed_value()` and `effective_default_value()` return `Some(DfdlValue::Int(15))`.
/// - `validation().validate_facets()` accepts `15` within `` `[10, 20]` `` and rejects `5`.
/// - `statement_plan().nvi_vars` records the variable name and resolved `VarSlot`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (`newVariableInstance`)
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (`fixed`, `default`, & `useNilForDefault`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`minInclusive` / `maxInclusive` facets)
#[test]
fn test_sir_nvi_vars_use_nil_for_default_validation_facets_and_effective_default() {
    use crate::schema::builder::SchemaBuilder;

    // Arrange: configure inclusive range facets `[10, 20]`, `fixed_value = 15`, `use_nil_for_default`, and NVI.
    let var_qn = QName::local("counter");
    let mut elem_props = ResolvedProperties::default();
    // Closed inclusive lower/upper bounds `[10, 20]` tested by `validate_facets()`.
    elem_props.facets.min_inclusive = Some(String::from("10"));
    elem_props.facets.max_inclusive = Some(String::from("20"));
    // XSD `fixed="15"` overrides `default_value = None` when `effective_default_value()` is queried.
    elem_props.ext_mut().fixed_value = Some(DfdlValue::Int(15));
    // Enables nil synthesis when an optional/defaulted nillable element is omitted on unparse.
    elem_props.ext_mut().use_nil_for_default = true;
    // Attach `dfdl:newVariableInstance ref="counter" defaultValue="7"` with static literal default `"7"`.
    elem_props
        .new_variable_instances_compiled
        .push((var_qn.clone(), None, Some(String::from("7"))));

    // Register variable `"counter"` in builder `VariableMap` so NVI lowering can bind its `VarSlot`.
    let mut b = SchemaBuilder::new();
    b.define_variable(var_qn.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(0)));
    // Capture expected `VarSlot` handle for direct equality check after SIR lowering.
    // Confirms NVI lowering interns variable slot indices rather than leaving QName strings only.
    let expected_slot = b.variable_map.resolve_slot(&var_qn);
    assert!(expected_slot.is_some());

    // Nillable element `"item"` carrying the facets, fixed value, and NVI binding.
    let e_id = b
        .add_term_with_props(
            QName::local("item"),
            TermKind::Element(CompiledElement {
                // Local element QName `"item"`.
                name: QName::local("item"),
                // Simple integer logical domain (`xs:int`).
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required single occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Nillable element enables `useNilForDefault` synthesis checks.
                is_nillable: true,
                // No explicit `@default`; `effective_default_value()` must fall back to `fixed_value`.
                default_value: None,
            }),
            elem_props,
        )
        .unwrap();
    // Designate `"item"` as root term and lower to standalone SIR.
    // Root-level element test avoids noise from wrapper sequences.
    b.set_root(e_id);

    let sem = b.build_semantic().unwrap();
    let term = sem.semantic_term(e_id).unwrap();

    // Assert: occurrence plan preserves `useNilForDefault`, and `effective_default_value()` falls back to `fixed_value`.
    // Per DFDL §9.4, `fixed` doubles as default value when no explicit `default` attribute is given.
    assert!(term.occurrence().unwrap().use_nil_for_default);
    assert_eq!(term.fixed_value(), Some(&DfdlValue::Int(15)));
    assert_eq!(term.effective_default_value(), Some(&DfdlValue::Int(15)));

    // Assert: compacted `validate_facets()` accepts `15` within `[10, 20]` and rejects `5 < 10`.
    // Verifies compact facet table preserves inclusive numeric interval checks after HIR erasure.
    let val_plan = term.validation().unwrap();
    assert!(val_plan.validate_facets(&DfdlValue::Int(15)));
    assert!(!val_plan.validate_facets(&DfdlValue::Int(5)));

    // Assert: `StatementPlan.nvi_vars` retains pre-resolved variable name and `VarSlot`.
    // Checking both `var_name` and `slot` guarantees runtime NVI scoping needs zero hash lookups.
    let nvi_vars = sem.statement_plan(e_id).unwrap().nvi_vars.as_deref().unwrap();
    assert_eq!(nvi_vars.len(), 1);
    assert_eq!(nvi_vars[0].var_name, var_qn);
    assert_eq!(nvi_vars[0].slot, expected_slot);
}

/// Verifies lowering of `BcdNumericLayout` slots inside `CalendarPlan` for BCD binary
/// date/time patterns, lax vs. strict `calendarCheckPolicy`, and differential fast-path vs.
/// general-engine parse/unparse roundtrip.
///
/// # Why This Matters
///
/// Binary-coded decimal (`binaryCalendarRep="bcd"`) date/time fields appear frequently in
/// telecom/financial binary frames. Compiling fixed nibble-pair layouts (`BcdNumericLayout`)
/// allows the fused fixed-binary engine to decode/encode BCD digits directly into ISO-8601
/// strings without runtime ICU pattern parsing, while falling back cleanly for non-UTC
/// timezones (`+02:00`).
///
/// # Wire Layout (23 Bytes)
///
/// ```text
/// Offset   Len  Field    Pattern           TZ      Expected ISO-8601
/// 0..3     3 B  t24      HHmmss            UTC     14:35:59
/// 3..6     3 B  t12      hhmmss            None    09:15:05
/// 6..10    4 B  d4       yyyyMMdd          None    2026-02-28
/// 10..13   3 B  d2       yyMMdd (cs=53)    None    1999-12-31
/// 13..20   7 B  dt       yyyyMMddHHmmss    UTC     2024-02-29T23:59:59
/// 20..23   3 B  tnonutc  HHmmss            +02:00  18:30:00 (general fallback)
/// ```
///
/// # Scenarios Covered
///
/// - `HHmmss` (UTC) -> `[Hour24, Minute, Second]`.
/// - `hhmmss` (no TZ) -> `[Hour12, Minute, Second]`.
/// - `yyyyMMdd` -> `[Year4, Month, Day]`.
/// - `yyMMdd` (`centuryStart = 53`) -> `[Year2, Month, Day]`, decoding `99` as `1999`.
/// - `yyyyMMddHHmmss` (UTC) -> `[Year4, Month, Day, Hour24, Minute, Second]`.
/// - Non-UTC timezone (`"+02:00"`) disables fast `bcd_layout` (`None`) so timezone
///   offset adjustments are handled by the general calendar parser/unparser.
/// - `CalendarCheckPolicy::Lax` retains `bcd_layout` for unparsing while marking `check_policy = Lax`.
/// - 23-byte BCD wire payload roundtrips identically across `ParserEngine` / `UnparserEngine`
///   and `with_force_general_exec(true)`.
///
/// # Why Differential Verification Matters
///
/// Packed BCD fast-path decoding operates directly on nibble pairs inside `FixedBinarySequencePlan`
/// without allocating intermediate formatted strings, whereas `with_force_general_exec(true)` walks
/// the full `CalendarPlan` state machine. Comparing both parsed infosets and re-unparsed bytes proves
/// zero semantic drift on leap years (`2024-02-29`), 12-hour vs. 24-hour clocks, and pivot years.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (BCD binary calendars & `calendarCenturyStart`)
#[test]
fn test_sir_bcd_numeric_layout_lowering_and_roundtrip() {
    use crate::infoset::state::ElementState;
    use crate::infoset::tree::InfosetNode;
    use crate::io::bitstream::{BitReader, BitWriter};
    use crate::io::{SliceByteSource, VecByteSink};
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::parser::ParserEngine;
    use crate::kernel::unparser::UnparserEngine;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::CalendarProperties;
    use crate::schema::semantic::{BcdFieldKind, FixedBinaryScalarCodec};

    // Helper closure constructing explicit-byte-length strict BCD calendar properties.
    // Standardizes representation (`Binary`), explicit byte length, and bit alignment so every
    // test case varies strictly along pattern string, timezone, and `calendarCenturyStart`.
    let make_bcd_props = |byte_len: usize, pat: &str, tz: Option<&str>, cs: u8| {
        let mut p = ResolvedProperties {
            // Binary representation selects nibble-based calendar encoding rules (DFDL §13.12).
            representation: Representation::Binary,
            // Fixed physical field width supplied directly by `byte_len`.
            length_kind: LengthKind::Explicit,
            // Packed BCD encodes 2 decimal digits per byte (e.g. `HHmmss` = 3 bytes).
            length: Some(byte_len),
            // Explicit lengths for BCD patterns are specified in whole bytes.
            length_units: LengthUnits::Bytes,
            // Byte-granular packing without extra alignment skip gaps between consecutive fields.
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            alignment_kind: AlignmentKind::Automatic,
            ..Default::default()
        };
        // Bundle calendar rep, explicit pattern flag, check policy, pattern string, and pivot year.
        let mut cal = CalendarProperties {
            // Packed unsigned binary-coded decimal nibbles (0x0..0x9 per nibble).
            binary_calendar_rep: BinaryCalendarRep::Bcd,
            // Explicit pattern disables implicit ISO pattern defaults.
            calendar_pattern_kind_explicit: true,
            // Strict calendar validation rejects out-of-range months/days/hours.
            calendar_check_policy: crate::schema::ir::CalendarCheckPolicy::Strict,
            // Static calendar pattern string compiled into `BcdNumericLayout` at SIR lowering.
            calendar_pattern_prop: Some(DfdlProp::Constant(String::from(pat))),
            // Two-digit year pivot (`00..cs-1` -> 2000+, `cs..99` -> 1900+).
            calendar_century_start: cs,
            ..Default::default()
        };
        // Attach optional timezone (fast BCD layout allows `None` or `"UTC"`).
        if let Some(t) = tz {
            cal.calendar_time_zone_prop = Some(DfdlProp::Constant(String::from(t)));
        }
        // Box cold `CalendarProperties` inside `ResolvedProperties`.
        p.calendar = Some(alloc::boxed::Box::new(cal));
        p
    };

    // Helper closure registering a required scalar BCD calendar element in `SchemaBuilder`.
    // Each scalar element occupies `1..=1` occurrence and delegates pattern/TZ setup to `make_bcd_props`.
    let add_cal_elem =
        |b: &mut SchemaBuilder, name: &str, st: DfdlSimpleType, byte_len: usize, pat: &str, tz: Option<&str>, cs: u8| {
            b.add_term_with_props(
                QName::local(name),
                TermKind::Element(CompiledElement {
                    // Preserve field local name (`t24`, `t12`, `d4`, `d2`, `dt`, `tnonutc`).
                    name: QName::local(name),
                    type_ir: CompiledType::Simple(st),
                    // Mandatory singleton scalar (`minOccurs = 1, maxOccurs = 1`) eligible for step fusion.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                make_bcd_props(byte_len, pat, tz, cs),
            )
            .unwrap()
        };

    // Arrange: 6 BCD calendar elements exercising all fast-path `BcdFieldKind` layouts plus fallback:
    // `[3B + 3B + 4B + 3B + 7B + 3B = 23 bytes total]`.
    let mut b = SchemaBuilder::new();
    // 3 bytes: 24-hour time `HHmmss` in UTC (6 nibbles = 24 bits).
    let t24 = add_cal_elem(&mut b, "t24", DfdlSimpleType::Time, 3, "HHmmss", Some("UTC"), 53);
    // 3 bytes: 12-hour time `hhmmss` with omitted timezone.
    let t12 = add_cal_elem(&mut b, "t12", DfdlSimpleType::Time, 3, "hhmmss", None, 53);
    // 4 bytes: 4-digit year date `yyyyMMdd` (8 nibbles = 32 bits).
    let d4 = add_cal_elem(&mut b, "d4", DfdlSimpleType::Date, 4, "yyyyMMdd", None, 53);
    // 3 bytes: 2-digit year date `yyMMdd` with `calendarCenturyStart = 53` (`00..52` -> 20xx, `53..99` -> 19xx).
    let d2 = add_cal_elem(&mut b, "d2", DfdlSimpleType::Date, 3, "yyMMdd", None, 53);
    // 7 bytes: full timestamp `yyyyMMddHHmmss` in UTC (14 nibbles = 56 bits).
    let dt = add_cal_elem(
        &mut b,
        "dt",
        DfdlSimpleType::DateTime,
        7,
        "yyyyMMddHHmmss",
        Some("UTC"),
        53,
    );
    // 3 bytes: `HHmmss` with non-UTC timezone `"+02:00"` (must bypass fast `bcd_layout`).
    // Forces the general calendar engine to handle fixed numeric timezone offset adjustment.
    let t_nonutc = add_cal_elem(
        &mut b,
        // Sixth wire field at bytes `[20..23)`.
        "tnonutc",
        // Plain `xs:time` logical simple type.
        DfdlSimpleType::Time,
        // Three compact BCD bytes holding `HH`, `mm`, and `ss`.
        3,
        // 24-hour clock format string.
        "HHmmss",
        // Fixed `+02:00` offset forces general calendar decoder rather than UTC fast layout.
        Some("+02:00"),
        // Pivot year unused when pattern lacks 2-digit year specifier `yy`.
        53,
    );

    // Enclosing ordered binary sequence `[t24, t12, d4, d2, dt, t_nonutc]` under `root`.
    // Ordered binary container fuses all 6 fixed-width BCD calendar elements into one plan.
    // All 6 steps stay fixed-width (`BinaryBcdCalendar`) even when step 5 falls back at calendar decode time.
    let seq = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Sequential wire order of the 6 BCD fields (23 bytes total).
                members: vec![t24, t12, d4, d2, dt, t_nonutc],
            }),
            ResolvedProperties {
                // Inherit binary representation onto container sequence.
                representation: Representation::Binary,
                // 1-bit alignment keeps all child byte offsets densely packed.
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                alignment_kind: AlignmentKind::Automatic,
                ..Default::default()
            },
        )
        .unwrap();
    // Complex root element wrapping `seq` at byte-0 alignment.
    let root = b
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Document root infoset element name.
                name: QName::local("root"),
                // Complex content defined by 6-field binary sequence `seq`.
                type_ir: CompiledType::Complex(seq),
                // Root document element occurs strictly once (`1..=1`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable container element.
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Root inherits binary representation and 1-bit alignment so total width stays 184 bits.
                representation: Representation::Binary,
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                alignment_kind: AlignmentKind::Automatic,
                ..Default::default()
            },
        )
        .unwrap();
    // Build HIR and lower to `SemanticSchema`.
    b.set_root(root);

    // Act: lower and verify the sequence qualifies for `FixedBinarySequencePlan` with 6 BCD steps.
    let sem = b.build_semantic().unwrap();
    let fb = sem.sequence_plan(seq).unwrap().fixed_binary.as_ref().unwrap();
    assert_eq!(fb.steps.len(), 6);

    // Helper closure extracting the compiled `Option<BcdNumericLayout>` for step `idx`.
    // Looks up the lowered `CalendarPlan` from the semantic calendar pool via `calendar_id`.
    let cal_layout = |idx: usize| {
        // Every member in `seq` must have lowered to `FixedBinaryScalarCodec::BinaryBcdCalendar`.
        let FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. } = fb.steps[idx].codec else {
            panic!("expected BinaryBcdCalendar at step {}", idx);
        };
        sem.calendar(calendar_id).unwrap().bcd_layout
    };

    // Assert: each pattern lowers to its exact sequence of active `BcdFieldKind` nibble-pair slots.
    // Step 0 (`HHmmss` UTC): 3 slots `[Hour24, Minute, Second]`.
    // Confirms 24-hour clock slot ordering across 3 byte-aligned nibble pairs.
    let l_t24 = cal_layout(0).expect("HHmmss layout");
    assert_eq!(
        l_t24.active_slots().iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![BcdFieldKind::Hour24, BcdFieldKind::Minute, BcdFieldKind::Second]
    );
    // Step 1 (`hhmmss` no TZ): 3 slots `[Hour12, Minute, Second]`.
    // Confirms `hh` pattern lowers distinctly to `BcdFieldKind::Hour12` rather than `Hour24`.
    let l_t12 = cal_layout(1).expect("hhmmss layout");
    assert_eq!(
        l_t12.active_slots().iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![BcdFieldKind::Hour12, BcdFieldKind::Minute, BcdFieldKind::Second]
    );
    // Step 2 (`yyyyMMdd`): 3 slots `[Year4, Month, Day]` (Year4 spans 2 bytes / 4 nibbles).
    let l_d4 = cal_layout(2).expect("yyyyMMdd layout");
    assert_eq!(
        l_d4.active_slots().iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![BcdFieldKind::Year4, BcdFieldKind::Month, BcdFieldKind::Day]
    );
    // Step 3 (`yyMMdd`): 3 slots `[Year2, Month, Day]`.
    // Confirms 2-digit year pattern compiles to `BcdFieldKind::Year2` alongside `century_start`.
    let l_d2 = cal_layout(3).expect("yyMMdd layout");
    assert_eq!(
        l_d2.active_slots().iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![BcdFieldKind::Year2, BcdFieldKind::Month, BcdFieldKind::Day]
    );
    // Step 4 (`yyyyMMddHHmmss` UTC): 6 slots covering full 7-byte date + time.
    // Verifies maximum 6-slot timestamp layout combining 4-digit year through seconds.
    let l_dt = cal_layout(4).expect("yyyyMMddHHmmss layout");
    assert_eq!(
        l_dt.active_slots().iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![
            BcdFieldKind::Year4,
            BcdFieldKind::Month,
            BcdFieldKind::Day,
            BcdFieldKind::Hour24,
            BcdFieldKind::Minute,
            BcdFieldKind::Second,
        ]
    );
    // Non-UTC timezone `"+02:00"` cannot use timezone-free fast BCD layout -> `None`.
    assert!(cal_layout(5).is_none(), "non-UTC timezone must disable fast BCD layout");

    // Lax `calendarCheckPolicy` retains `bcd_layout` (for unparsing) while marking `check_policy = Lax`.
    // Allows fast unparsing even when `check_policy = Lax` delegates lenient overflow checks on parse.
    let mut lax_props = make_bcd_props(3, "HHmmss", Some("UTC"), 53);
    if let Some(ref mut c) = lax_props.calendar {
        c.calendar_check_policy = crate::schema::ir::CalendarCheckPolicy::Lax;
    }
    // Lower standalone `CalendarPlan` and verify Lax policy preserves `bcd_layout`.
    let lax_plan = super::CalendarPlan::from_term_props(DfdlSimpleType::Time, &lax_props).unwrap();
    assert_eq!(lax_plan.check_policy, crate::schema::ir::CalendarCheckPolicy::Lax);
    assert!(lax_plan.bcd_layout.is_some());

    // 23-byte wire payload encoding all 6 BCD fields back-to-back (including leap day 2024-02-29).
    let wire = [
        // `t24` (`[0..3)`): `14:35:59`.
        0x14u8, 0x35u8, 0x59u8, // t24 = 14:35:59
        // `t12` (`[3..6)`): `09:15:05`.
        0x09u8, 0x15u8, 0x05u8, // t12 = 09:15:05
        // `d4` (`[6..10)`): `2026-02-28` (`0x20 0x26` high/low year bytes).
        0x20u8, 0x26u8, 0x02u8, 0x28u8, // d4 = 2026-02-28
        // `d2` (`[10..13)`): `99` resolved via `calendarCenturyStart = 53` -> `1999-12-31`.
        0x99u8, 0x12u8, 0x31u8, // d2 = 1999-12-31 (centuryStart=53)
        // `dt` (`[13..20)`): leap-year timestamp `2024-02-29T23:59:59`.
        0x20u8, 0x24u8, 0x02u8, 0x29u8, 0x23u8, 0x59u8, 0x59u8, // dt = 2024-02-29T23:59:59
        // `tnonutc` (`[20..23)`): `18:30:00` decoded by fallback calendar path.
        0x18u8, 0x30u8, 0x00u8, // tnonutc = 18:30:00
    ];
    // Parse with fast BCD layout engine vs. forced general engine; assert identical infoset trees.
    // Fast parser executes compact nibble decoding inside `FixedBinarySequencePlan`.
    let mut r_fast = BitReader::new(
        // Wrap byte slice in zero-copy source.
        SliceByteSource::new(&wire),
        // Standard MSB-first bit ordering inside each BCD octet.
        BitOrder::MostSignificantBitFirst,
        // Multi-byte `yyyy` year reads high century byte before low decade/unit byte.
        ByteOrder::BigEndian,
    );
    let mut parser_fast = ParserEngine::new(&sem, &mut r_fast);
    let doc_fast = parser_fast.parse_document().unwrap();

    // Parse identical wire bytes with forced general execution (`with_force_general_exec(true)`).
    // General parser runs full term traversal + `CalendarPlan` formatter as oracle.
    let mut r_gen = BitReader::new(
        // Independent reader over the same 23-byte payload.
        SliceByteSource::new(&wire),
        // Identical MSB-first bit ordering.
        BitOrder::MostSignificantBitFirst,
        // Identical big-endian byte ordering.
        ByteOrder::BigEndian,
    );
    let mut parser_gen = ParserEngine::new(&sem, &mut r_gen).with_force_general_exec(true);
    let doc_gen = parser_gen.parse_document().unwrap();
    // Differential parity: fast BCD layout and general calendar decoder must produce identical infosets.
    assert_eq!(doc_fast, doc_gen);

    // Assert: decoded calendar strings match exact ISO-8601 `Time` / `Date` / `DateTime` representations.
    // Verify 6 children (`t24`, `t12`, `d4`, `d2`, `dt`, `tnonutc`) decoded into expected calendar types.
    let children = &doc_fast.root.as_ref().unwrap().children;
    assert_eq!(children.len(), 6);
    // Extract scalar `DfdlValue` payloads in wire order for exact string parity assertions.
    let child_vals: Vec<Option<&DfdlValue>> = children
        .iter()
        .map(|InfosetNode::Element(e)| match &e.state {
            ElementState::Value(v) => Some(v),
            _ => None,
        })
        .collect();
    // Compare all 6 decoded ISO-8601 infoset values positionally against ground truth.
    assert_eq!(
        child_vals,
        vec![
            // `0x14 0x35 0x59` under `HHmmss` UTC -> `"14:35:59"`.
            Some(&DfdlValue::Time("14:35:59".into())),
            // `0x09 0x15 0x05` under `hhmmss` -> `"09:15:05"`.
            Some(&DfdlValue::Time("09:15:05".into())),
            // `0x20 0x26 0x02 0x28` under `yyyyMMdd` -> `"2026-02-28"`.
            Some(&DfdlValue::Date("2026-02-28".into())),
            // `0x99 0x12 0x31` under `yyMMdd` (`centuryStart = 53`, `99 >= 53`) -> `"1999-12-31"`.
            Some(&DfdlValue::Date("1999-12-31".into())),
            // `0x20 0x24 0x02 0x29 0x23 0x59 0x59` -> leap day `"2024-02-29T23:59:59"`.
            Some(&DfdlValue::DateTime("2024-02-29T23:59:59".into())),
            // `0x18 0x30 0x00` via general calendar path (`+02:00`) -> `"18:30:00"`.
            Some(&DfdlValue::Time("18:30:00".into())),
        ]
    );

    // Unparse back to wire bytes on both fast-path and general engines; assert exact match to `wire`.
    // Verifies fast-path BCD encoder formats all ISO-8601 values back to the exact 23 input bytes.
    let mut w_fast = BitWriter::new(
        // Fresh in-memory byte sink for fast-path unparsing.
        VecByteSink::new(),
        // MSB-first bit ordering matching parse reader.
        BitOrder::MostSignificantBitFirst,
        // Big-endian byte ordering for multi-byte year nibble emission.
        ByteOrder::BigEndian,
    );
    let mut unparser_fast = UnparserEngine::new(&sem, &mut w_fast);
    unparser_fast.unparse_document(&doc_fast).unwrap();
    // Fast unparser output must match raw `wire` bytes identically.
    assert_eq!(w_fast.into_sink().into_vec(), wire);

    // Unparse via general engine and confirm byte-for-byte wire identity.
    // Confirms general-purpose calendar formatter reproduces the identical 23-byte output.
    let mut w_gen = BitWriter::new(
        // Fresh in-memory byte sink for general-engine unparsing oracle.
        VecByteSink::new(),
        // MSB-first bit ordering.
        BitOrder::MostSignificantBitFirst,
        // Big-endian byte ordering.
        ByteOrder::BigEndian,
    );
    let mut unparser_gen = UnparserEngine::new(&sem, &mut w_gen).with_force_general_exec(true);
    unparser_gen.unparse_document(&doc_gen).unwrap();
    // General unparser output must likewise match raw `wire` bytes identically.
    assert_eq!(w_gen.into_sink().into_vec(), wire);
}

/// Verifies lowering of `StatementPlan` assert/discriminator descriptors, `setVariable`
/// (`VarInitSpec`), and `newVariableInstance` (`NviVarSpec`) entries, including pre-resolved
/// `VarSlot`s, `ExprId`s, literal fallbacks, and source line numbers.
///
/// # Scenarios Covered
///
/// - Pattern assert (`[0-9]+`, `RecoverableError`, message `"digits only"`) and expression
///   assert (`{ . gt 0 }`, `ProcessingError`).
/// - Pattern discriminator (`"abc"`, compiled regex, message `"expected abc"`).
/// - `setVariable`: expression-backed (`vExpr = { 1 + 2 }`, line `11`) and literal-backed
///   (`vLit = "const_val"`, line `12`).
/// - `newVariableInstance`: expression-backed (`vNvi = { 10 * 2 }`, line `21`) and
///   default-less (`vLit`, `expr_id = None`, `literal_value = None`, `source_line = None`).
///
/// # Normative References
///
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (`setVariable` & `newVariableInstance`)
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert`)
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:discriminator`)
#[test]
fn test_sir_statement_plan_var_init_specs_and_lines() {
    use crate::expr::parse_expr;
    use crate::expr::variables::VariableMap;

    // Arrange: define three variables (`vExpr`, `vLit`, `vNvi`) in VariableMap.
    let mut vmap = VariableMap::new();
    vmap.define_variable(QName::local("vExpr"), DfdlSimpleType::Int, None);
    vmap.define_variable(QName::local("vLit"), DfdlSimpleType::String, None);
    vmap.define_variable(QName::local("vNvi"), DfdlSimpleType::Int, None);

    // Build properties with 2 asserts (pattern + expr), 1 pattern discriminator,
    // 2 setVariables (expr + literal), and 2 newVariableInstances (expr + empty).
    let mut props = ResolvedProperties {
        asserts: vec![
            // Assert 0: pattern assert with `RecoverableError` and static message.
            crate::schema::ir::CompiledAssert {
                // Pattern-based assertion tests regex match against physical representation.
                test_kind: crate::schema::ir::TestKind::Pattern,
                // Raw pattern text retained for diagnostics.
                test_expr: alloc::string::String::from("[0-9]+"),
                // Pattern asserts carry no XPath expression AST.
                test_ast: None,
                // Precompiled `DfdlRegex` transferred into `StatementPlan::asserts[0]`.
                compiled_regex: Some(crate::pattern::DfdlRegex::new("[0-9]+").unwrap()),
                // Static failure diagnostic emitted if the wire text lacks ASCII digits.
                message: Some(alloc::string::String::from("digits only")),
                // Recoverable failure allows enclosing PoU backtracking on mismatch.
                failure_type: crate::schema::ir::FailureType::RecoverableError,
            },
            // Assert 1: expression assert with `ProcessingError` and no custom message.
            crate::schema::ir::CompiledAssert {
                // Expression-based assertion evaluates XPath against the parsed logical value.
                test_kind: crate::schema::ir::TestKind::Expression,
                // Raw braced expression preserved on the lowered `AssertPlan`.
                test_expr: alloc::string::String::from("{ . gt 0 }"),
                // Precompiled AST registered in `ExprInventory` under `ExprOrigin::Assert(1)`.
                test_ast: Some(parse_expr(". gt 0").unwrap()),
                compiled_regex: None,
                message: None,
                // ProcessingError aborts parse immediately unless suppressed by PoU? No, ProcessingError is fatal!
                failure_type: crate::schema::ir::FailureType::ProcessingError,
            },
        ],
        // Pattern discriminator commits enclosing PoU when input matches `"abc"`.
        discriminator: Some(alloc::string::String::from("abc")),
        discriminator_test_kind: crate::schema::ir::TestKind::Pattern,
        discriminator_regex: Some(alloc::boxed::Box::new(
            crate::pattern::DfdlRegex::new("abc").unwrap(),
        )),
        discriminator_message: Some(alloc::string::String::from("expected abc")),
        // Variable mutation statements executed during term traversal:
        // - `vExpr` evaluates `{ 1 + 2 }` via `ExprInventory`
        // - `vLit` assigns constant `"const_val"` without allocating an `ExprId`
        set_variables_compiled: vec![
            (
                QName::local("vExpr"),
                Some(parse_expr("1 + 2").unwrap()),
                alloc::string::String::from("{ 1 + 2 }"),
            ),
            (
                QName::local("vLit"),
                None,
                alloc::string::String::from("const_val"),
            ),
        ],
        // Scoped variable instances pushed onto the variable stack for this term's scope:
        // - `vNvi` initializes dynamically with `{ 10 * 2 }`
        // - `vLit` creates a default-less scoped instance (`expr_id = None`, `literal_value = None`)
        new_variable_instances_compiled: vec![
            (
                QName::local("vNvi"),
                Some(parse_expr("10 * 2").unwrap()),
                Some(alloc::string::String::from("{ 10 * 2 }")),
            ),
            (QName::local("vLit"), None, None),
        ],
        ..Default::default()
    };
    // Attach schema source line metadata for variable statement diagnostics (`1-based` XML line numbers).
    props.ext_mut().set_variable_lines = vec![Some(11), Some(12)];
    props.ext_mut().new_variable_instance_lines = vec![Some(21), None];

    // Act: lower single-element schema and run invariant verification.
    let term = simple_elem_term(0, "root", DfdlSimpleType::Int, 1, Some(1), false, props);
    let sem = SemanticSchema::lower_with_context(NodeId(0), core::slice::from_ref(&term), &vmap);
    // Run both standalone SIR self-checks and HIR/SIR cross-verification before inspecting plans.
    sem.verify_self_invariants().unwrap();
    sem.verify_invariants(core::slice::from_ref(&term)).unwrap();

    // Assert: `StatementPlan` boolean summary flags reflect every lowered statement class.
    // Summary bitflags let parser/unparser loops skip statement evaluation entirely when false.
    let sp = sem.statement_plan(NodeId(0)).unwrap();
    // Discriminator and both assert-category bitflags must reflect attached statements.
    assert!(sp.has_pattern_discriminator);
    assert!(sp.has_pattern_asserts);
    assert!(sp.has_expr_asserts);
    // Variable statement bitflags confirm presence of both `setVariable` and `newVariableInstance`.
    assert!(sp.has_set_variables);
    assert!(sp.has_new_variable_instances);

    // Assert: lowered discriminator descriptor preserves pattern kind, raw pattern, regex, and message.
    // Pattern regex is precompiled into `DfdlRegex` so runtime avoids regex recompilation.
    let disc = sp.discriminator.as_deref().unwrap();
    // Verify test kind, unescaped raw pattern string, precompiled matcher, and custom failure message.
    assert_eq!(disc.test_kind, crate::schema::ir::TestKind::Pattern);
    assert_eq!(disc.raw, "abc");
    assert!(disc.regex.is_some());
    assert_eq!(disc.message.as_deref(), Some("expected abc"));

    // Assert: lowered assert descriptors preserve both pattern (assert 0) and expression (assert 1) kinds.
    // Confirm assertion declarations stay in document declaration order (`[0, 1]`).
    let asserts = sp.asserts.as_deref().unwrap();
    assert_eq!(asserts.len(), 2);
    // Assert 0: pattern assert carries compiled `DfdlRegex`, `RecoverableError`, and message.
    // Pattern match failure remains recoverable within an enclosing choice or optional branch.
    assert_eq!(asserts[0].test_kind, crate::schema::ir::TestKind::Pattern);
    assert!(asserts[0].compiled_regex.is_some());
    assert_eq!(
        asserts[0].failure_type,
        crate::schema::ir::FailureType::RecoverableError
    );
    assert_eq!(asserts[0].message.as_deref(), Some("digits only"));
    // Assert 1: expression assert retains original `{ . gt 0 }` text alongside bound AST.
    assert_eq!(asserts[1].test_kind, crate::schema::ir::TestKind::Expression);
    assert_eq!(asserts[1].test_expr, "{ . gt 0 }");

    // Assert: `set_vars` slots, expression handles, literal fallback strings, and schema source lines.
    let set_vars = sp.set_vars.as_deref().unwrap();
    assert_eq!(set_vars.len(), 2);
    // First setVariable (`vExpr`) binds to dynamic expression (`expr_id.is_some()`, no literal).
    // Expression-backed `setVariable` stores an `ExprId` into `ExprInventory` and retains XML line `11`.
    assert_eq!(set_vars[0].var_name, QName::local("vExpr"));
    assert!(set_vars[0].slot.is_some());
    assert!(set_vars[0].expr_id.is_some());
    assert_eq!(set_vars[0].literal_value, None);
    assert_eq!(set_vars[0].source_line, Some(11));

    // Second setVariable (`vLit`) stores static literal `"const_val"` with `expr_id = None`.
    // Literal constants bypass expression evaluation completely while keeping XML line `12`.
    assert_eq!(set_vars[1].var_name, QName::local("vLit"));
    assert!(set_vars[1].slot.is_some());
    assert_eq!(set_vars[1].expr_id, None);
    assert_eq!(set_vars[1].literal_value.as_deref(), Some("const_val"));
    assert_eq!(set_vars[1].source_line, Some(12));

    // Assert: `nvi_vars` slots, optional expression handles, and optional source lines.
    let nvi_vars = sp.nvi_vars.as_deref().unwrap();
    assert_eq!(nvi_vars.len(), 2);
    // First NVI (`vNvi`) carries dynamic initializer `{ 10 * 2 }` at schema line 21.
    // Confirms `VarSlot` resolution, dynamic expression binding, and XML line `21`.
    assert_eq!(nvi_vars[0].var_name, QName::local("vNvi"));
    assert!(nvi_vars[0].slot.is_some());
    assert!(nvi_vars[0].expr_id.is_some());
    assert_eq!(nvi_vars[0].literal_value, None);
    assert_eq!(nvi_vars[0].source_line, Some(21));

    // Second NVI (`vLit`) has no default expression/literal and no line annotation (`None`).
    // Uninitialized `newVariableInstance` re-uses its variable's schema-level default on scope entry.
    assert_eq!(nvi_vars[1].var_name, QName::local("vLit"));
    assert!(nvi_vars[1].slot.is_some());
    assert_eq!(nvi_vars[1].expr_id, None);
    assert_eq!(nvi_vars[1].literal_value, None);
    assert_eq!(nvi_vars[1].source_line, None);
}

/// Verifies deduplicated interning of `EscapeScheme` and `NilPlan` pools, migrated
/// `FramingPlan` padding fields (`text_pad_kind`, `text_output_min_length`), and static
/// delimiter lookup (`static_delim_raw`).
///
/// # Scenarios Covered
///
/// - Two siblings `a` and `b` with identical `CompiledEscapeScheme` (`EscapeCharacter("\\")`),
///   `NilPlan` (`LiteralValue`, `"%ES; NIL"`, `Both`), and padding (`PadChar`, `minLength = 4`)
///   deduplicate to identical `escape_scheme_id` and `nil_plan_id` handles.
/// - `NilPlan::first_nil_alt_matches_empty` is `true` because `%ES;` leads `"%ES; NIL"`.
/// - Sequence separator `","` is interned into the static delimiter pool and retrieved via
///   `sem.static_delim_raw(seq_term.framing.separator)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text padding & `textOutputMinLength`)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape schemes)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable elements & `nilValue`)
#[test]
fn test_sir_escape_scheme_nil_plan_pools_and_framing_padding() {
    use crate::schema::ir::{
        CompiledEscapeScheme, EscapeCharacterPolicy, EscapeKind, GenerateEscapeBlock, NilKind,
        NilValueDelimiterPolicy, TextPadKind,
    };

    // Arrange: backslash escape-character scheme (`\` escapes delimiters and `\` itself)
    // shared by two delimited nillable string siblings `a` and `b`.
    let scheme = CompiledEscapeScheme {
        // Single-character escape mode (rather than `EscapeBlock` start/end tokens).
        escape_kind: EscapeKind::EscapeCharacter,
        // Escapes delimiters only (`EscapeCharacterPolicy::Delimiters`).
        escape_character_policy: EscapeCharacterPolicy::Delimiters,
        // Static escape character `\` (and `\` as its own escape-escape character).
        escape_character: Some(alloc::string::String::from("\\")),
        escape_character_ast: None,
        escape_escape_character: Some(alloc::string::String::from("\\")),
        escape_escape_character_ast: None,
        escape_block_start: None,
        escape_block_end: None,
        extra_escaped_characters: vec![],
        // Block-generation policy (unused under `EscapeCharacter`, defaults to `WhenNeeded`).
        generate_escape_block: GenerateEscapeBlock::WhenNeeded,
    };

    // Identical properties for `a` and `b`: pad with char down to 4 chars, backslash escapes,
    // and dual nil alternatives `"%ES; NIL"` (leading `%ES;` allows empty unparse fallback).
    let p_a = ResolvedProperties {
        // Text representation required for delimited strings, escape schemes, and padding.
        representation: Representation::Text,
        // Delimited length consumes content up to the enclosing sequence separator `,`.
        length_kind: LengthKind::Delimited,
        // Unparsing pads strings shorter than 4 characters using `textStringPadCharacter`.
        text_pad_kind: TextPadKind::PadChar,
        text_output_min_length: 4,
        // Attach the shared escape scheme for interning into `SemanticSchema`'s escape pool.
        escape_scheme: Some(alloc::boxed::Box::new(scheme.clone())),
        // Literal nil matching with `%ES;` (empty string) or `"NIL"` under `Both` delimiter policy.
        nil_kind: NilKind::LiteralValue,
        nil_value_delimiter_policy: NilValueDelimiterPolicy::Both,
        nil_value_prop: Some(DfdlProp::Constant(alloc::string::String::from("%ES; NIL"))),
        ..Default::default()
    };

    // Identical clone for sibling `b` so pool deduplication collapses both onto the same pool IDs.
    let p_b = p_a.clone();

    // Enclosing sequence uses comma `,` separator (interned into `StaticDelimId` pool).
    let p_seq = ResolvedProperties {
        separator_prop: Some(DfdlProp::Constant(alloc::string::String::from(","))),
        ..Default::default()
    };

    // Nillable elements `a` (`NodeId(1)`), `b` (`NodeId(2)`), sequence (`NodeId(3)`), and complex root (`NodeId(0)`).
    let elem_a = simple_elem_term(1, "a", DfdlSimpleType::String, 1, Some(1), true, p_a);
    let elem_b = simple_elem_term(2, "b", DfdlSimpleType::String, 1, Some(1), true, p_b);
    // Ordered sequence concatenating `[a, b]` with comma separator framing.
    let seq = CompiledTerm {
        id: NodeId(3),
        name: QName::local("seq"),
        properties: alloc::sync::Arc::new(p_seq),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(1), NodeId(2)],
        }),
    };
    // Complex root element wrapping `seq` (`NodeId(3)`).
    let root = CompiledTerm {
        id: NodeId(0),
        name: QName::local("root"),
        properties: alloc::sync::Arc::new(ResolvedProperties::default()),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(NodeId(3)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
    };

    // Act: lower and run both SIR self-invariants and HIR/SIR cross-checks.
    let terms = vec![root, elem_a, elem_b, seq];
    let sem = SemanticSchema::lower(&terms);
    sem.verify_self_invariants().unwrap();
    sem.verify_invariants(&terms).unwrap();

    // Assert: `escape_scheme_id` and `nil_plan_id` deduplicate identically across `a` and `b`,
    // and `FramingPlan` preserves migrated padding fields (`PadChar`, `minLength = 4`).
    let fa = sem.framing_plan(NodeId(1)).unwrap();
    let fb = sem.framing_plan(NodeId(2)).unwrap();
    // Both escape scheme and nil plan IDs deduplicate to shared non-None pool indices.
    assert!(fa.has_escape_scheme);
    assert_eq!(fa.escape_scheme_id, fb.escape_scheme_id);
    assert!(fa.escape_scheme_id.is_some());
    assert_eq!(fa.nil_plan_id, fb.nil_plan_id);
    assert!(fa.nil_plan_id.is_some());
    // Text padding mode and output minimum character length survive HIR-to-SIR migration.
    assert_eq!(fa.text_pad_kind, TextPadKind::PadChar);
    assert_eq!(fa.text_output_min_length, 4);

    // Assert: pool accessors return exact `CompiledEscapeScheme`, `NilPlan`, and sequence delimiter.
    // Lookup by `NodeId(1)` retrieves the original escape scheme struct unchanged.
    assert_eq!(sem.term_escape_scheme(NodeId(1)), Some(&scheme));
    let np = sem.term_nil_plan(NodeId(1)).unwrap();
    assert_eq!(np.nil_kind, NilKind::LiteralValue);
    assert_eq!(np.nil_value_delimiter_policy, NilValueDelimiterPolicy::Both);
    // `%ES;` leads `"%ES; NIL"`, setting `first_nil_alt_matches_empty` for empty-nil unparsing.
    assert!(np.first_nil_alt_matches_empty);
    assert_eq!(np.nil_value.as_deref(), Some("%ES; NIL"));

    // Verify interned sequence separator `","` matches raw static delimiter lookup.
    // Confirms separator string was interned into the static delimiter pool without retaining HIR props.
    let seq_term = sem.semantic_term(NodeId(3)).unwrap();
    assert_eq!(
        sem.static_delim_raw(seq_term.framing.separator),
        Some(",")
    );
}

/// Verifies pool interning and deduplication for `TextFormatPlan`, `BinaryFormatPlan`,
/// `ExtendedFramingPlan`, `CalendarPlan`, and `PropertyIntrospectionPlan`.
///
/// # Scenarios Covered
///
/// - Default-property root term omits optional format pools (`text_format_id == None`,
///   `binary_format_id == None`, `extended_framing_id == None`, `calendar_plan_id == None`).
/// - Two `Date` siblings (`a`, `b`) with identical custom text/binary/calendar/bidi/prefix-length
///   configurations share identical pool IDs across all four pools.
/// - Non-calendar `Int` sibling (`c`) sharing the same property bundle still retains its
///   `calendar_plan_id` for `dfdl:property` / introspection queries while having `bcd_layout = None`.
/// - Accessors `term_text_format`, `term_binary_format`, `term_extended_framing`, and
///   `term_property_introspection` return exact lowered fields.
///
/// # Why Pool Deduplication & Default Omission Matter
///
/// Cold formatting bundles (`TextFormatPlan`, `BinaryFormatPlan`, `ExtendedFramingPlan`,
/// `CalendarPlan`) are stored out-of-line in schema-wide interned tables and referenced by
/// compact 16/32-bit pool indices on `FramingPlan`. Default terms keep `None` handles (paying
/// zero heap allocation), while rich sibling terms share deduplicated slots across every schema term.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`prefixLengthType` & `prefixIncludesPrefixLength`)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text number patterns, rounding & zoned sign styles)
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (BCD binary calendar properties)
#[test]
fn test_sir_format_binary_calendar_extras_pools_dedup_and_invariants() {
    use crate::schema::ir::{
        BinaryNumberCheckPolicy, CalendarProperties, PrefixLengthDescriptor, TextBidiProperties,
        TextNumberExtras, TextNumberRoundingMode, TextZonedSignStyle,
    };

    // Arrange: rich property bundle exercising text formatting, packed binary, BCD calendar,
    // prefix-length descriptor, and bidi metadata.
    let mut custom = ResolvedProperties {
        // 4-byte (32-bit) alignment and `'0'` pad character.
        alignment: 4,
        alignment_units: AlignmentUnits::Bytes,
        // Single zero digit padding char for text string/number formatting.
        text_pad_char: alloc::string::String::from("0"),
        // Packed decimal with 2 implied fractional digits (`binaryDecimalVirtualPoint = 2`).
        binary_number_rep: BinaryNumberRep::Packed,
        binary_decimal_virtual_point: 2,
        // Text number formatting extras: pattern, explicit RoundUp mode, 0.05 increment, and zoned sign style.
        text_number_extras: Some(alloc::boxed::Box::new(TextNumberExtras {
            // Fixed-decimal ICU pattern with 3 integer and 2 fractional digits.
            text_number_pattern: Some(alloc::string::String::from("000.00")),
            // Explicit rounding mode overrides pattern-implied half-even rounding.
            text_number_rounding_explicit: true,
            text_number_rounding_mode: TextNumberRoundingMode::RoundUp,
            // Increment quantum `0.05` rounds values away from zero to nearest 1/20th.
            text_number_rounding_increment: Some(alloc::string::String::from("0.05")),
            // EBCDIC-translated ASCII zoned overpunch convention for sign nibble.
            text_zoned_sign_style: TextZonedSignStyle::AsciiTranslatedEbcdic,
            ..Default::default()
        })),
        // BCD binary calendar properties (`yyyyMMdd`, explicit pattern kind, `UTC` timezone).
        calendar: Some(alloc::boxed::Box::new(CalendarProperties {
            // Packed BCD nibbles decoding explicit 8-digit `yyyyMMdd` dates in UTC.
            binary_calendar_rep: BinaryCalendarRep::Bcd,
            // Explicit format string pattern disables implicit XML Schema date formatting.
            calendar_pattern_kind_explicit: true,
            calendar_pattern_prop: Some(DfdlProp::Constant(alloc::string::String::from("yyyyMMdd"))),
            calendar_time_zone_prop: Some(DfdlProp::Constant(alloc::string::String::from("UTC"))),
            ..Default::default()
        })),
        // Prefix-length descriptor naming `xs:unsignedShort` and including prefix length in total.
        prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
            // 16-bit unsigned integer prefix length type included in the prefixed byte count.
            name: alloc::string::String::from("xs:unsignedShort"),
            ..Default::default()
        })),
        // Prefix count value includes the 2 bytes occupied by the `xs:unsignedShort` header itself.
        prefix_includes_prefix_length: true,
        ..Default::default()
    };
    // Extension properties: strict packed check policy, custom sign nibbles, and visual bidi ordering.
    // Populates `BinaryFormatPlan` and `ExtendedFramingPlan` cold fields simultaneously.
    let ext = custom.ext_mut();
    // Reject invalid BCD/packed sign nibbles (`0xA..0xF` digits) strictly during parse.
    ext.binary_number_check_policy = BinaryNumberCheckPolicy::Strict;
    // Four-token DFDL sign nibble mapping (positive, negative, unsigned, zero).
    ext.binary_packed_sign_codes = Some(alloc::string::String::from("C D F C"));
    ext.text_bidi = Some(alloc::boxed::Box::new(TextBidiProperties {
        // Explicit visual text ordering triggers bidirectional formatting pool population.
        text_ordering: Some(alloc::string::String::from("visual")),
        ..Default::default()
    }));

    // Two identical `xs:date` elements (`NodeId(1)`, `NodeId(2)`) should share all format pool IDs.
    // Both `a` and `b` are mandatory singleton dates sharing identical `custom` configuration.
    let elem_a = simple_elem_term(1, "a", DfdlSimpleType::Date, 1, Some(1), false, custom.clone());
    let elem_b = simple_elem_term(2, "b", DfdlSimpleType::Date, 1, Some(1), false, custom.clone());
    // Non-calendar simple element that still declares calendar properties in scope.
    let elem_c = simple_elem_term(3, "c", DfdlSimpleType::Int, 1, Some(1), false, custom);

    // Enclosing sequence (`NodeId(4)`) and default-configured complex root (`NodeId(0)`).
    let seq = CompiledTerm {
        // Ordered container sequencing `[a, b, c]` under default-property root.
        id: NodeId(4),
        name: QName::local("seq"),
        properties: alloc::sync::Arc::new(ResolvedProperties::default()),
        kind: TermKind::Sequence(CompiledSequence {
            // Members `[a(1), b(2), c(3)]` test pool dedup vs. cross-type calendar separation.
            members: vec![NodeId(1), NodeId(2), NodeId(3)],
        }),
    };
    let root = CompiledTerm {
        // Default-configured complex root `NodeId(0)` verifies optional pool omission (`None`).
        id: NodeId(0),
        name: QName::local("root"),
        properties: alloc::sync::Arc::new(ResolvedProperties::default()),
        kind: TermKind::Element(CompiledElement {
            // Required singleton root occurrence `[1..1]`, non-nillable.
            name: QName::local("root"),
            type_ir: CompiledType::Complex(NodeId(4)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
    };

    // Act: lower schema and verify invariants.
    let terms = vec![root, elem_a, elem_b, elem_c, seq];
    let sem = SemanticSchema::lower(&terms);
    // Validate both intra-SIR pool bounds and HIR-to-SIR cross-checks.
    sem.verify_self_invariants().unwrap();
    sem.verify_invariants(&terms).unwrap();

    // Pure-default terms omit optional pools.
    // Leaves `None` pool handles so simple default elements pay zero heap/vector overhead.
    let f_root = sem.framing_plan(NodeId(0)).unwrap();
    // All four cold format pool handles remain unset on default-property root.
    assert_eq!(f_root.text_format_id, None);
    assert_eq!(f_root.binary_format_id, None);
    assert_eq!(f_root.extended_framing_id, None);
    assert_eq!(f_root.calendar_plan_id, None);

    // Identical non-default configs deduplicate to shared pool IDs.
    // `a` and `b` share `DfdlSimpleType::Date` + identical format properties -> identical IDs across all 4 pools.
    let fa = sem.framing_plan(NodeId(1)).unwrap();
    let fb = sem.framing_plan(NodeId(2)).unwrap();
    let fc = sem.framing_plan(NodeId(3)).unwrap();
    // Pool IDs for `a` and `b` must match across every optional pool table.
    assert_eq!(fa.text_format_id, fb.text_format_id);
    assert_eq!(fa.binary_format_id, fb.binary_format_id);
    assert_eq!(fa.extended_framing_id, fb.extended_framing_id);
    assert_eq!(fa.calendar_plan_id, fb.calendar_plan_id);
    // Verify all four optional pool handles were allocated for `a`.
    assert!(fa.text_format_id.is_some());
    assert!(fa.binary_format_id.is_some());
    assert!(fa.extended_framing_id.is_some());
    assert!(fa.calendar_plan_id.is_some());
    // elem_c has no simple Date type so its bcd_layout is None, distinct from Date elements,
    // while still preserving its calendar properties in the pool.
    assert!(fc.calendar_plan_id.is_some());

    // Assert: each specialized pool preserves exact values for `a` (`NodeId(1)`).
    // Verify `TextFormatPlan` fields (`text_pad_char`, rounding flags/mode/increment).
    let tf = sem.term_text_format(NodeId(1)).unwrap();
    // Pad character `'0'` used for padding text values up to fixed/minimum width.
    assert_eq!(tf.text_pad_char, "0");
    // Explicit rounding mode `RoundUp` with 0.05 increment preserved verbatim.
    assert!(tf.text_number_rounding_explicit);
    assert_eq!(tf.text_number_rounding_mode, TextNumberRoundingMode::RoundUp);
    assert_eq!(tf.text_number_rounding_increment.as_deref(), Some("0.05"));

    // Verify `BinaryFormatPlan` fields (`Packed` rep, virtual decimal point, sign codes).
    let bf = sem.term_binary_format(NodeId(1)).unwrap();
    // Confirm packed rep and implied fractional scaling metadata.
    assert_eq!(bf.binary_number_rep, BinaryNumberRep::Packed);
    // `binaryDecimalVirtualPoint = 2` scales packed integer digits by `10^-2`.
    assert_eq!(bf.binary_decimal_virtual_point, 2);
    // Custom packed sign nibble table `"C D F C"` (positive, negative, unsigned, zero).
    assert_eq!(bf.binary_packed_sign_codes.as_deref(), Some("C D F C"));

    // Verify `ExtendedFramingPlan` and `PropertyIntrospectionPlan` fields.
    // `ExtendedFramingPlan` holds cold prefix-length and bidi attributes without bloating `FramingPlan`.
    let ex = sem.term_extended_framing(NodeId(1)).unwrap();
    // Verify inclusive prefix-length toggle and resolved descriptor type QName.
    assert!(ex.prefix_includes_prefix_length);
    assert_eq!(
        ex.prefix_length_type.as_ref().map(|d| d.name.as_ref()),
        Some("xs:unsignedShort")
    );
    // `PropertyIntrospectionPlan` preserves raw unnormalized alignment (`4`) for `dfdl:property('alignment')`.
    let pi = sem.term_property_introspection(NodeId(1)).unwrap();
    assert_eq!(pi.alignment, 4);
}

/// Exhaustively verifies SIR-native `SemanticSchema::lookup_dfdl_property` and
/// `SemanticSchema::lookup_dfdl_property_ast` parity against HIR `ResolvedProperties`
/// across 110 DFDL property keys (covering defaults, rich dynamic expressions, and
/// explicit constant overrides including raw `%HT;` / empty-TZ edge cases).
///
/// # Why This Matters
///
/// `dfdl:property($name)` allows DFDL expressions to introspect properties at runtime,
/// after HIR `ResolvedProperties` has been dropped or compacted into `SemanticSchema` pools
/// (`PropertyIntrospectionPlan`, `TextFormatPlan`, `BinaryFormatPlan`, `CalendarPlan`,
/// `FramingPlan`, `ExtendedFramingPlan`, `NilPlan`, `EscapeScheme`). Any mismatch in
/// string formatting, default synthesis, raw entity preservation (`%HT;`), or precompiled
/// AST lookup would break `dfdl:property()` semantics on SIR-only engines.
///
/// # Test Terms (`NodeId(0..=2)`)
///
/// ```text
/// NodeId(0) def  : Pure default String[1..1] (baseline default property values)
/// NodeId(1) rich : Nillable Date[1..1] with dynamic ASTs & overrides across all 110 keys
/// NodeId(2) con  : Optional Int[0..3] with constant `%HT;` fillByte, `{{lit` IVC, "" TZ
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL string entities like `%HT;` and `{{` escaping)
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Byte order & encodings)
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, alignment, delimiters, length)
/// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple type physical representations & escape schemes)
/// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) (`dfdl:property` function semantics)
#[test]
fn test_sir_lookup_dfdl_property_parity_with_hir() {
    use crate::schema::ir::{
        BooleanProperties, CalendarCheckPolicy, CalendarFirstDayOfWeek, CalendarProperties,
        CompiledEscapeScheme, EscapeCharacterPolicy, EscapeKind, GenerateEscapeBlock, NilKind,
        NilValueDelimiterPolicy, PrefixLengthDescriptor, TextBidiProperties, TextJustification,
        TextNumberCheckPolicy, TextNumberExtras, TextNumberRoundingMode, TextPadKind,
        TextZonedSignStyle, Utf16Width,
    };

    /// Parses a braced DFDL property expression string `{ ... }` into `DfdlProp::Expression`.
    ///
    /// # Arguments
    ///
    /// - `raw`: Braced expression literal (e.g., `"{ 'littleEndian' }"`).
    ///
    /// # Returns
    ///
    /// A compiled `DfdlProp::Expression` preserving both raw braced text and XPath AST.
    fn parse_prop_ast<T>(raw: &str) -> DfdlProp<T> {
        let inner = raw.trim().strip_prefix('{').unwrap().strip_suffix('}').unwrap();
        let ast = crate::expr::parse_expr(inner).unwrap();
        DfdlProp::Expression(alloc::boxed::Box::new(crate::schema::ir::DfdlPropExpr {
            raw: alloc::string::String::from(raw),
            ast,
        }))
    }

    // Arrange Term 1 (`rich`): populates nearly every DFDL property with expression ASTs and non-defaults.
    let mut rich = ResolvedProperties {
        // DFDL §11.1–11.2: dynamic byteOrder, dynamic UTF-16LE encoding, error policy, case sensitivity.
        // Cache values and dynamic ASTs together so HIR and SIR introspect identically.
        byte_order: ByteOrder::LittleEndian,
        byte_order_prop: parse_prop_ast("{ 'littleEndian' }"),
        encoding: EncodingKind::Utf16Le,
        encoding_prop: parse_prop_ast("{ 'UTF-16LE' }"),
        // Error policy enabled on parse/unparse while explicit definition flag tests default-vs-defined priority.
        encoding_error_policy_error: true,
        encoding_error_policy_defined: false,
        ignore_case: true,
        // DFDL §12.1: manual 2-bit alignment, leading/trailing skip, undefined fillByte sentinel.
        // `fill_byte_defined = false` ensures introspection falls back cleanly without custom fillByte override.
        alignment: 2,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        leading_skip: 1,
        trailing_skip: 3,
        fill_byte: 0x1F,
        fill_byte_defined: false,
        // DFDL §12.2: dynamic initiator, terminator, separator, and final-terminator flag.
        initiator_prop: Some(parse_prop_ast("{ '[' }")),
        terminator_prop: Some(parse_prop_ast("{ ']' }")),
        separator_prop: Some(parse_prop_ast("{ ',' }")),
        document_final_terminator_can_be_missing: true,
        // DFDL §12.3: explicit 12-char length and prefix-length inclusion flag.
        length_kind: LengthKind::Explicit,
        length: Some(12),
        length_prop: Some(parse_prop_ast("{ 12 }")),
        length_units: LengthUnits::Characters,
        prefix_includes_prefix_length: true,
        // DFDL §13.2: text representation, pad/trim kinds, min output length, center justification, truncation.
        representation: Representation::Text,
        text_pad_kind: TextPadKind::PadChar,
        text_trim_kind: TextTrimKind::PadChar,
        text_output_min_length: 7,
        text_string_justification: TextJustification::Center,
        text_pad_char: alloc::string::String::from("_"),
        truncate_specified_length_string: true,
        // DFDL §13.6–13.7: zoned hex text number and BCD binary number with negative virtual point.
        // Base-16 text number + negative decimal virtual point test signed format serialization parity.
        decimal_signed: false,
        text_number_rep: TextNumberRep::Zoned,
        text_number_check_policy: TextNumberCheckPolicy::Strict,
        text_number_justification: TextJustification::Center,
        text_standard_base: 16,
        binary_number_rep: BinaryNumberRep::Bcd,
        binary_decimal_virtual_point: -2,
        // DFDL §13.15: character-based nil representation with initiator-only delimiter policy.
        nil_kind: NilKind::LiteralCharacter,
        nil_value_prop: Some(parse_prop_ast("{ 'NIL' }")),
        nil_value_delimiter_policy: NilValueDelimiterPolicy::Initiator,
        // DFDL §14: unordered sequence with prefix separator and never-suppress policy.
        sequence_kind: SequenceKind::Unordered,
        separator_position: SeparatorPosition::Prefix,
        separator_suppression_policy: SeparatorSuppressionPolicy::Never,
        initiated_content: true,
        // DFDL §15: explicit 16-unit choice length, dynamic dispatch key, multi-key branch key.
        choice_length_kind: LengthKind::Explicit,
        choice_length: Some(16),
        choice_dispatch_key: Some(alloc::string::String::from("{ ./tag }")),
        choice_dispatch_key_ast: Some(alloc::boxed::Box::new(
            crate::expr::parse_expr("./tag").unwrap(),
        )),
        choice_branch_key: Some(alloc::string::String::from("k1 k2")),
        // DFDL §16–17: expression-driven occurrence count plus IVC and OVC ASTs.
        occurs_count_kind: OccursCountKind::Expression,
        occurs_count_prop: Some(parse_prop_ast("{ ./cnt }")),
        input_value_calc_prop: Some(parse_prop_ast("{ 1 + 2 }")),
        output_value_calc_prop: Some(parse_prop_ast("{ ./x }")),
        // Dynamic escape-block scheme with expression-valued escape characters.
        // Populates `CompiledEscapeScheme` pool with both block delimiters and dynamic escape ASTs.
        escape_scheme: Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_character_policy: EscapeCharacterPolicy::All,
            escape_character: Some(alloc::string::String::from("{ '\\' }")),
            escape_character_ast: Some(alloc::boxed::Box::new(
                crate::expr::parse_expr("'\\\\'").unwrap(),
            )),
            escape_escape_character: Some(alloc::string::String::from("{ '!' }")),
            escape_escape_character_ast: Some(alloc::boxed::Box::new(
                crate::expr::parse_expr("'!'").unwrap(),
            )),
            escape_block_start: Some(alloc::string::String::from("<<")),
            escape_block_end: Some(alloc::string::String::from(">>")),
            extra_escaped_characters: vec!['a', 'b'],
            generate_escape_block: GenerateEscapeBlock::Always,
        })),
        // Text number formatting extras including dynamic decimal/grouping/exponent expressions.
        // Covers every optional `TextFormatPlan` decimal/float/rounding/zoned attribute.
        text_number_extras: Some(alloc::boxed::Box::new(TextNumberExtras {
            text_number_pattern: Some(alloc::string::String::from("#,##0.00")),
            text_standard_decimal_separator_prop: parse_prop_ast("{ ',' }"),
            text_standard_grouping_separator_prop: parse_prop_ast("{ '.' }"),
            text_standard_exponent_rep_prop: Some(parse_prop_ast("{ 'E' }")),
            text_number_pad_character: Some(alloc::string::String::from("0")),
            text_standard_nan_rep: Some(alloc::string::String::from("NaN")),
            text_standard_infinity_rep: Some(alloc::string::String::from("Inf")),
            text_standard_zero_rep: Some(alloc::string::String::from("ZERO")),
            text_number_rounding_mode: TextNumberRoundingMode::RoundFloor,
            text_number_rounding_explicit: true,
            text_number_rounding_increment: Some(alloc::string::String::from("0.1")),
            text_zoned_sign_style: TextZonedSignStyle::AsciiTranslatedEbcdic,
            ..Default::default()
        })),
        // Text and binary boolean representations.
        // Covers both dynamic text Y/N expressions and binary true=1 / false=%ES; tokens.
        boolean: Some(alloc::boxed::Box::new(BooleanProperties {
            text_boolean_true_rep_prop: Some(parse_prop_ast("{ 'Y' }")),
            text_boolean_false_rep_prop: Some(parse_prop_ast("{ 'N' }")),
            text_boolean_justification: TextJustification::Center,
            text_boolean_pad_character: Some(alloc::string::String::from(".")),
            binary_boolean_true_rep: BinaryBooleanRep::Value(1),
            binary_boolean_false_rep: BinaryBooleanRep::Empty,
        })),
        // Full calendar property suite with dynamic pattern/language/timezone expressions.
        // Exercises every `CalendarPlan` introspection field across text and binary calendar properties.
        calendar: Some(alloc::boxed::Box::new(CalendarProperties {
            calendar_pattern_prop: Some(parse_prop_ast("{ 'yyyy-MM-dd' }")),
            calendar_language_prop: Some(parse_prop_ast("{ 'en' }")),
            calendar_time_zone_prop: Some(parse_prop_ast("{ 'UTC' }")),
            calendar_check_policy: CalendarCheckPolicy::Strict,
            calendar_first_day_of_week: CalendarFirstDayOfWeek::Monday,
            text_calendar_justification: TextJustification::Right,
            text_calendar_pad_character: Some(alloc::string::String::from("0")),
            binary_calendar_rep: BinaryCalendarRep::BinarySeconds,
            binary_calendar_epoch: Some(alloc::string::String::from("1970-01-01T00:00:00")),
            calendar_days_in_first_week: 4,
            calendar_century_start: 60,
            calendar_observe_dst: false,
            calendar_pattern_kind_explicit: true,
            ..Default::default()
        })),
        prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
            name: alloc::string::String::from("xs:int"),
            ..Default::default()
        })),
        ..Default::default()
    };
    // Populate cold extension properties on `rich`.
    // Ensures `ExtendedFramingPlan` and `PropertyIntrospectionPlan` retain all rare extension settings.
    let ext = rich.ext_mut();
    ext.alignment_is_implicit = true;
    ext.binary_packed_sign_codes = Some(alloc::string::String::from("A B C D"));
    ext.hidden_group_ref = Some(alloc::string::String::from("hg:grp"));
    ext.escape_scheme_ref = Some(alloc::string::String::from("esc:scheme"));
    ext.length_pattern = Some(alloc::string::String::from("[0-9]+"));
    ext.output_new_line_prop = Some(parse_prop_ast("{ '%LF;' }"));
    ext.occurs_stop_value = Some(alloc::string::String::from("STOP"));
    ext.utf16_width = Utf16Width::Variable;
    ext.binary_float_rep = BinaryFloatRep::Ibm390Hex;
    ext.binary_float_rep_prop = Some(parse_prop_ast("{ 'ieee' }"));
    ext.use_nil_for_default = true;
    // DFDL §13.16 bidirectional text properties.
    ext.text_bidi = Some(alloc::boxed::Box::new(TextBidiProperties {
        text_ordering: Some(alloc::string::String::from("logical")),
        orientation: Some(alloc::string::String::from("LTR")),
        symmetric: Some(alloc::string::String::from("yes")),
        text_shaped: Some(alloc::string::String::from("yes")),
        numeral_shapes: Some(alloc::string::String::from("nominal")),
    }));

    // Arrange Term 2 (`const_props`): constant fillByte `%HT;`, escaped `{{lit`, and empty calendar TZ.
    // Tests preservation of raw unexpanded `%HT;` / `{{lit` / `""` strings on `dfdl:property()`.
    let mut const_props = ResolvedProperties {
        fill_byte: 0x09,
        fill_byte_defined: true,
        alignment: 8,
        encoding_error_policy_defined: true,
        encoding_error_policy_error: false,
        length: Some(9),
        length_prop: Some(DfdlProp::Constant(9)),
        occurs_count_prop: Some(DfdlProp::Constant(3)),
        input_value_calc_prop: Some(DfdlProp::Constant(alloc::string::String::from("{{lit"))),
        calendar: Some(alloc::boxed::Box::new(CalendarProperties {
            calendar_time_zone_prop: Some(DfdlProp::Constant(alloc::string::String::new())),
            ..Default::default()
        })),
        ..Default::default()
    };
    const_props.ext_mut().fill_byte_raw = Some(alloc::string::String::from("%HT;"));

    // Lower `[def, rich, con]` and verify invariants before sweeping all 110 property keys.
    // Covering pure defaults, expression-heavy `rich`, and entity-constant `con` exercises every formatting branch.
    let t_def = simple_elem_term(0, "def", DfdlSimpleType::String, 1, Some(1), false, ResolvedProperties::default());
    let t_rich = simple_elem_term(1, "rich", DfdlSimpleType::Date, 1, Some(1), true, rich);
    let t_const = simple_elem_term(2, "con", DfdlSimpleType::Int, 0, Some(3), false, const_props);
    let terms = vec![t_def, t_rich, t_const];

    // Run both self- and cross-IR invariant validators prior to the 3x110 key matrix sweep.
    let sem = SemanticSchema::lower(&terms);
    sem.verify_self_invariants().unwrap();
    sem.verify_invariants(&terms).unwrap();

    // Exhaustive list of DFDL property names grouped by specification section,
    // plus unknown/prefixed negative probes.
    let keys = [
        // DFDL §11.1–11.2: Byte order, bit order, and encoding
        // Endianness for multi-byte binary representations (`bigEndian` / `littleEndian`).
        "byteOrder",
        // Bit numbering within bytes (`mostSignificantBitFirst` / `leastSignificantBitFirst`).
        "bitOrder",
        // Character encoding name (e.g., `UTF-8`, `UTF-16LE`, `ASCII`, `ISO-8859-1`).
        "encoding",
        // Policy on malformed/unmappable characters (`error` vs. `replace`).
        "encodingErrorPolicy",
        // UTF-16 surrogate mode (`fixed` 2-byte BMP vs. `variable` surrogate pairs).
        "utf16Width",
        // Case sensitivity for text delimiters, booleans, and nil literals.
        "ignoreCase",
        // DFDL §12.1: Alignment, skip, and fill byte
        // Alignment boundary magnitude (1 = byte/bit aligned depending on `alignmentUnits`).
        "alignment",
        // Unit of `alignment`, `leadingSkip`, and `trailingSkip` (`bits` or `bytes`).
        "alignmentUnits",
        // `automatic` (type-driven implicit) vs. `manual` (explicit) alignment mode.
        "alignmentKind",
        // Fixed prefix pad count skipped before initiator/content.
        "leadingSkip",
        // Fixed suffix pad count skipped after content/terminator.
        "trailingSkip",
        // Single-byte pad pattern written into alignment/skip/unused regions.
        "fillByte",
        // DFDL §12.2: Delimiters and empty-element framing
        // Prefix delimiter list or dynamic expression.
        "initiator",
        // Suffix delimiter list or dynamic expression.
        "terminator",
        // Permits missing terminator on the final root document element.
        "documentFinalTerminatorCanBeMissing",
        // Controls whether initiator/terminator appear for empty simple values.
        "emptyValueDelimiterPolicy",
        // Controls whether empty representations match absent vs. empty elements.
        "emptyElementParsePolicy",
        // Line-ending sequence emitted for `%NL;` during unparsing.
        "outputNewLine",
        // DFDL §12.3: Length properties and prefix length
        // Strategy determining element byte/bit extent (`explicit`, `delimited`, `implicit`, `prefixed`, `pattern`, `endOfParent`).
        "lengthKind",
        // Explicit length scalar or expression when `lengthKind="explicit"`.
        "length",
        // Unit of `length` (`bits`, `bytes`, or `characters`).
        "lengthUnits",
        // Regular expression matching extent when `lengthKind="pattern"`.
        "lengthPattern",
        // Simple integer type QName encoding prefix length when `lengthKind="prefixed"`.
        "prefixLengthType",
        // Whether the prefix integer's own length is included in the recorded count.
        "prefixIncludesPrefixLength",
        // DFDL §14.5 & §11: Hidden group ref and general representation
        // QName of hidden model group omitted from the logical infoset.
        "hiddenGroupRef",
        // Physical wire format (`text` vs. `binary`).
        "representation",
        // DFDL §13.16: Bidirectional text
        // Enables/disables Unicode bidirectional text reordering (`yes` / `no`).
        "textBidi",
        // Logical vs. visual character ordering in bidirectional text.
        "textBidiTextOrdering",
        // Base paragraph reading direction (`LTR` / `RTL`).
        "textBidiOrientation",
        // Symmetric character swapping (`yes` / `no`).
        "textBidiSymmetric",
        // Arabic/indic character shaping (`yes` / `no`).
        "textBidiTextShaped",
        // Numeral shape rendering (`nominal` / `national` / `contextual`).
        "textBidiNumeralShapes",
        // DFDL §13.2: Text string padding, trimming, justification, and truncation
        // Padding strategy on unparse (`none` vs. `padChar`).
        "textPadKind",
        // Trimming strategy on parse (`none` vs. `padChar`).
        "textTrimKind",
        // Minimum character/byte width padded on unparse.
        "textOutputMinLength",
        // Alignment of string content within padded field (`left`, `right`, `center`).
        "textStringJustification",
        // Pad character used for string trimming/padding.
        "textStringPadCharacter",
        // Truncates strings exceeding fixed explicit length on unparse.
        "truncateSpecifiedLengthString",
        // DFDL §13.2.1: Escape schemes
        // QName reference to named `dfdl:defineEscapeScheme`.
        "escapeSchemeRef",
        // Escaping mechanism (`escapeCharacter` vs. `escapeBlock`).
        "escapeKind",
        // Character/expression escaping delimiter or literal characters.
        "escapeCharacter",
        // Character/expression escaping the `escapeCharacter` itself.
        "escapeEscapeCharacter",
        // Opening token of an escape block.
        "escapeBlockStart",
        // Closing token of an escape block.
        "escapeBlockEnd",
        // Extra characters escaped beyond delimiters.
        "extraEscapedCharacters",
        // Scope of `escapeCharacter` (`delimiters` vs. `all`).
        "escapeCharacterPolicy",
        // When escape blocks are emitted on unparse (`whenNeeded` vs. `always`).
        "generateEscapeBlock",
        // DFDL §13.6: Text numbers, patterns, rounding, and zoned signs
        // Whether `xs:decimal` allows negative values (`yes` / `no`).
        "decimalSigned",
        // Text numeric encoding (`standard` vs. `zoned`).
        "textNumberRep",
        // Strict vs. lax pattern adherence on parse.
        "textNumberCheckPolicy",
        // Alignment within padded text number field.
        "textNumberJustification",
        // Radix for integer text numbers (`2`, `8`, `10`, `16`).
        "textStandardBase",
        // ICU-style text number format pattern.
        "textNumberPattern",
        // Decimal point character/expression for standard text numbers.
        "textStandardDecimalSeparator",
        // Grouping (thousands) separator character/expression.
        "textStandardGroupingSeparator",
        // Scientific-notation exponent marker (e.g., `E`).
        "textStandardExponentRep",
        // Pad character for text numbers.
        "textNumberPadCharacter",
        // Text token representing IEEE NaN.
        "textStandardNaNRep",
        // Text token representing IEEE Infinity.
        "textStandardInfinityRep",
        // Text token representing zero.
        "textStandardZeroRep",
        // Rounding policy (`explicit` vs. `pattern`).
        "textNumberRounding",
        // Rounding direction (`roundCeiling`, `roundFloor`, `roundUp`, etc.).
        "textNumberRoundingMode",
        // Rounding quantum increment.
        "textNumberRoundingIncrement",
        // Sign overpunch style for zoned decimal numbers.
        "textZonedSignStyle",
        // DFDL §13.7–13.8: Binary numbers and floats
        // Binary numeric encoding (`binary`, `packed`, `ibm4690Packed`, `bcd`).
        "binaryNumberRep",
        // Signed virtual decimal point shift (`10^-n`) for packed/BCD decimals.
        "binaryDecimalVirtualPoint",
        // Binary floating-point encoding (`ieee` vs. `ibm390Hex`).
        "binaryFloatRep",
        // Strict vs. lax nibble/digit validation on packed/BCD binary numbers.
        "binaryNumberCheckPolicy",
        // Four-token nibble codes (`+ - unsigned zero`) for packed decimal signs.
        "binaryPackedSignCodes",
        // DFDL §13.9–13.10: Text and binary booleans
        // Text representation(s) for boolean `true`.
        "textBooleanTrueRep",
        // Text representation(s) for boolean `false`.
        "textBooleanFalseRep",
        // Alignment of text boolean within padded field.
        "textBooleanJustification",
        // Pad character for text booleans.
        "textBooleanPadCharacter",
        // Integer code or `empty` representing binary boolean `true`.
        "binaryBooleanTrueRep",
        // Integer code or `empty` representing binary boolean `false`.
        "binaryBooleanFalseRep",
        // DFDL §13.11–13.13: Calendars (text & binary)
        // ICU calendar format pattern.
        "calendarPattern",
        // `implicit` vs. `explicit` calendar pattern mode.
        "calendarPatternKind",
        // `strict` vs. `lax` calendar field range checking.
        "calendarCheckPolicy",
        // Olson/offset timezone identifier or empty string.
        "calendarTimeZone",
        // Daylight saving time observation (`yes` / `no`).
        "calendarObserveDST",
        // First day of week for week-of-year patterns.
        "calendarFirstDayOfWeek",
        // Minimum days in first week of year (`1..=7`).
        "calendarDaysInFirstWeek",
        // Two-digit year century pivot (`0..=99`).
        "calendarCenturyStart",
        // Locale language tag for month/weekday names.
        "calendarLanguage",
        // Binary calendar encoding (`bcd`, `ibm4690Packed`, `packed`, `binarySeconds`, `binaryMilliseconds`).
        "binaryCalendarRep",
        // Reference timestamp epoch for binary seconds/milliseconds calendars.
        "binaryCalendarEpoch",
        // Alignment of text calendar within padded field.
        "textCalendarJustification",
        // Pad character for text calendars.
        "textCalendarPadCharacter",
        // DFDL §13.15 & §9.4: Nillables and default handling
        // Nil representation kind (`literalValue`, `literalCharacter`, `logicalValue`).
        "nilKind",
        // Space-separated list of nil representation literals or expression.
        "nilValue",
        // Whether nil value includes surrounding initiator/terminator (`none`, `initiator`, `terminator`, `both`).
        "nilValueDelimiterPolicy",
        // Synthesizes nil instead of default value on unparse when element is nillable.
        "useNilForDefault",
        // DFDL §14: Sequences and separators
        // Member ordering (`ordered` vs. `unordered`).
        "sequenceKind",
        // Sequence delimiter list or dynamic expression.
        "separator",
        // Separator placement (`prefix`, `infix`, `postfix`).
        "separatorPosition",
        // Empty/absent item separator omission policy (`never`, `anyEmpty`, `trailingEmpty`, `trailingEmptyStrict`).
        "separatorSuppressionPolicy",
        // Whether branch/member starts with an initiator (`yes` / `no`).
        "initiatedContent",
        // Floating element placement in ordered sequences (`yes` / `no`).
        "floating",
        // DFDL §15: Choices
        // Choice extent mode (`implicit` vs. `explicit`).
        "choiceLengthKind",
        // Explicit choice extent when `choiceLengthKind="explicit"`.
        "choiceLength",
        // Runtime dispatch expression evaluated by the enclosing choice.
        "choiceDispatchKey",
        // Branch key list matched against `choiceDispatchKey`.
        "choiceBranchKey",
        // DFDL §16–17: Arrays, calculated values, and parse/unparse policy
        // Array occurrence bound mode (`fixed`, `implicit`, `parsed`, `expression`, `stopValue`).
        "occursCountKind",
        // Expression or integer giving occurrence count when `occursCountKind="expression"`.
        "occursCount",
        // Sentinel value terminating `occursCountKind="stopValue"` arrays.
        "occursStopValue",
        // Parse-time expression computing a non-represented element value.
        "inputValueCalc",
        // Unparse-time expression computing a represented element value.
        "outputValueCalc",
        // Restricts compilation/execution to `parseOnly` or `parseUnparse`.
        "parseUnparsePolicy",
        // Negative / prefixed key probes
        // Unrecognized property name must fail lookup identically on HIR and SIR.
        "unknownProperty",
        // Namespace-prefixed property name must fail unprefixed lookup parity identically.
        "dfdl:encoding",
    ];

    // Assert: SIR property string values and compiled ASTs match HIR across every `(term, key)` pair.
    for term in &terms {
        for key in keys {
            // Evaluate HIR `lookup_dfdl_property` and normalize errors to `"{kind:?}: {message}"` for comparison.
            let hir_val = term
                .properties
                .lookup_dfdl_property(key)
                .map(alloc::borrow::Cow::into_owned)
                .map_err(|e| alloc::format!("{:?}: {}", e.kind, e.message));
            // Evaluate SIR `lookup_dfdl_property` on the lowered `SemanticSchema` for identical `(term.id, key)`.
            let sir_val = sem
                .lookup_dfdl_property(term.id, key)
                .map(alloc::borrow::Cow::into_owned)
                .map_err(|e| alloc::format!("{:?}: {}", e.kind, e.message));
            // Exact string/error parity ensures runtime `dfdl:property()` behaves identically on SIR vs. HIR.
            assert_eq!(
                sir_val, hir_val,
                "lookup_dfdl_property mismatch for term={} key={}",
                term.id.0, key
            );
            // Verify precompiled property AST equality so dynamic property expressions execute identically without reparsing.
            assert_eq!(
                sem.lookup_dfdl_property_ast(term.id, key),
                term.properties.lookup_dfdl_property_ast(key),
                "lookup_dfdl_property_ast mismatch for term={} key={}",
                term.id.0,
                key
            );
        }
    }
}

/// Verifies `lookup_dfdl_property` and `lookup_dfdl_property_ast` parity between SIR and HIR
/// for inherited sequence/choice properties on element terms, explicit empty delimiter strings
/// vs. absent delimiters, and sequence/choice-owned properties.
///
/// # Fixture Terms (`NodeId(0..4)`)
///
/// ```text
/// NodeId(0) elem_inherited   : Element<String>[1..5], LE/ISO-8859-1, inherited seq/choice props + ext props
/// NodeId(1) elem_empty_delim : Element<Int>[1..1], explicit "" initiator/terminator/separator + calc exprs
/// NodeId(2) seq_owner        : Sequence(members=[0,1]), Unordered, prefix ',', Never suppression
/// NodeId(3) choice_owner     : Choice(branches=[0]), Explicit 24b, dynamic choiceDispatchKey "{ ./kind }"
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Property inheritance across term kinds)
/// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) (`dfdl:property` evaluation)
#[test]
fn test_sir_lookup_dfdl_property_inherited_and_static_parity() {
    use crate::schema::ir::{
        CompiledChoice, CompiledSequence, CompiledTerm, LengthKind, OccursCountKind,
        SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind, TermKind,
    };

    /// Parses a braced `{ ... }` expression into `DfdlProp::Expression` for `String` properties.
    ///
    /// # Arguments
    ///
    /// - `raw`: Braced DFDL expression string (including outer `{` and `}`).
    ///
    /// # Returns
    ///
    /// A compiled `DfdlProp::Expression` preserving both `raw` text and parsed XPath AST.
    fn parse_prop_expr(raw: &str) -> DfdlProp<alloc::string::String> {
        // Strip outer `{ ... }` braces before invoking the XPath 2.0 expression parser.
        let inner = raw.trim().strip_prefix('{').unwrap().strip_suffix('}').unwrap();
        // Compile inner XPath expression into boxed AST.
        let ast = crate::expr::parse_expr(inner).unwrap();
        // Preserve raw braced string alongside precompiled AST.
        DfdlProp::Expression(alloc::boxed::Box::new(crate::schema::ir::DfdlPropExpr {
            raw: alloc::string::String::from(raw),
            ast,
        }))
    }

    // Element inheriting non-element sequence/choice properties and declaring static delimiters/calcs.
    let mut elem_props = ResolvedProperties {
        // Static little-endian byte order, synchronized between enum field and `DfdlProp`.
        byte_order: ByteOrder::LittleEndian,
        byte_order_prop: DfdlProp::Constant(ByteOrder::LittleEndian),
        // ISO-8859-1 single-byte encoding, synchronized between enum field and `DfdlProp`.
        encoding: EncodingKind::Iso8859_1,
        encoding_prop: DfdlProp::Constant(EncodingKind::Iso8859_1),
        // Explicit ASCII `*` fill byte (`0x2A`) marked defined.
        fill_byte: b'*',
        fill_byte_defined: true,
        // 4-byte boundary alignment (32-bit normalized in SIR) with 2-byte leading skip, 1-byte trailing skip.
        alignment: 4,
        alignment_units: AlignmentUnits::Bytes,
        leading_skip: 2,
        trailing_skip: 1,
        // Static angle-bracket initiator/terminator and pipe separator delimiters.
        initiator_prop: Some(DfdlProp::Constant(alloc::string::String::from("<"))),
        terminator_prop: Some(DfdlProp::Constant(alloc::string::String::from(">"))),
        separator_prop: Some(DfdlProp::Constant(alloc::string::String::from("|"))),
        // Fixed 8-unit explicit length and 5-occurrence fixed array count.
        length_kind: LengthKind::Explicit,
        length: Some(8),
        length_prop: Some(DfdlProp::Constant(8)),
        occurs_count_kind: OccursCountKind::Fixed,
        occurs_count_prop: Some(DfdlProp::Constant(5)),
        // Static constant strings on inputValueCalc and outputValueCalc (non-expression form).
        input_value_calc_prop: Some(DfdlProp::Constant(alloc::string::String::from("hello"))),
        output_value_calc_prop: Some(DfdlProp::Constant(alloc::string::String::from("world"))),
        // Sequence/choice properties present on element to verify introspection fidelity.
        sequence_kind: SequenceKind::Unordered,
        separator_position: SeparatorPosition::Postfix,
        separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmptyStrict,
        initiated_content: true,
        choice_length_kind: LengthKind::Explicit,
        choice_length: Some(32),
        choice_dispatch_key: Some(alloc::string::String::from("k0")),
        choice_branch_key: Some(alloc::string::String::from("b1 b2")),
        ..Default::default()
    };
    // Populate rarely used extension properties stored out-of-line in `ResolvedPropertiesExt`.
    {
        let ext = elem_props.ext_mut();
        // Use nil representation when synthesizing default values (`useNilForDefault="true"`).
        ext.use_nil_for_default = true;
        // References to hidden group and escape scheme QNames.
        ext.hidden_group_ref = Some(alloc::string::String::from("tns:hiddenGrp"));
        ext.escape_scheme_ref = Some(alloc::string::String::from("tns:escScheme"));
        // Raw fillByte string before byte resolution and multi-entity outputNewLine specifier.
        ext.fill_byte_raw = Some(alloc::string::String::from("*"));
        ext.output_new_line_prop = Some(DfdlProp::Constant(alloc::string::String::from("%CR;%LF;")));
    }

    // Element with explicit empty delimiter strings `""` (distinct from `None` / absent delimiters)
    // and dynamic braced calculation expressions `{ 42 }` / `{ 99 }`.
    let empty_delim_elem_props = ResolvedProperties {
        initiator_prop: Some(DfdlProp::Constant(alloc::string::String::new())),
        terminator_prop: Some(DfdlProp::Constant(alloc::string::String::new())),
        separator_prop: Some(DfdlProp::Constant(alloc::string::String::new())),
        input_value_calc_prop: Some(parse_prop_expr("{ 42 }")),
        output_value_calc_prop: Some(parse_prop_expr("{ 99 }")),
        ..Default::default()
    };

    // Sequence term owning sequence-scoped properties: unordered, prefix `','`, never suppress, initiated.
    let seq_props = ResolvedProperties {
        sequence_kind: SequenceKind::Unordered,
        separator_prop: Some(DfdlProp::Constant(alloc::string::String::from(","))),
        separator_position: SeparatorPosition::Prefix,
        separator_suppression_policy: SeparatorSuppressionPolicy::Never,
        initiated_content: true,
        ..Default::default()
    };

    // Choice term owning choice-scoped properties: 24-unit explicit length, initiated content, dynamic dispatch key.
    let choice_props = ResolvedProperties {
        choice_length_kind: LengthKind::Explicit,
        choice_length: Some(24),
        initiated_content: true,
        choice_dispatch_key: Some(alloc::string::String::from("{ ./kind }")),
        choice_dispatch_key_ast: Some(alloc::boxed::Box::new(
            crate::expr::parse_expr("./kind").unwrap(),
        )),
        ..Default::default()
    };

    // NodeId(0): string array [1..5] with inherited/extended properties.
    let t_elem = simple_elem_term(0, "elem_inherited", DfdlSimpleType::String, 1, Some(5), false, elem_props);
    // NodeId(1): scalar int with explicit empty delimiters and dynamic IVC/OVC.
    let t_empty = simple_elem_term(1, "elem_empty_delim", DfdlSimpleType::Int, 1, Some(1), false, empty_delim_elem_props);
    // NodeId(2): container sequence wrapping NodeId(0) and NodeId(1).
    let t_seq = CompiledTerm {
        id: NodeId(2),
        name: QName::local("seq_owner"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(0), NodeId(1)],
        }),
        properties: alloc::sync::Arc::new(seq_props),
    };
    // NodeId(3): choice selecting branch NodeId(0) dynamically.
    let t_choice = CompiledTerm {
        id: NodeId(3),
        name: QName::local("choice_owner"),
        kind: TermKind::Choice(CompiledChoice {
            branches: vec![NodeId(0)],
        }),
        properties: alloc::sync::Arc::new(choice_props),
    };

    // Lower all 4 terms as a single schema so sequence/choice/element plans are populated together.
    let terms = vec![t_elem, t_empty, t_seq, t_choice];
    let sem = SemanticSchema::lower(&terms);

    // 27 DFDL property keys covering encoding/framing, delimiters, arrays, groups, and choice controls.
    let keys = [
        // DFDL §11–12: encoding, endianness, alignment, skipping, and padding
        // Physical byte order applied to multi-byte binary scalar values (`BigEndian` vs. `LittleEndian`).
        "byteOrder",
        // Character encoding (`EncodingKind`) used when decoding text values, delimiters, and fill chars.
        "encoding",
        // Padding byte resolved from `fillByte` after character/entity decoding.
        "fillByte",
        // Minimum bit or byte alignment boundary enforced prior to element framing.
        "alignment",
        // Unit scaling `alignment` (`AlignmentUnits::Bits` or `AlignmentUnits::Bytes`).
        "alignmentUnits",
        // Fixed bit/byte skip count consumed before the element's initiator/alignment.
        "leadingSkip",
        // Fixed bit/byte skip count skipped after the element's terminator.
        "trailingSkip",
        // DFDL §12.2 / §13.2: delimiters and escape/newline formatting
        // Whitespace-separated list of prefix delimiters or `{ expr }` evaluated on parse/unparse.
        "initiator",
        // Whitespace-separated list of suffix delimiters or `{ expr }` terminating the component.
        "terminator",
        // Whitespace-separated sequence item delimiters or `{ expr }` placed per `separatorPosition`.
        "separator",
        // Line ending sequence written by `%NL;` during unparsing (e.g., `%CR;%LF;`).
        "outputNewLine",
        // Explicit scalar length value or expression scaled by `lengthUnits`.
        "length",
        // DFDL §16–17 / §14–15: occurrence, calculated values, refs, and container controls
        // Occurrence bound selection strategy (`Fixed`, `Implicit`, `Parsed`, `Expression`, `StopValue`).
        "occursCountKind",
        // Fixed count or `{ expr }` specifying array occurrences when `occursCountKind="expression"`.
        "occursCount",
        // Parse-time XPath expression or constant computing non-represented elements (`DFDL §17`).
        "inputValueCalc",
        // Unparse-time XPath expression or constant computing wire value (`DFDL §17`).
        "outputValueCalc",
        // QName reference to an invisible model group parsed/unparsed without infoset emission (`DFDL §14.5`).
        "hiddenGroupRef",
        // QName reference to a named `dfdl:defineEscapeScheme` governing delimited text escaping.
        "escapeSchemeRef",
        // Container ordering rule (`Ordered` vs. `Unordered`) for sequence groups (`DFDL §14`).
        "sequenceKind",
        // Separator placement (`Prefix`, `Infix`, or `Postfix`) relative to sequence members.
        "separatorPosition",
        // Policy controlling when separators are suppressed for empty/absent sequence items.
        "separatorSuppressionPolicy",
        // Requires the first element inside a sequence/choice branch to begin with an initiator.
        "initiatedContent",
        // Choice length mode (`Implicit` vs. `Explicit`, `DFDL §15`).
        "choiceLengthKind",
        // Fixed length of an explicit-length choice container.
        "choiceLength",
        // Runtime expression evaluated by a choice to select a matching `choiceBranchKey`.
        "choiceDispatchKey",
        // Space-separated branch keys matched against parent `choiceDispatchKey`.
        "choiceBranchKey",
        // Synthesizes `xsi:nil="true"` when unparsing omitted nillable defaulted elements.
        "useNilForDefault",
    ];

    // Assert: SIR property value and AST lookup match HIR across all four term kinds and all 27 keys.
    for term in &terms {
        for key in keys {
            // Evaluate HIR `ResolvedProperties::lookup_dfdl_property` for ground-truth string or error.
            let hir_val = term
                .properties
                .lookup_dfdl_property(key)
                .map(alloc::borrow::Cow::into_owned)
                .map_err(|e| alloc::format!("{:?}: {}", e.kind, e.message));
            // Evaluate SIR `SemanticSchema::lookup_dfdl_property` via compacted `PropertyIntrospectionPlan`.
            let sir_val = sem
                .lookup_dfdl_property(term.id, key)
                .map(alloc::borrow::Cow::into_owned)
                .map_err(|e| alloc::format!("{:?}: {}", e.kind, e.message));
            // Exact string/error parity ensures runtime `dfdl:property()` yields zero behavioral drift.
            assert_eq!(
                sir_val, hir_val,
                "inherited/static lookup_dfdl_property mismatch for term={} key={}",
                term.id.0, key
            );
            // Exact AST parity ensures dynamic expressions returned by `dfdl:property()` execute without reparsing.
            assert_eq!(
                sem.lookup_dfdl_property_ast(term.id, key),
                term.properties.lookup_dfdl_property_ast(key),
                "inherited/static lookup_dfdl_property_ast mismatch for term={} key={}",
                term.id.0,
                key
            );
        }
    }
}

/// Verifies `SemanticSchema::unique_format_pool_entries()` counting and `has_term_slot()`
/// slot bounds behavior before and after test eviction (`clear_term_for_test`).
///
/// # Pool Accounting Semantics
///
/// ```text
/// Default String pair ("a", "b")   -> encodings pool = 1, optional pools = 0 => total = 1
/// Distinct Date + Nil + Pad + VP   -> encodings + text + binary + cal + nil + extras > 1
/// ```
///
/// # Scenarios Covered
///
/// - Two default-configured string elements (`a`, `b`) share a single encoding pool entry
///   (`unique_format_pool_entries() == 1`).
/// - `has_term_slot` returns `true` for allocated IDs (`0`, `1`) even after `clear_term_for_test(NodeId(1))`,
///   and `false` for unallocated `NodeId(2)`.
/// - Adding a `Date` element with nil, padding, virtual point, and initiator populates
///   additional pool entries (`unique_format_pool_entries() > 1`).
#[test]
fn sir_unique_format_pool_entries_and_has_term_slot() {
    // Shared baseline properties: default UTF-8, text, implicit length, zero overrides.
    let base_props = ResolvedProperties::default();
    // NodeId(0): scalar required (`[1..1]`), non-nillable String element `"a"`.
    let t0 = simple_elem_term(
        0,
        "a",
        DfdlSimpleType::String,
        1,
        Some(1),
        false,
        base_props.clone(),
    );
    // NodeId(1): scalar required (`[1..1]`), non-nillable String element `"b"` with identical format props.
    let t1 = simple_elem_term(
        1,
        "b",
        DfdlSimpleType::String,
        1,
        Some(1),
        false,
        base_props,
    );
    // Lower both default terms and inspect deduplicated pool entry count + term slot bounds.
    let mut sem_shared = SemanticSchema::lower(&[t0.clone(), t1]);
    let shared_count = sem_shared.unique_format_pool_entries();
    // Both `"a"` and `"b"` use default encoding only, collapsing to 1 unique encoding pool entry.
    assert_eq!(shared_count, 1, "identical default terms should share encoding pool entry only");
    // Allocated slot indices 0 and 1 are within bounds (`0..terms.len()`); index 2 is out of bounds.
    assert!(sem_shared.has_term_slot(NodeId(0)));
    assert!(sem_shared.has_term_slot(NodeId(1)));
    assert!(!sem_shared.has_term_slot(NodeId(2)));

    // Evicting the `Option<SemanticTerm>` slot payload (`terms[1] = None`) must leave `has_term_slot` true
    // because `has_term_slot` validates slot allocation bounds (`id.0 < terms.len()`), not occupancy.
    sem_shared.clear_term_for_test(NodeId(1));
    assert!(
        sem_shared.has_term_slot(NodeId(1)),
        "has_term_slot checks slot bounds even after term eviction"
    );

    // Build properties that populate every optional format/extras pool simultaneously:
    // - `NilPlan`: literal nil `"NIL"` (`NilKind::LiteralValue`)
    // - `TextFormatPlan`: pad char `'_'` (`textStringPadCharacter`)
    // - `BinaryFormatPlan`: virtual decimal scaling factor `2`
    // - `CalendarPlan`: `xs:date` calendar formatting plan
    // - `FramingPlan` / static delimiters: `[` initiator
    let distinct_props = ResolvedProperties {
        nil_kind: crate::schema::types::NilKind::LiteralValue,
        nil_value_prop: Some(DfdlProp::Constant(alloc::string::String::from("NIL"))),
        text_pad_char: alloc::string::String::from("_"),
        binary_decimal_virtual_point: 2,
        initiator_prop: Some(DfdlProp::Constant(alloc::string::String::from("["))),
        ..Default::default()
    };
    // NodeId(1): nillable `xs:date` using the populated non-default format configuration.
    let t2 = simple_elem_term(1, "c", DfdlSimpleType::Date, 1, Some(1), true, distinct_props);
    let sem_distinct = SemanticSchema::lower(&[t0, t2]);
    // Adding distinct pool plans must strictly exceed the 1-entry shared baseline count.
    assert!(
        sem_distinct.unique_format_pool_entries() > shared_count,
        "distinct text, binary, calendar, nil, and framing extras plans must populate SIR pools"
    );
}

/// PR 1 baseline measurement of `size_of` across core HIR and SIR data structures before
/// physical HIR/SIR decoupling and struct consolidation.
///
/// # Why This Matters
///
/// Large schemas expand into hundreds or thousands of `SemanticTerm` nodes. Regressions
/// that bloat `SemanticTerm`, `FramingPlan`, `PhysicalCodecPlan`, `TextFormatPlan`, or
/// `LoweredValidationConstraints` directly increase cache pressure and memory usage
/// across both interpreter and JIT backends. These compile-time size assertions lock in
/// the PR 1–PR 6 memory compaction gains.
///
/// # Size Budget Invariants Enforced
///
/// - `size_of::<CompiledSchema>() < size_of::<SemanticSchema>()` (HIR decoupled from SIR).
/// - `FramingPlan <= 144 B`, `ExtendedFramingPlan <= 160 B`.
/// - `SemanticTerm <= 448 B` (down from 976 B).
/// - `PhysicalCodecPlan <= 64 B` (after `RuntimeValue` unification).
/// - `LoweredValidationConstraints <= 64 B` (down from 528 B).
/// - `TextFormatPlan <= 320 B` (down from 1048 B).
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Schema components lowered into SIR)
#[test]
fn test_pr1_hir_sir_memory_footprint_baseline() {
    extern crate std;
    use core::mem::size_of;

    use super::analysis::TermAnalysis;
    use super::calendar::CalendarPlan;
    use super::choice::ChoicePlan;
    use super::expr_plan::{SuspensionPlan, TermExprPlan};
    use super::format::{
        BinaryFormatPlan, ExtendedFramingPlan, PropertyIntrospectionPlan, TextFormatPlan,
    };
    use super::framing::{CompiledStaticDelimiter, NilPlan};
    use super::lowering::{SchemaCapabilities, SemanticTerm, SemanticTermKind};
    use super::sequence::{FixedBinarySequencePlan, SequencePlan};
    use super::validation::{
        CompiledValidationPlan, LoweredValidationConstraints, StatementPlan,
    };
    use crate::schema::ir::{CompiledSchema, SimpleTypeFacets};

    // Collect HIR structure sizes for diagnostic reporting.
    let hir_sizes: [(&str, usize); 5] = [
        // Top-level compiled HIR schema container.
        ("CompiledSchema", size_of::<CompiledSchema>()),
        // Per-node HIR term wrapper (`NodeId`, `QName`, `TermKind`, `Arc<ResolvedProperties>`).
        ("CompiledTerm", size_of::<CompiledTerm>()),
        // Full resolved property bag before SIR compaction.
        ("ResolvedProperties", size_of::<ResolvedProperties>()),
        // Element / Sequence / Choice / GroupRef discriminant enum.
        ("TermKind", size_of::<TermKind>()),
        // XSD facets and repValue mappings.
        ("SimpleTypeFacets", size_of::<SimpleTypeFacets>()),
    ];

    // Collect SIR structure sizes for diagnostic reporting.
    let sir_sizes: [(&str, usize); 23] = [
        // Top-level lowered SIR schema and interned pools.
        ("SemanticSchema", size_of::<SemanticSchema>()),
        // Compacted per-node SIR descriptor (budget <= 448 B).
        ("SemanticTerm", size_of::<SemanticTerm>()),
        // Lowered term variant (`SimpleElement`, `ComplexElement`, `Sequence`, `Choice`, `GroupRef`).
        ("SemanticTermKind", size_of::<SemanticTermKind>()),
        // Bit-normalized framing and pool handles (budget <= 144 B).
        ("FramingPlan", size_of::<FramingPlan>()),
        // Infrequent prefix-length, bidi, and newline framing metadata (budget <= 160 B).
        ("ExtendedFramingPlan", size_of::<ExtendedFramingPlan>()),
        // Interned introspection metadata supporting `dfdl:property()`.
        (
            "PropertyIntrospectionPlan",
            size_of::<PropertyIntrospectionPlan>(),
        ),
        // Pre-tokenized and unparse-cached static delimiter entry.
        (
            "CompiledStaticDelimiter",
            size_of::<CompiledStaticDelimiter>(),
        ),
        // 1-byte capability summary bitflags for backend dispatch.
        ("SchemaCapabilities", size_of::<SchemaCapabilities>()),
        // Physical simple-type codec plan using `RuntimeValue<T>` (budget <= 64 B).
        ("PhysicalCodecPlan", size_of::<PhysicalCodecPlan>()),
        // Pre-resolved expression handles and OVC dependency metadata.
        ("TermExprPlan", size_of::<TermExprPlan>()),
        // Transitive unparser suspension trigger metadata.
        ("SuspensionPlan", size_of::<SuspensionPlan>()),
        // Asserts, discriminators, and variable statement descriptors.
        ("StatementPlan", size_of::<StatementPlan>()),
        // Static bit-length bounds, presence, and side-effect flags.
        ("TermAnalysis", size_of::<TermAnalysis>()),
        // Validation plan flags and optional compacted facet box.
        ("CompiledValidationPlan", size_of::<CompiledValidationPlan>()),
        // Deduplicated XSD facet & repValue box (budget <= 64 B).
        (
            "LoweredValidationConstraints",
            size_of::<LoweredValidationConstraints>(),
        ),
        // Ordered/unordered sequence plan, separator slots, and optional fixed-binary plan.
        ("SequencePlan", size_of::<SequencePlan>()),
        // Fused fixed-width binary sequence fast-path plan.
        (
            "FixedBinarySequencePlan",
            size_of::<FixedBinarySequencePlan>(),
        ),
        // Choice parse dispatch table and unparse branch lookup.
        ("ChoicePlan", size_of::<ChoicePlan>()),
        // Array bounds, stop-value, and default-synthesis plan.
        ("OccurrencePlan", size_of::<OccurrencePlan>()),
        // Interned text number/pad/trim/boolean formatting pool entry (budget <= 320 B).
        ("TextFormatPlan", size_of::<TextFormatPlan>()),
        // Interned binary number formatting pool entry.
        ("BinaryFormatPlan", size_of::<BinaryFormatPlan>()),
        // Interned calendar pattern and BCD layout pool entry.
        ("CalendarPlan", size_of::<CalendarPlan>()),
        // Interned nillable element policy and nil-value pool entry.
        ("NilPlan", size_of::<NilPlan>()),
    ];

    // Log size telemetry for HIR types and assert none collapse to zero-sized types (ZSTs).
    std::eprintln!("=== PR 1-PR 6 HIR/SIR size_of baseline (bytes) ===");
    for (name, sz) in hir_sizes {
        assert!(sz > 0, "HIR type {} must have non-zero size", name);
        std::eprintln!("  HIR {:<30} {:>5} B", name, sz);
    }
    // Log size telemetry for all 23 core SIR types and assert non-zero byte footprint.
    for (name, sz) in sir_sizes {
        assert!(sz > 0, "SIR type {} must have non-zero size", name);
        std::eprintln!("  SIR {:<30} {:>5} B", name, sz);
    }

    // Minimal 1-term schema baseline: default properties occupy only a single deduplicated pool slot.
    // Confirms optional pools remain unallocated when a schema uses solely DFDL defaults.
    let t0 = simple_elem_term(
        0,
        "a",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties::default(),
    );
    let sem_min = SemanticSchema::lower(&[t0]);
    // Confirm minimal schema uses strictly 1 encoding pool entry and skips optional pools.
    assert_eq!(sem_min.unique_format_pool_entries(), 1);
    // Guard PR 2 decoupling: HIR `CompiledSchema` must stay strictly smaller than lowered SIR `SemanticSchema`.
    // Prevents HIR from accidentally re-accumulating lowered analysis/plan caches.
    assert!(
        size_of::<CompiledSchema>() < size_of::<SemanticSchema>(),
        "CompiledSchema HIR ({} B) must remain smaller than SemanticSchema SIR ({} B) after decoupling",
        size_of::<CompiledSchema>(),
        size_of::<SemanticSchema>()
    );
    // Guard PR 3 framing compaction: `FramingPlan` must stay <= 144 bytes (cold metadata split into pool).
    // Keeps hot per-term framing layout inside three 64-byte cache lines.
    assert!(
        size_of::<FramingPlan>() <= 144,
        "FramingPlan ({} B) must stay <= 144 B after PR 3",
        size_of::<FramingPlan>()
    );
    // Guard PR 4 term compaction: `SemanticTerm` must stay <= 448 bytes (down from original 976 bytes).
    // Bounds per-node memory growth across multi-thousand-element DFDL schemas.
    assert!(
        size_of::<SemanticTerm>() <= 448,
        "SemanticTerm ({} B) must stay <= 448 B (down from 976 B) after PR 4",
        size_of::<SemanticTerm>()
    );
    // Guard PR 4 `RuntimeValue<T>` codec unification: `PhysicalCodecPlan` must stay <= 64 bytes.
    // Ensures every codec variant fits within a single cache line alongside tag discriminant.
    assert!(
        size_of::<PhysicalCodecPlan>() <= 64,
        "PhysicalCodecPlan ({} B) must stay <= 64 B after PR 4 RuntimeValue unification",
        size_of::<PhysicalCodecPlan>()
    );
    // Guard PR 5 constraint compaction: `LoweredValidationConstraints` must stay <= 64 bytes (down from 528 B).
    // Boxed facet slices allow inline constraints to fit in 64 bytes without inline `Vec` headers.
    assert!(
        size_of::<LoweredValidationConstraints>() <= 64,
        "LoweredValidationConstraints ({} B) must stay <= 64 B (down from 528 B) after PR 5 deduplication",
        size_of::<LoweredValidationConstraints>()
    );
    // Guard PR 5 text-format pool compaction: `TextFormatPlan` must stay <= 320 bytes (down from 1048 B).
    // Prevents text numeric formatting bloat when pooled across large schemas.
    assert!(
        size_of::<TextFormatPlan>() <= 320,
        "TextFormatPlan ({} B) must stay <= 320 B (down from 1048 B) after PR 5 compaction",
        size_of::<TextFormatPlan>()
    );
    // Guard PR 3 extended framing split: `ExtendedFramingPlan` must stay <= 160 bytes.
    // Caps cold bidi/prefix-length/escape metadata structure footprint.
    assert!(
        size_of::<ExtendedFramingPlan>() <= 160,
        "ExtendedFramingPlan ({} B) must stay <= 160 B after PR 3",
        size_of::<ExtendedFramingPlan>()
    );
}

/// Verifies PR 5 compaction of `LoweredValidationConstraints` (enumerations, inclusive/exclusive
/// numeric bounds, `rep_values`, `rep_values_numeric`) and `TextFormatPlan` (`text_number_pattern`,
/// `compiled_number_pattern`, `text_standard_zero_rep`).
///
/// # Why This Matters
///
/// Inline `SimpleTypeFacets` and `TextNumberExtras` inflate every `SemanticTerm` even when a
/// schema uses no numeric facets or ICU number patterns. Moving them into boxed/interned SIR
/// plans shrinks `SemanticTerm` while preserving every facet bound, `repValue` pair, and
/// precompiled ICU pattern losslessly.
///
/// # Compaction Design Verified
///
/// ```text
/// HIR SimpleTypeFacets + TextNumberExtras (inline large Vecs/Options)
///   └──> PR 5 SIR Lowering:
///          ├── LoweredValidationConstraints <= 64 B (boxed compact slices/Option<Box<str>>)
///          └── TextFormatPlan               <= 320 B (interned in SemanticSchema format pool)
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text number patterns & `textStandardZeroRep`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple type value-space facets)
#[test]
fn test_pr5_validation_and_text_format_compaction() {
    // Arrange: populate every compacted facet vector/bound and text number pattern field.
    let mut props = ResolvedProperties::default();
    // Discrete allowed XML lexical value enumeration (`xs:enumeration`).
    props.facets.enumeration.push(alloc::string::String::from("A"));
    // Closed inclusive lexical numeric bounds `[1, 9]`.
    props.facets.min_inclusive = Some(alloc::string::String::from("1"));
    props.facets.max_inclusive = Some(alloc::string::String::from("9"));
    // Open exclusive lexical numeric bounds `(0, 10)`.
    props.facets.min_exclusive = Some(alloc::string::String::from("0"));
    props.facets.max_exclusive = Some(alloc::string::String::from("10"));
    // String repValues bidirectional mapping: logical enum `"A"` <-> physical representation `"65"`.
    props
        .facets
        .rep_values
        .push((alloc::string::String::from("A"), alloc::string::String::from("65")));
    // Numeric repValues mapping: integer code `65` <-> logical enum `"A"`.
    props.facets.rep_values_numeric.push((65, alloc::string::String::from("A")));
    // Populate out-of-line text number extras: ICU pattern, lenient compiled AST, zero literal.
    props.text_number_extras_mut().text_number_pattern = Some(alloc::string::String::from("#,##0"));
    props.text_number_extras_mut().compiled_number_pattern =
        Some(crate::schema::ir::CompiledNumberPattern::parse_lenient("#,##0"));
    props.text_number_extras_mut().text_standard_zero_rep = Some(alloc::string::String::from("ZERO"));

    // Act: lower single element `"c"` and retrieve lowered validation and text-format plans.
    let elem = simple_elem_term(0, "c", DfdlSimpleType::String, 1, Some(1), false, props);
    let sem = SemanticSchema::lower(&[elem]);
    let term = sem.semantic_term(NodeId(0)).unwrap();

    // Assert: compacted `LoweredValidationConstraints` thin accessors preserve every facet losslessly.
    let v = term.validation().unwrap();
    let c = v.constraints.as_deref().unwrap();
    // Discrete allowed values match `"A"`.
    assert_eq!(c.enumeration(), &["A"]);
    // Closed and open range bounds match `"1"`, `"9"`, `"0"`, `"10"`.
    assert_eq!(c.min_inclusive(), Some("1"));
    assert_eq!(c.max_inclusive(), Some("9"));
    assert_eq!(c.min_exclusive(), Some("0"));
    assert_eq!(c.max_exclusive(), Some("10"));
    // String and numeric `repValue` lookup slices match input pairs.
    assert_eq!(c.rep_values(), &[(alloc::string::String::from("A"), alloc::string::String::from("65"))]);
    assert_eq!(c.rep_values_numeric(), &[(65, alloc::string::String::from("A"))]);

    // Assert: `TextFormatPlan` preserves ICU pattern string, precompiled pattern AST, and `"ZERO"` rep.
    let tf = sem.term_text_format(NodeId(0)).unwrap();
    assert_eq!(tf.text_number_pattern.as_deref(), Some("#,##0"));
    assert!(tf.compiled_number_pattern.as_deref().is_some());
    assert_eq!(tf.text_standard_zero_rep.as_deref(), Some("ZERO"));
}

/// Architectural guardrail test enforcing strict decoupling between HIR (`schema::ir`)
/// and SIR (`schema::semantic`) across runtime engines and IR definitions.
///
/// # Why This Matters
///
/// Keeping `src/kernel/` and `src/expr/eval/` free of `schema::ir::` imports guarantees
/// that the parser, unparser, and XPath evaluator execute purely against compacted SIR
/// without pulling HIR property bags back into the hot execution path. Conversely, keeping
/// `schema::ir::schema` free of `schema::semantic` preserves a clean one-way lowering DAG.
///
/// # Invariants Enforced
///
/// 1. Zero non-test references to `schema::ir::` inside `src/kernel/` or `src/expr/eval/`.
/// 2. Zero non-test references to `schema::semantic` inside `src/schema/ir/schema.rs`.
/// 3. Zero `DfdlProp<T>` fields inside `pub enum PhysicalCodecPlan` in
///    `src/schema/semantic/codec.rs` (all dynamic fields must use `RuntimeValue<T>`).
#[test]
fn test_pr6_hir_sir_architectural_boundaries() {
    extern crate std;
    use std::fs;
    use std::path::{Path, PathBuf};

    /// Recursively collects non-test `.rs` source files under `dir` into `out`.
    ///
    /// # Arguments
    ///
    /// - `dir`: Directory root to traverse.
    /// - `out`: Accumulator vector receiving discovered Rust file paths.
    fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
        // Ignore missing directories cleanly so partial workspace layouts do not fail traversal.
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if path.is_dir() {
                // Skip dedicated `tests/` subdirectories (integration/unit-test only modules).
                if name != "tests" {
                    collect_rs_files(&path, out);
                }
            } else if name.ends_with(".rs") && name != "tests.rs" {
                // Collect every production `.rs` module except sibling `tests.rs` submodules.
                out.push(path);
            }
        }
    }

    /// Scans `src` for occurrences of `needle` outside `#[cfg(test)]` blocks and comments.
    ///
    /// # Arguments
    ///
    /// - `src`: Full Rust source text to inspect.
    /// - `needle`: Substring token forbidden in non-test production code.
    ///
    /// # Returns
    ///
    /// A list of `(1-based line number, trimmed source line)` violations.
    fn find_non_test_pattern(src: &str, needle: &str) -> Vec<(usize, String)> {
        let mut violations = Vec::new();
        // Set upon encountering `#[cfg(test)]` until the target braced block or `;` item starts.
        let mut pending_cfg_test = false;
        // Records brace depth at the start of an active `#[cfg(test)] { ... }` block.
        let mut cfg_test_brace_depth: Option<i32> = None;
        // Running curly-brace nesting depth across scanned lines.
        let mut brace_depth: i32 = 0;

        for (idx, raw_line) in src.lines().enumerate() {
            let trimmed = raw_line.trim();
            // Strip trailing line comments so commented references do not trigger false positives.
            let code_part = trimmed.split("//").next().unwrap_or("").trim();
            // Arm test-scope tracker when entering an outer `#[cfg(test)]` attribute.
            if code_part.contains("#[cfg(test)]") && cfg_test_brace_depth.is_none() {
                pending_cfg_test = true;
            }

            // Count braces on the non-comment portion only to avoid drift from braces in comments.
            let open_braces = code_part.matches('{').count() as i32;
            let close_braces = code_part.matches('}').count() as i32;

            // Track entry into a braced `#[cfg(test)]` module or single-statement `use`.
            if pending_cfg_test && !code_part.contains("#[cfg(") {
                if open_braces > 0 {
                    // Braced test module begins here; exit when `brace_depth <= entry_depth`.
                    cfg_test_brace_depth = Some(brace_depth);
                    pending_cfg_test = false;
                } else if code_part.ends_with(';') {
                    // Single non-braced item (e.g. `#[cfg(test)] use ...;`) ends on this line.
                    pending_cfg_test = false;
                    brace_depth += open_braces - close_braces;
                    continue;
                }
            }

            // Record matches outside any active `#[cfg(test)]` scope.
            let in_cfg_test = pending_cfg_test || cfg_test_brace_depth.is_some();
            if !in_cfg_test && code_part.contains(needle) {
                violations.push((idx + 1, String::from(trimmed)));
            }

            // Update brace nesting depth and clear `cfg_test_brace_depth` when the block closes.
            brace_depth += open_braces - close_braces;
            if let Some(entry_depth) = cfg_test_brace_depth {
                if brace_depth <= entry_depth {
                    cfg_test_brace_depth = None;
                }
            }
        }
        violations
    }

    // Anchor relative crate paths to `CARGO_MANIFEST_DIR` (`crates/dfdl-core`).
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));

    // 1. Zero non-test `schema::ir::` in `src/kernel/` (parser/unparser) and `src/expr/eval/`.
    let mut runtime_files = Vec::new();
    collect_rs_files(&manifest_dir.join("src/kernel"), &mut runtime_files);
    collect_rs_files(&manifest_dir.join("src/expr/eval"), &mut runtime_files);
    // Sanity check that file discovery actually walked non-empty engine directories.
    assert!(
        !runtime_files.is_empty(),
        "must discover runtime files under src/kernel and src/expr/eval"
    );
    // Accumulate every offending `file:line` occurrence across all runtime source files.
    let mut ir_violations = Vec::new();
    for path in &runtime_files {
        let content = fs::read_to_string(path).unwrap();
        for (line_no, snippet) in find_non_test_pattern(&content, "schema::ir::") {
            ir_violations.push(alloc::format!("{}:{}: {}", path.display(), line_no, snippet));
        }
    }
    // Fail loudly with exact file:line diagnostics if any engine re-introduces HIR imports.
    assert!(
        ir_violations.is_empty(),
        "Found forbidden non-test `schema::ir::` references in runtime engines:\n{}",
        ir_violations.join("\n")
    );

    // 2. Zero `schema::semantic` coupling inside HIR `src/schema/ir/schema.rs` (one-way DAG: HIR -> SIR only).
    let hir_schema_src = fs::read_to_string(manifest_dir.join("src/schema/ir/schema.rs")).unwrap();
    let hir_sem_violations = find_non_test_pattern(&hir_schema_src, "schema::semantic");
    assert!(
        hir_sem_violations.is_empty(),
        "HIR src/schema/ir/schema.rs must not reference schema::semantic: {:?}",
        hir_sem_violations
    );

    // 3. Zero `DfdlProp<` fields in `PhysicalCodecPlan` in `src/schema/semantic/codec.rs`:
    //    all dynamic codec fields must hold prebound `RuntimeValue<T>` indices instead.
    let codec_src = fs::read_to_string(manifest_dir.join("src/schema/semantic/codec.rs")).unwrap();
    // Slice out strictly the `pub enum PhysicalCodecPlan { ... }` declaration body.
    let enum_start = codec_src
        .find("pub enum PhysicalCodecPlan {")
        .expect("PhysicalCodecPlan enum must exist");
    let enum_tail = &codec_src[enum_start..];
    let enum_end = enum_tail
        .find("\n}\n")
        .expect("PhysicalCodecPlan enum closing brace must exist");
    let codec_enum_block = &enum_tail[..enum_end];
    // Fail if any variant regresses to embedding raw `DfdlProp<T>` directly.
    assert!(
        !codec_enum_block.contains("DfdlProp<"),
        "PhysicalCodecPlan must use RuntimeValue<T>, not DfdlProp<T>"
    );
}

/// Verifies `RuntimeValue<T>` static/dynamic handle semantics, dynamic `byteOrder`
/// binding across `TermExprPlan` and `PhysicalCodecPlan`, and 1-byte `StatementFlags`
/// compaction.
///
/// # Why This Matters
///
/// Unifying static enum values and dynamic `ExprId` handles into `RuntimeValue<T>` lets
/// `PhysicalCodecPlan` remain compact (`<= 64 B`) and HIR-free while supporting runtime
/// property evaluation. Likewise, compacting `StatementFlags` to 1 byte allows statement-free
/// terms to omit `StatementPlan` pool entries (`statement_plan_id = None`).
///
/// # Scenarios Covered
///
/// 1. `RuntimeValue::Static` vs. `RuntimeValue::Dynamic`, `static_copied()`, and `bind_expr_id()`.
/// 2. Dynamic `byteOrder` expression `{ 'littleEndian' }` populates `ep.byte_order_expr`,
///    matches `ExprOrigin::DynamicProperty("byteOrder")`, clears `codec.static_byte_order()`,
///    and binds `BinaryStandardInt::byte_order` to `RuntimeValue::Dynamic(ep.byte_order_expr)`.
/// 3. `size_of::<StatementFlags>() == 1` and terms without statements leave `statement_plan_id = None`
///    while `statement_plan()` still returns a default view.
///
/// # Normative References
///
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Statement flags)
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Dynamic `byteOrder`)
#[test]
fn test_pr4_runtime_value_and_statement_flags() {
    use super::expr_plan::{ExprId, ExprOrigin, RuntimeValue};
    use super::lowering::SemanticTermKind;
    use super::validation::StatementFlags;
    use crate::io::traits::ByteOrder;
    use crate::schema::ir::DfdlPropExpr;

    // 1. Verify `RuntimeValue::<T>::Static` vs. `Dynamic` predicates and mutators.
    // Static variant reports `is_static() == true`, returns its copied value, and has no `ExprId`.
    let rv_const = RuntimeValue::Static(ByteOrder::BigEndian);
    assert!(rv_const.is_static());
    assert_eq!(rv_const.static_copied(), Some(ByteOrder::BigEndian));
    assert_eq!(rv_const.expr_id(), None);

    // Dynamic variant starts unbound (`None`), reports `is_dynamic() == true`, and transitions upon `bind_expr_id`.
    let dyn_ast = crate::expr::parse_expr("'littleEndian'").unwrap();
    let mut rv_dyn: RuntimeValue<ByteOrder> = RuntimeValue::Dynamic(None);
    assert!(!rv_dyn.is_static());
    assert!(rv_dyn.is_dynamic());
    assert_eq!(rv_dyn.static_copied(), None);
    // Bind synthetic `ExprId(7)` and verify accessor returns the bound handle.
    rv_dyn.bind_expr_id(Some(ExprId(7)));
    assert_eq!(rv_dyn.expr_id(), Some(ExprId(7)));

    // 2. Dynamic `byteOrder` on `SimpleElement` populates both `TermExprPlan.byte_order_expr`
    //    and `PhysicalCodecPlan::BinaryStandardInt::byte_order` as `RuntimeValue::Dynamic(Some(eid))`.
    let props = ResolvedProperties {
        representation: Representation::Binary,
        // Explicit 2-byte (16-bit) unsigned integer so endianness actively governs byte decoding.
        length_kind: LengthKind::Explicit,
        length_prop: Some(DfdlProp::Constant(2)),
        byte_order_prop: DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            raw: alloc::string::String::from("{ 'littleEndian' }"),
            ast: dyn_ast,
        })),
        ..Default::default()
    };
    let elem = simple_elem_term(0, "x", DfdlSimpleType::UnsignedShort, 1, Some(1), false, props);
    let sem = SemanticSchema::lower(&[elem]);
    let ep = sem.expr_plan(NodeId(0)).unwrap();
    // Lowering must allocate a non-None `ExprId` for `byte_order_expr` and register its origin.
    assert!(ep.byte_order_expr.is_some());
    assert_eq!(
        ep.direct_expr_id(ExprOrigin::DynamicProperty("byteOrder")),
        Some(ep.byte_order_expr)
    );
    // Inspect lowered codec plan to verify bound `ExprId` matches `TermExprPlan.byte_order_expr`.
    match &sem.semantic_term(NodeId(0)).unwrap().kind {
        SemanticTermKind::SimpleElement { codec, .. } => {
            // Static byte-order helper must return `None` when controlled by a runtime expression.
            assert_eq!(
                codec.static_byte_order(),
                None,
                "dynamic byteOrder must not report a static ByteOrder"
            );
            // Physical codec plan must hold `RuntimeValue::Dynamic(Some(eid))` matching `TermExprPlan`.
            if let PhysicalCodecPlan::BinaryStandardInt { byte_order, .. } = codec {
                assert_eq!(*byte_order, RuntimeValue::Dynamic(ep.byte_order_expr));
            } else {
                panic!("expected BinaryStandardInt codec");
            }
        }
        other => panic!("unexpected term kind: {:?}", other),
    }

    // 3. `StatementFlags` stays compacted to 1 byte (bitflags), and terms without statements leave
    //    `statement_plan_id = None` (empty pool allocation) while returning a synthesized empty view.
    // Confirms compact bitflag layout avoids wasting an entire `StatementPlan` slot on plain elements.
    assert_eq!(core::mem::size_of::<StatementFlags>(), 1);
    let plain = simple_elem_term(
        0,
        "p",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties::default(),
    );
    let plain_sem = SemanticSchema::lower(&[plain]);
    let plain_term = plain_sem.semantic_term(NodeId(0)).unwrap();
    // No asserts, discriminators, or variable actions => zero flags, `None` pool ID, fallback `Some` plan.
    assert!(!plain_term.stmt_flags.has_any());
    assert_eq!(plain_term.statement_plan_id, None);
    assert!(plain_sem.statement_plan(NodeId(0)).is_some());
}

/// Verifies `CompiledStaticDelimiter::compile` precomputed flags and unparse text caches
/// across DFDL character entities and whitespace/empty alternatives.
///
/// # Scenarios Covered
///
/// - `"%ES; %ES;"`: `is_empty`, `can_match_empty`, `!is_whitespace_only`, `unparse_decoded_text = Some("")`.
/// - `"   "`: `is_empty`, `is_whitespace_only`, `!can_match_empty`, `unparse_decoded_text = Some("")`.
/// - `"a %WSP*;"`: `!is_empty`, `can_match_empty`, `unparse_first_alt = "a"`, `unparse_decoded_text = Some("a")`.
/// - `"%NL; ,"`: sets `unparse_has_nl = true` and `unparse_decoded_text = None` (requires runtime NL resolution).
/// - `"%#r0A;"`: sets `unparse_has_raw_byte = true` and `unparse_decoded_text = None`.
/// - `"%HT;"`: decodes cleanly at compile time to `Some("\t")`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL entities `%ES;`, `%WSP*;`, `%NL;`, `%HT;`, `%#rXX;`)
#[test]
fn test_pr3_compiled_static_delimiter_flags() {
    use super::framing::CompiledStaticDelimiter;

    // Empty-string entity alternatives: two `%ES;` entries both match 0 bytes (`can_match_empty`),
    // are considered empty overall (`is_empty`), and decode statically to empty string `""`.
    let es = CompiledStaticDelimiter::compile("%ES; %ES;");
    // Overall empty delimiter (`is_empty`) containing empty-matching `%ES;` token (`can_match_empty`).
    assert!(es.is_empty);
    assert!(es.can_match_empty);
    // Uses explicit `%ES;` entities rather than raw whitespace, so `is_whitespace_only` is false.
    assert!(!es.is_whitespace_only);
    assert_eq!(es.unparse_decoded_text.as_deref(), Some(""));

    // Whitespace-only delimiter `"   "`: DFDL trims whitespace-only delimiter specs to empty
    // (`is_whitespace_only`), so it cannot match the `%ES;` empty-string class directly.
    let wsp = CompiledStaticDelimiter::compile("   ");
    assert!(wsp.is_empty);
    assert!(wsp.is_whitespace_only);
    // Whitespace-only literal does not declare `%ES;`, so `can_match_empty` stays `false`.
    assert!(!wsp.can_match_empty);
    assert_eq!(wsp.unparse_decoded_text.as_deref(), Some(""));

    // Mixed literal + `%WSP*;` delimiter: overall non-empty, second alternative can match 0 chars,
    // and DFDL unparse selects the first delimiter list alternative (`"a"`), decoding statically to `"a"`.
    let mixed_wsp = CompiledStaticDelimiter::compile("a %WSP*;");
    assert!(!mixed_wsp.is_empty);
    // Presence of `%WSP*;` in alternative list allows matching empty width during parsing.
    assert!(mixed_wsp.can_match_empty);
    // Unparser emits the first alternative (`"a"`) and caches decoded text statically.
    assert_eq!(mixed_wsp.unparse_first_alt.as_ref(), "a");
    assert_eq!(mixed_wsp.unparse_decoded_text.as_deref(), Some("a"));

    // `%NL;` depends on runtime `dfdl:outputNewLine` policy (LF/CRLF/NEL/LS), so `unparse_has_nl` is true
    // and the compile-time decoded string cache stays `None`.
    let nl = CompiledStaticDelimiter::compile("%NL; ,");
    assert!(nl.unparse_has_nl);
    assert!(!nl.unparse_has_raw_byte);
    // Runtime newline resolution required -> static decoded string unavailable (`None`).
    assert!(nl.unparse_decoded_text.is_none());

    // Raw byte entity `%#r0A;` emits raw byte `0x0A` directly bypassing character encoding,
    // so `unparse_has_raw_byte` is true and decoded text cache stays `None`.
    let raw_byte = CompiledStaticDelimiter::compile("%#r0A;");
    assert!(!raw_byte.unparse_has_nl);
    assert!(raw_byte.unparse_has_raw_byte);
    // Raw byte stream emission cannot be represented as pre-encoded character text (`None`).
    assert!(raw_byte.unparse_decoded_text.is_none());

    // Horizontal tab entity `%HT;` is encoding-independent Unicode U+0009, decoding statically to `"\t"`.
    let tab = CompiledStaticDelimiter::compile("%HT;");
    assert!(!tab.unparse_has_nl);
    assert!(!tab.unparse_has_raw_byte);
    assert_eq!(tab.unparse_decoded_text.as_deref(), Some("\t"));
}

/// Verifies `SchemaCapabilities` summary bitflags (`has_hidden_groups`,
/// `has_length_fn_exprs`, `has_dynamic_bo_enc_or_unsignaled_utf`) and compile-time
/// precomputation of unmappable `fillByte` characters (`fill_byte_unmappable`).
///
/// # Why This Matters
///
/// Runtime engines consult `SchemaCapabilities` to skip expensive tracking machinery
/// (hidden-group infoset filtering, bit-length start recording, and dynamic encoding
/// stacks) when a schema doesn't use them. Precomputing `fill_byte_unmappable` avoids
/// per-element character encoding validation overhead when `fillByte` is unrepresentable
/// in the element's encoding.
///
/// # Scenarios Covered
///
/// 1. Minimal static schema sets all 3 `SchemaCapabilities` flags to `false`.
/// 2. `is_hidden = true` sets `has_hidden_groups() == true`.
/// 3. `dfdl:valueLength` in `inputValueCalc` sets `has_length_fn_exprs() == true`.
/// 4. Dynamic `encoding` expression sets `has_dynamic_bo_enc_or_unsignaled_utf() == true`.
/// 5. Non-ASCII `fillByte = "é"` under `EncodingKind::Ascii` precomputes
///    `FramingPlan::fill_byte_unmappable == Some('é')`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`fillByte` encoding validation)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden groups)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength`)
#[test]
fn test_pr3_schema_capabilities_and_fill_byte_validation() {
    // 1. Minimal static schema sets all 3 `SchemaCapabilities` bitflags to `false`.
    // Baseline verification ensures runtime engines can skip optional tracking stacks when unnecessary.
    let plain_elem = simple_elem_term(
        0,
        "plain",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties::default(),
    );
    let plain_sem = SemanticSchema::lower(&[plain_elem]);
    // Static int needs no hidden-group tracking, length-function tracking, or dynamic encoding context.
    assert!(!plain_sem.capabilities().has_hidden_groups());
    assert!(!plain_sem.capabilities().has_length_fn_exprs());
    assert!(!plain_sem.capabilities().has_dynamic_bo_enc_or_unsignaled_utf());

    // 2. Hidden element sets `HAS_HIDDEN_GROUPS` so Infoset emission can prune hidden subtrees.
    let hidden_props = ResolvedProperties {
        is_hidden: true,
        ..Default::default()
    };
    let hidden_elem =
        simple_elem_term(0, "hid", DfdlSimpleType::String, 1, Some(1), false, hidden_props);
    assert!(SemanticSchema::lower(&[hidden_elem]).capabilities().has_hidden_groups());

    // 3. `dfdl:valueLength` in `inputValueCalc` sets `HAS_LENGTH_FN_EXPRS`, enabling bit-length accounting.
    // Parser must record content/value start bit bounds only when length functions are present.
    let len_ast = crate::expr::parse_expr("dfdl:valueLength(../body, 'bytes')").unwrap();
    let len_props = ResolvedProperties {
        input_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
            crate::schema::ir::DfdlPropExpr {
                raw: alloc::string::String::from("{ dfdl:valueLength(../body, 'bytes') }"),
                ast: len_ast,
            },
        ))),
        ..Default::default()
    };
    let len_elem =
        simple_elem_term(0, "len", DfdlSimpleType::Int, 1, Some(1), false, len_props);
    assert!(SemanticSchema::lower(&[len_elem]).capabilities().has_length_fn_exprs());

    // 4. Dynamic `encoding` expression sets `HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF` to retain encoding stack state.
    // Enables dynamic character-encoding transitions while parsing/unparsing child subtrees.
    let dyn_enc_ast = crate::expr::parse_expr("'UTF-8'").unwrap();
    let dyn_props = ResolvedProperties {
        encoding_prop: DfdlProp::Expression(alloc::boxed::Box::new(
            crate::schema::ir::DfdlPropExpr {
                raw: alloc::string::String::from("{ 'UTF-8' }"),
                ast: dyn_enc_ast,
            },
        )),
        ..Default::default()
    };
    let dyn_elem =
        simple_elem_term(0, "dyn", DfdlSimpleType::String, 1, Some(1), false, dyn_props);
    assert!(
        SemanticSchema::lower(&[dyn_elem])
            .capabilities()
            .has_dynamic_bo_enc_or_unsignaled_utf()
    );

    // 5. Non-ASCII `fillByte` character `'é'` under 7-bit `Ascii` fails compile-time encoding check,
    //    recording `fill_byte_unmappable = Some('é')` on `FramingPlan` without runtime allocation.
    // Allows diagnostics/errors to report unmappable `fillByte` statically from SIR alone.
    let mut bad_fb = ResolvedProperties {
        encoding: EncodingKind::Ascii,
        fill_byte: b'?',
        fill_byte_defined: true,
        ..Default::default()
    };
    bad_fb.ext_mut().fill_byte_raw = Some(alloc::string::String::from("é"));
    let fp = FramingPlan::from_properties(&bad_fb, false);
    assert_eq!(fp.fill_byte_unmappable, Some('é'));
}

/// Verifies PR 2 independent HIR/SIR lifecycles: `SemanticLowerer::lower_ref` and
/// `SemanticLowerer::lower` (consuming `CompiledSchema`) produce identical `SemanticSchema`
/// values, and `ParserEngine` executes purely on standalone SIR after HIR is dropped.
///
/// # Why This Matters
///
/// Decoupling HIR and SIR lifecycles allows callers to drop `CompiledSchema` (and all
/// `ResolvedProperties` allocations) immediately after lowering while retaining only the
/// compact `SemanticSchema` for parsing and unparsing.
///
/// # Verification Pipeline
///
/// ```text
/// SchemaBuilder -> CompiledSchema (HIR)
///                      |-- lower_ref() ---> SemanticSchema (borrowed ref path)
///                      '-- lower()     ---> SemanticSchema (consuming HIR drop)
///                                               |
///                                               v
///                                    ParserEngine(&sir) on 0x2A -> UnsignedByte(42)
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Implicit binary `xs:unsignedByte`)
#[test]
fn test_pr2_hir_and_sir_independent_lifecycle() {
    use crate::io::bitstream::BitReader;
    use crate::io::source::SliceByteSource;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::parser::ParserEngine;
    use crate::schema::builder::SchemaBuilder;

    // Arrange: build a single implicit-length binary unsigned-byte (`xs:unsignedByte`) HIR schema.
    let mut builder = SchemaBuilder::new();
    let leaf_id = builder
        .add_term_with_props(
            QName::local("x"),
            TermKind::Element(CompiledElement {
                name: QName::local("x"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                // Scalar required element `[1..1]`, non-nillable, no default.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                ..Default::default()
            },
        )
        .unwrap();
    // Designate leaf `"x"` as the document root element.
    builder.set_root(leaf_id);

    // 1. Construct pure HIR independently via `SchemaBuilder::build()`.
    let hir = builder.build().unwrap();
    assert_eq!(hir.root_element_id(), leaf_id);
    assert_eq!(hir.terms().len(), 1);

    // 2. Lower via both borrowing (`lower_ref`) and ownership consumption (`lower`); HIR is dropped here.
    let sir_from_ref = super::lowering::SemanticLowerer::lower_ref(&hir).unwrap();
    let sir_from_owned = super::lowering::SemanticLowerer::lower(hir).unwrap();
    // Both lowering entry points must produce structurally identical SIR.
    assert_eq!(sir_from_ref, sir_from_owned);

    // 3. Execute `ParserEngine` purely against standalone SIR after HIR was consumed/dropped.
    //    Input byte `0x2A` (42) under MSB-first / big-endian must decode to `UnsignedByte(42)`.
    let mut reader = BitReader::new(
        SliceByteSource::new(&[0x2A]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&sir_from_owned, &mut reader);
    let doc = parser.parse_document().unwrap();
    let root = doc.root.unwrap();
    assert_eq!(root.name.local_name, "x");
    assert_eq!(
        root.state,
        crate::infoset::ElementState::Value(DfdlValue::UnsignedByte(42))
    );
}

/// Verifies AUD-17-01 single-authority constant `length` enforcement: `length_prop: Constant(7)`
/// alone is honored cleanly, whereas contradictory `length: Some(10)` vs. `length_prop: Constant(9)`
/// is rejected with `DFDLErrorKind::InternalInvariant` by both `SchemaBuilder` and `SemanticSchema`.
///
/// # Why This Matters
///
/// `ResolvedProperties` stores both a pre-resolved scalar `length: Option<usize>` and a
/// general `length_prop: Option<DfdlProp<usize>>`. Allowing contradictory constant values
/// between the two would silently diverge `FramingPlan::explicit_length` from
/// `dfdl:property('length')`. Enforcing single-authority consistency at both `SchemaBuilder`
/// and `SemanticSchema::try_lower_with_context` closes that soundness gap.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:length` property)
#[test]
fn test_aud_17_01_constant_length_single_authority() {
    use crate::error::DFDLErrorKind;
    use crate::schema::builder::SchemaBuilder;

    // 1. Standalone HIR term setting only `length_prop: Constant(7)` (with `length: None`)
    //    must lower cleanly to `explicit_length: Some(7)` and return `"7"` via `dfdl:property`.
    // Setting `length: None` ensures SIR computes `explicit_length` exclusively from `length_prop`.
    let props_only_prop = ResolvedProperties {
        length_kind: LengthKind::Explicit,
        // Scalar cache omitted (`None`); `length_prop` acts as the single source of truth.
        length: None,
        length_prop: Some(DfdlProp::Constant(7)),
        ..Default::default()
    };
    // Lower scalar explicit-length string using only `length_prop`.
    let term_only_prop = simple_elem_term(
        0,
        "len_prop_only",
        DfdlSimpleType::String,
        1,
        Some(1),
        false,
        props_only_prop,
    );
    // Lower directly and confirm both `FramingPlan` and `lookup_dfdl_property` derive `7`.
    // Both execution framing and property introspection must agree on `7`.
    let sem = SemanticSchema::lower(&[term_only_prop]);
    let sterm = sem.semantic_term(NodeId(0)).unwrap();
    assert_eq!(sterm.framing.explicit_length, Some(7));
    assert_eq!(sem.lookup_dfdl_property(NodeId(0), "length").unwrap(), "7");

    // 2. Contradictory constant `length = Some(10)` vs `length_prop = Constant(9)` violates
    //    single-authority length construction and must fail with `DFDLErrorKind::InternalInvariant`.
    // Simulates corrupt or stale HIR where cached scalar `length` disagrees with `length_prop`.
    let bad_props = ResolvedProperties {
        length_kind: LengthKind::Explicit,
        length: Some(10),
        length_prop: Some(DfdlProp::Constant(9)),
        ..Default::default()
    };
    // First gate: `SchemaBuilder::add_term_with_props` detects the discrepancy on insertion.
    // Builder rejects mismatched constants immediately before building an HIR graph.
    let mut builder = SchemaBuilder::new();
    let add_err = builder
        .add_term_with_props(
            QName::local("bad"),
            TermKind::Element(CompiledElement {
                name: QName::local("bad"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            bad_props.clone(),
        )
        .unwrap_err();
    assert_eq!(add_err.kind, DFDLErrorKind::InternalInvariant);

    // Second gate: direct SIR lowering via `try_lower_with_context` (bypassing `SchemaBuilder`)
    // also independently enforces the single-authority invariant.
    // Ensures defense-in-depth when unit tests or custom pipelines construct `CompiledTerm`s directly.
    let bad_term = simple_elem_term(
        0,
        "bad",
        DfdlSimpleType::String,
        1,
        Some(1),
        false,
        bad_props,
    );
    // Reject mismatched constants even when callers bypass `SchemaBuilder`.
    let err = SemanticSchema::try_lower_with_context(
        NodeId(0),
        &[bad_term],
        &crate::expr::variables::VariableMap::default(),
        crate::types::UnqualifiedPathStepPolicy::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::InternalInvariant);
}

/// Verifies AUD-17-02 zero-runtime-reparsing guarantee on compiled schemas by pairing
/// valid precompiled ASTs with unparseable raw strings (`"{ %%%must_not_reparse }"`)
/// across `escapeCharacter`, `nilValue`, `assert`, `choiceDispatchKey`, and `separator`.
///
/// # Why This Matters
///
/// Reparsing XPath expressions during `ParserEngine` or `UnparserEngine` execution would
/// waste CPU cycles and hide missing compile-time AST precompilation bugs. Poisoning the raw
/// strings proves every runtime engine executes exclusively from precompiled `ExprInventory`
/// ASTs.
///
/// # Scenarios Covered
///
/// - Any runtime fallback to `parse_expr()` on raw text would immediately error on the
///   poisoned string; successful parse + unparse roundtrip of `b"hi^,there"` proves pure
///   AST execution.
/// - Also verifies `leaf_b` with `escape_character_ast = None` resolves its `ExprId` and
///   AST via `ExprOrigin::EscapeScheme("escapeCharacter")` and `lookup_dfdl_property_ast`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Dynamic `escapeCharacter`)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Dynamic `nilValue`)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
#[test]
fn test_aud_17_02_zero_runtime_reparsing_on_compiled_schemas() {
    use super::expr_plan::ExprOrigin;
    use crate::io::bitstream::{BitReader, BitWriter};
    use crate::io::sink::VecByteSink;
    use crate::io::source::SliceByteSource;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::parser::ParserEngine;
    use crate::kernel::unparser::UnparserEngine;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::common::{
        CompiledAssert, CompiledEscapeScheme, EscapeCharacterPolicy, EscapeKind, FailureType,
        NilKind, TestKind,
    };
    use crate::schema::ir::DfdlPropExpr;

    // Pair valid precompiled ASTs with unparseable raw text (`{ %%%must_not_reparse }`) so any
    // runtime fallback to `parse_expr()` would immediately fail parse/unparse/lookup.
    let poisoned_raw = "{ %%%must_not_reparse }";
    let mut b = SchemaBuilder::new();

    // Branch `a`: poisoned raw strings on `escapeCharacter`, `nilValue`, and `assert`, paired with valid ASTs.
    let mut leaf_a_props = ResolvedProperties {
        // Delimited text string tagged with branch key `"a"`.
        representation: Representation::Text,
        // Delimited length extends up to the enclosing sequence's comma separator.
        length_kind: LengthKind::Delimited,
        // Choice dispatch key `"a"` selects this branch when `choiceDispatchKey` yields `"a"`.
        choice_branch_key: Some(alloc::string::String::from("a")),
        // EscapeCharacter `'^'` escapes sequence separator `','` inside `"hi^,there"`.
        // Note: `escape_character` carries poisoned text while `escape_character_ast` is valid.
        escape_scheme: Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            // Single-character escape mode (rather than `EscapeBlock` tokens).
            escape_kind: EscapeKind::EscapeCharacter,
            // Applies escape character to delimiters and literal characters alike.
            escape_character_policy: EscapeCharacterPolicy::All,
            // Unparseable raw text: any runtime `parse_expr` fallback will immediately fail.
            escape_character: Some(alloc::string::String::from(poisoned_raw)),
            // Valid precompiled XPath AST evaluating to literal `"^"`.
            escape_character_ast: Some(alloc::boxed::Box::new(
                crate::expr::parse_expr("'^'").unwrap(),
            )),
            ..Default::default()
        })),
        // Dynamic nil value `'NIL'` with poisoned raw text and valid AST.
        nil_kind: NilKind::LiteralValue,
        nil_value_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            // Unparseable raw string retained for `dfdl:property('nilValue')` introspection.
            raw: alloc::string::String::from(poisoned_raw),
            // Valid precompiled AST evaluated by runtime nil matching/unparsing.
            ast: crate::expr::parse_expr("'NIL'").unwrap(),
        }))),
        ..Default::default()
    };
    // Enable `useNilForDefault` so nillable synthesis metadata is also lowered.
    leaf_a_props.ext_mut().use_nil_for_default = true;
    // Expression assert with poisoned `test_expr` string but valid `fn:true()` `test_ast`.
    leaf_a_props.asserts.push(CompiledAssert {
        // Expression test evaluated after parsing `a`.
        test_kind: TestKind::Expression,
        // Poisoned raw assertion expression string (never reparsed at runtime).
        test_expr: alloc::string::String::from(poisoned_raw),
        // Valid precompiled AST returning `true` unconditionally.
        test_ast: Some(crate::expr::parse_expr("fn:true()").unwrap()),
        // Expression asserts carry no regex.
        compiled_regex: None,
        // No custom failure diagnostic message needed.
        message: None,
        // Fatal processing error if the assertion ever evaluates to false.
        failure_type: FailureType::ProcessingError,
    });
    // Register branch `a` (`NodeId(0)`) as a nillable scalar delimited string.
    let leaf_a = b
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                // Element QName `"a"` matching branch selection.
                name: QName::local("a"),
                // Logical `xs:string` domain.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Required single occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Nillable enables lowering of the dynamic `nilValue` AST above.
                is_nillable: true,
                default_value: None,
            }),
            leaf_a_props,
        )
        .unwrap();

    // Branch `b`: tests lowering when `escape_character_ast` is `None` (raw `{ '^' }` only);
    // SIR must pre-compile `{ '^' }` once during lowering and index it under `ExprOrigin::EscapeScheme`.
    let leaf_b_props = ResolvedProperties {
        // Delimited text string tagged with branch key `"b"`.
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        choice_branch_key: Some(alloc::string::String::from("b")),
        escape_scheme: Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character_policy: EscapeCharacterPolicy::All,
            // Raw braced expression `{ '^' }` compiled once by `SemanticLowerer`.
            escape_character: Some(alloc::string::String::from("{ '^' }")),
            // Omitted HIR AST tests fallback precompilation during SIR lowering (never at runtime).
            escape_character_ast: None,
            ..Default::default()
        })),
        ..Default::default()
    };
    // Register branch `b` (`NodeId(1)`) as a non-nillable scalar delimited string.
    let leaf_b = b
        .add_term_with_props(
            QName::local("b"),
            TermKind::Element(CompiledElement {
                name: QName::local("b"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            leaf_b_props,
        )
        .unwrap();

    // Choice dispatches unconditionally to branch `'a'` via precompiled AST despite poisoned raw string.
    let choice_props = ResolvedProperties {
        // Poisoned raw dispatch expression string.
        choice_dispatch_key: Some(alloc::string::String::from(poisoned_raw)),
        // Precompiled AST always evaluates to `"a"`, selecting `leaf_a`.
        choice_dispatch_key_ast: Some(alloc::boxed::Box::new(
            crate::expr::parse_expr("'a'").unwrap(),
        )),
        ..Default::default()
    };
    // Register choice container over branches `[leaf_a, leaf_b]`.
    let ch_id = b
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice {
                branches: alloc::vec![leaf_a, leaf_b],
            }),
            choice_props,
        )
        .unwrap();

    // Sequence uses poisoned raw separator paired with precompiled AST `','` (escaped as `^,` in payload).
    // Verifies delimited scanning and unparse escaping consume the separator AST without text reparsing.
    let seq_props = ResolvedProperties {
        separator_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            // Unparseable raw separator text.
            raw: alloc::string::String::from(poisoned_raw),
            // Valid precompiled separator AST evaluating to `","`.
            ast: crate::expr::parse_expr("','").unwrap(),
        }))),
        ..Default::default()
    };
    // Register sequence container wrapping choice `ch_id`.
    let seq_id = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![ch_id],
            }),
            seq_props,
        )
        .unwrap();
    // Root complex element owning the enclosing delimited sequence.
    let root_id = b
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    b.set_root(root_id);

    // Lower HIR to standalone SIR via `SchemaBuilder`.
    // SIR compiles `leaf_b`'s uncompiled `{ '^' }` into `ExprInventory` and indexes all ASTs.
    let sem = b.build_semantic().unwrap();

    // Verify `EscapeScheme` AST lookup works even when `CompiledEscapeScheme.escape_character_ast` was `None`.
    // Confirms SIR lowered raw `{ '^' }` eagerly during lowering rather than deferring to runtime.
    assert!(sem
        .term_expr_ast(leaf_b, ExprOrigin::EscapeScheme("escapeCharacter"))
        .is_some());
    assert!(sem.lookup_dfdl_property_ast(leaf_b, "escapeCharacter").is_some());

    // Roundtrip parse + unparse on `b"hi^,there"` (escaped comma) executes purely via precompiled ASTs.
    // Input `hi^,there` must unescape `^,` using `leaf_a`'s `escapeCharacter` AST (`^`) to `"hi,there"`.
    // Because `escape_character` and `separator_prop.raw` are unparseable, clean parsing proves AST-only execution.
    let mut reader = BitReader::new(
        SliceByteSource::new(b"hi^,there"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&sem, &mut reader);
    let doc = parser.parse_document().unwrap();

    // Unparse Infoset back into byte stream and confirm identical escaped wire output `b"hi^,there"`.
    // Unparser reads the dynamic separator AST (`','`) and escape character AST (`'^'`) to re-escape `,`.
    let mut sink = VecByteSink::new();
    {
        let mut writer = BitWriter::new(
            &mut sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut unparser = UnparserEngine::new(&sem, &mut writer);
        unparser.unparse_document(&doc).unwrap();
    }
    // Wire output must match input verbatim, proving zero reparsing on both parse and unparse.
    assert_eq!(sink.into_vec(), b"hi^,there");
    // Introspection still returns the original raw text string AND the precompiled AST handle.
    // Confirms raw string text was preserved purely for property inspection, never runtime execution.
    assert_eq!(sem.lookup_dfdl_property(leaf_a, "escapeCharacter").unwrap(), poisoned_raw);
    assert!(sem.lookup_dfdl_property_ast(leaf_a, "escapeCharacter").is_some());
}

/// Verifies AUD-17-02 invariant check rejecting an unbound `RuntimeValue::Dynamic(None)`
/// inside `PhysicalCodecPlan` via `SemanticSchema::verify_self_invariants()`.
///
/// # Why This Matters
///
/// Every dynamic codec property (`byteOrder`, `encoding`, `binaryFloatRep`, etc.) must
/// resolve to an `ExprId` inside `ExprInventory` during SIR lowering. Leaving `Dynamic(None)`
/// would cause a runtime evaluation failure or fallback bug when executing against compiled SIR.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Dynamic `byteOrder`)
#[test]
fn test_aud_17_02_runtime_value_dynamic_none_rejected() {
    use super::expr_plan::RuntimeValue;
    use super::lowering::SemanticTermKind;
    use crate::error::DFDLErrorKind;
    use crate::io::traits::BitOrder;
    use crate::schema::ir::DfdlPropExpr;

    // Arrange: build valid schema with dynamic `byteOrder` expression `{ 'littleEndian' }`.
    // Dynamically controlled `byteOrder` forces `PhysicalCodecPlan::BinaryStandardInt::byte_order` into `RuntimeValue::Dynamic`.
    let dyn_ast = crate::expr::parse_expr("'littleEndian'").unwrap();
    let props = ResolvedProperties {
        representation: Representation::Binary,
        // 16-bit explicit unsigned integer exercises multi-byte endianness binding.
        length_kind: LengthKind::Explicit,
        length_prop: Some(DfdlProp::Constant(2)),
        // Attach parsed XPath literal expression evaluating to `'littleEndian'`.
        byte_order_prop: DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            raw: alloc::string::String::from("{ 'littleEndian' }"),
            ast: dyn_ast,
        })),
        ..Default::default()
    };
    // Lower into a single-element `SemanticSchema`.
    let elem = simple_elem_term(0, "x", DfdlSimpleType::UnsignedShort, 1, Some(1), false, props);
    let mut bad = SemanticSchema::lower(&[elem]);
    // Act: corrupt `PhysicalCodecPlan::BinaryStandardInt::byte_order` to unbound `Dynamic(None)`,
    // which would leave runtime evaluation with no `ExprId` to resolve.
    // Mutating the lowered codec directly tests post-lowering self-validation without builder intervention.
    bad.mutate_semantic_term_for_test(NodeId(0), |s| {
        if let SemanticTermKind::SimpleElement { ref mut codec, .. } = s.kind {
            *codec = PhysicalCodecPlan::BinaryStandardInt {
                simple_type: DfdlSimpleType::UnsignedShort,
                signed: false,
                implicit_bits: 16,
                explicit_bits: Some(16),
                dynamic_length: false,
                // Unbound `None` here is forbidden after lowering.
                byte_order: RuntimeValue::Dynamic(None),
                bit_order: BitOrder::MostSignificantBitFirst,
            };
        }
    });
    // Assert: self-invariant verifier catches the unbound `RuntimeValue::Dynamic(None)` handle.
    assert_eq!(
        bad.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );
}

/// Verifies `SchemaCapabilities` edge cases and negative mutation tests against
/// `verify_self_invariants()`.
///
/// # Why This Matters
///
/// `SchemaCapabilities` caches whole-schema summaries as a 1-byte bitmask. If lowering
/// misses an edge case (e.g., `hiddenGroupRef` on a `GroupRef`, `dfdl:property()` hiding a
/// potential length function, an unparsed expression entry, or unsignaled UTF-16BE), runtime
/// engines could disable required bookkeeping. `verify_self_invariants()` enforces consistency
/// between the cached flags and the lowered SIR terms/inventory.
///
/// # Scenarios Covered
///
/// 1. Hidden `GroupRef` (`hiddenGroupRef`) sets `has_hidden_groups()`; clearing capabilities
///    fails `verify_self_invariants()` with `InternalInvariant`.
/// 2. `dfdl:property('length')` conservatively sets `has_length_fn_exprs()`, and clearing
///    capabilities or marking an `ExprInventory` entry `parsed = false` fails verification.
/// 3. Unsignaled UTF-16 (`unsignaled_utf_bits = 16`) sets
///    `has_dynamic_bo_enc_or_unsignaled_utf()`, and clearing capabilities fails verification.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Unsignaled UTF-16 encoding)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (`hiddenGroupRef`)
/// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) (`dfdl:property`)
#[test]
fn test_qual_17_02_schema_capabilities_edge_cases_and_mutations() {
    use super::lowering::SchemaCapabilities;
    use crate::error::DFDLErrorKind;
    use crate::schema::ir::DfdlPropExpr;

    /// Wraps a parsed expression string and raw braced text into `DfdlProp::Expression`.
    ///
    /// # Arguments
    ///
    /// - `expr_str`: Inner XPath 2.0 expression body without braces.
    /// - `raw`: Original braced `{ ... }` property literal string.
    fn dyn_expr<T>(expr_str: &str, raw: &str) -> DfdlProp<T> {
        let ast = crate::expr::parse_expr(expr_str).unwrap();
        DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            raw: alloc::string::String::from(raw),
            ast,
        }))
    }

    // 1. Hidden `GroupRef` (even on empty wrapper sequences) sets `HAS_HIDDEN_GROUPS`;
    //    manually clearing capabilities fails `verify_self_invariants`.
    // Target leaf inside hidden group `h_seq`.
    let target_child = simple_elem_term(
        2,
        "h_leaf",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties::default(),
    );
    // Sequence target referenced by `hiddenGroupRef`.
    let hidden_seq = CompiledTerm {
        id: NodeId(1),
        name: QName::local("h_seq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: alloc::vec![NodeId(2)],
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties::default()),
    };
    // Mark the `GroupRef` term itself as hidden and attach `hiddenGroupRef="h_seq"`.
    let mut gref_props = ResolvedProperties {
        is_hidden: true,
        ..Default::default()
    };
    gref_props.ext_mut().hidden_group_ref = Some(alloc::string::String::from("h_seq"));
    // Hidden group reference wrapper at root `NodeId(0)`.
    let hidden_ref = CompiledTerm {
        id: NodeId(0),
        name: QName::local("h_ref"),
        kind: TermKind::GroupRef(NodeId(1)),
        properties: alloc::sync::Arc::new(gref_props),
    };
    let hidden_terms = [hidden_ref, hidden_seq, target_child];
    let mut hidden_sem = SemanticSchema::lower(&hidden_terms);
    // Positive check: capability flag enabled and full HIR/SIR invariant check succeeds.
    assert!(hidden_sem.capabilities().has_hidden_groups());
    hidden_sem.verify_invariants(&hidden_terms).unwrap();
    // Negative mutation: falsely clear capability flags and confirm verifier rejects with `InternalInvariant`.
    // Without `has_hidden_groups()`, parser/unparser would erroneously retain hidden-group elements in the Infoset.
    hidden_sem.set_capabilities_for_test(SchemaCapabilities::from_flags(false, false, false));
    assert_eq!(
        hidden_sem.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 2. `dfdl:property(...)` conservatively sets `HAS_LENGTH_FN_EXPRS` because its resolved string
    //    could contain length expressions; clearing capabilities must fail verification.
    let dyn_prop_elem = simple_elem_term(
        0,
        "dyn_prop",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties {
            input_value_calc_prop: Some(dyn_expr(
                "dfdl:property('length')",
                "{ dfdl:property('length') }",
            )),
            ..Default::default()
        },
    );
    // Lower and confirm `has_length_fn_exprs()` is enabled, then verify clearing it fails invariants.
    // Reflective `dfdl:property('length')` cannot statically rule out indirect length calls.
    let mut prop_sem = SemanticSchema::lower(&[dyn_prop_elem]);
    assert!(prop_sem.capabilities().has_length_fn_exprs());
    prop_sem.set_capabilities_for_test(SchemaCapabilities::from_flags(false, false, false));
    assert_eq!(
        prop_sem.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // Unparsed expression inventory entry (`parsed = false`) triggers conservative capability
    // mismatch when `has_length_fn_exprs` is false and fails `verify_self_invariants`.
    // Because an unparsed expression cannot be statically proven free of `dfdl:contentLength` / `dfdl:valueLength`,
    // `verify_self_invariants()` requires `has_length_fn_exprs()` to be conservatively `true`.
    let plain_ivc_elem = simple_elem_term(
        0,
        "ivc",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties {
            input_value_calc_prop: Some(dyn_expr("42", "{ 42 }")),
            ..Default::default()
        },
    );
    let mut unparsed_sem = SemanticSchema::lower(&[plain_ivc_elem]);
    // Initially `parsed == true` for `{ 42 }`, so `has_length_fn_exprs` is `false`.
    assert!(!unparsed_sem.capabilities().has_length_fn_exprs());
    // Mutate the first `ExprInventory` slot to pretend compilation failed (`parsed = false`).
    unparsed_sem.mutate_expr_inventory_for_test(|inv| {
        if let Some(entry) = inv.first_mut() {
            entry.parsed = false;
        }
    });
    // Inconsistent `parsed == false` vs `has_length_fn_exprs == false` must be rejected.
    assert_eq!(
        unparsed_sem.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 3. Unsignaled UTF-16BE (`unsignaled_utf_bits = 16`) sets `HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF`;
    //    falsely clearing capability flags must fail self-invariant checks.
    // Unsignaled UTF-16 relies on runtime byte-order state (BOM or `byteOrder`), so engines must keep
    // dynamic encoding/byte-order context active.
    let mut utf16_props = ResolvedProperties {
        encoding: EncodingKind::Utf16Be,
        encoding_prop: DfdlProp::Constant(EncodingKind::Utf16Be),
        ..Default::default()
    };
    utf16_props.ext_mut().unsignaled_utf_bits = 16;
    let utf16_elem = simple_elem_term(0, "u16", DfdlSimpleType::String, 1, Some(1), false, utf16_props);
    let mut utf16_sem = SemanticSchema::lower(&[utf16_elem]);
    assert!(utf16_sem.capabilities().has_dynamic_bo_enc_or_unsignaled_utf());
    // Clearing capability flags contradicts `unsignaled_utf_bits = 16` in `FramingPlan`.
    utf16_sem.set_capabilities_for_test(SchemaCapabilities::from_flags(false, false, false));
    assert_eq!(
        utf16_sem.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );
}

/// Property-based fuzz test over 36 pseudo-random schema feature combinations verifying
/// that `SemanticSchema::lower`, `verify_invariants`, `verify_self_invariants`, and
/// `SchemaCapabilities` flags remain consistent across arbitrary feature interactions.
///
/// # Why This Matters
///
/// Combinatorial interactions between hidden groups, dynamic byteOrder/encoding/length,
/// unsignaled UTF-16, length functions, and `Choice` vs. `Sequence` containers can expose
/// subtle lowering or capability-flag bugs that isolated unit tests miss. A deterministic
/// 64-bit LCG sweep verifies all invariants hold across 36 sampled combinations in CI.
///
/// # Randomized Dimensions (`0..36`)
///
/// - `use_hidden` (`is_hidden`), `use_len_fn` (`dfdl:contentLength`), `use_dyn_bo` (dynamic
///   `byteOrder`), `use_dyn_enc` (dynamic `encoding`), `use_unsignaled_utf` (UTF-16BE
///   unsignaled), `use_dyn_len` (dynamic `length`), and `use_choice` (`Choice` vs. `Sequence`).
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Schema component combinations)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:contentLength`)
#[test]
fn test_qual_17_02_property_based_lowering_invariants() {
    use crate::schema::ir::DfdlPropExpr;

    /// Deterministic 64-bit LCG step (`PCG`/`Knuth` constants) for reproducible fuzz generation.
    ///
    /// # Arguments
    ///
    /// - `state`: Mutable 64-bit PRNG state updated in-place.
    ///
    /// # Returns
    ///
    /// Next pseudo-random `u64` value; callers test LSB (`& 1`) for Bernoulli feature flags.
    fn next_u64(state: &mut u64) -> u64 {
        *state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *state
    }
    /// Compiles an expression string and raw text into `DfdlProp::Expression`.
    ///
    /// # Arguments
    ///
    /// - `expr`: Inner XPath 2.0 source string without braces.
    /// - `raw`: Original braced `{ ... }` property literal string.
    fn expr_prop<T>(expr: &str, raw: &str) -> DfdlProp<T> {
        let ast = crate::expr::parse_expr(expr).unwrap();
        DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            raw: alloc::string::String::from(raw),
            ast,
        }))
    }

    // Fixed seed for deterministic CI reproducibility across 36 generated schemas.
    // Guarantees identical pseudo-random schema permutations on every test invocation.
    let mut rng = 0x5EED_1702_A1DF_0001u64;
    for case_idx in 0..36u32 {
        // Sample 7 orthogonal boolean feature dimensions per iteration using LSBs of consecutive LCG draws:
        // - `use_hidden`: marks `e1` hidden (`is_hidden = true`)
        // - `use_len_fn`: attaches `{ dfdl:contentLength(../e0, 'bytes') }` to `e1`
        // - `use_dyn_bo`: binds dynamic `{ 'bigEndian' }` to `byteOrder`
        // - `use_dyn_enc`: binds dynamic `{ 'ASCII' }` to `encoding`
        // - `use_unsignaled_utf`: configures `Utf16Be` with `unsignaled_utf_bits = 16`
        // - `use_dyn_len`: attaches dynamic `{ 2 }` explicit length
        // - `use_choice`: wraps `[e0, e1]` in `Choice` vs. `Sequence`
        let use_hidden = (next_u64(&mut rng) & 1) != 0;
        let use_len_fn = (next_u64(&mut rng) & 1) != 0;
        let use_dyn_bo = (next_u64(&mut rng) & 1) != 0;
        let use_dyn_enc = (next_u64(&mut rng) & 1) != 0;
        let use_unsignaled_utf = (next_u64(&mut rng) & 1) != 0;
        let use_dyn_len = (next_u64(&mut rng) & 1) != 0;
        let use_choice = (next_u64(&mut rng) & 1) != 0;

        // Synthesize leaf `e1` properties from the sampled feature bits.
        let mut leaf_props = ResolvedProperties {
            // Dynamic `{ 'bigEndian' }` vs. static `ByteOrder::BigEndian`.
            byte_order_prop: if use_dyn_bo {
                expr_prop("'bigEndian'", "{ 'bigEndian' }")
            } else {
                DfdlProp::Constant(ByteOrder::BigEndian)
            },
            // Unsignaled UTF tests exercise UTF-16BE base encoding; otherwise ASCII.
            encoding: if use_unsignaled_utf {
                EncodingKind::Utf16Be
            } else {
                EncodingKind::Ascii
            },
            // Dynamic `{ 'ASCII' }` overrides static `EncodingKind` in `encoding_prop`.
            encoding_prop: if use_dyn_enc {
                expr_prop("'ASCII'", "{ 'ASCII' }")
            } else if use_unsignaled_utf {
                DfdlProp::Constant(EncodingKind::Utf16Be)
            } else {
                DfdlProp::Constant(EncodingKind::Ascii)
            },
            // Explicit dynamic `{ 2 }` length vs. implicit length.
            length_kind: if use_dyn_len {
                LengthKind::Explicit
            } else {
                LengthKind::Implicit
            },
            length_prop: if use_dyn_len {
                Some(expr_prop("2", "{ 2 }"))
            } else {
                None
            },
            // Length-function expression referencing sibling `../e0`.
            input_value_calc_prop: if use_len_fn {
                Some(expr_prop(
                    "dfdl:contentLength(../e0, 'bytes')",
                    "{ dfdl:contentLength(../e0, 'bytes') }",
                ))
            } else {
                None
            },
            ..Default::default()
        };
        // Apply extension bitwidth when unsignaled UTF-16BE mode is active.
        if use_unsignaled_utf {
            leaf_props.ext_mut().unsignaled_utf_bits = 16;
        }
        // Mark element `e1` hidden when `use_hidden` is set.
        if use_hidden {
            leaf_props.is_hidden = true;
        }

        // Construct sibling `e0` (referenced by `../e0`) and target leaf `e1`.
        // `e0` acts as a plain fixed-format anchor so `../e0` path resolution always succeeds.
        let e0 = simple_elem_term(
            1,
            "e0",
            DfdlSimpleType::Int,
            1,
            Some(1),
            false,
            ResolvedProperties::default(),
        );
        // Use `Int` when numeric length/IVC applies, or `String` for plain encoding coverage.
        // Varying the simple type across iterations exercises both numeric and text codec lowerings.
        let e1 = simple_elem_term(
            2,
            "e1",
            if use_len_fn || use_dyn_len {
                DfdlSimpleType::Int
            } else {
                DfdlSimpleType::String
            },
            1,
            Some(1),
            false,
            leaf_props,
        );
        // Wrap `(e0, e1)` in either a `Choice` or `Sequence` container at `NodeId(0)`.
        // Exercises both container lowering paths across all sampled leaf feature flags.
        let container_kind = if use_choice {
            TermKind::Choice(CompiledChoice {
                branches: alloc::vec![NodeId(1), NodeId(2)],
            })
        } else {
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![NodeId(1), NodeId(2)],
            })
        };
        // Root container term owns `NodeId(0)` and aggregates children `NodeId(1..=2)`.
        let root = CompiledTerm {
            id: NodeId(0),
            name: QName::local("root"),
            kind: container_kind,
            properties: alloc::sync::Arc::new(ResolvedProperties::default()),
        };
        // Act: lower and assert both cross-IR (`verify_invariants`) and self invariants hold.
        // Every random combination must satisfy both structural verifiers with zero panics or errors.
        let terms = [root, e0, e1];
        let sem = SemanticSchema::lower(&terms);
        // Cross-check SIR pools, bounds, codecs, and flags against source HIR terms.
        sem.verify_invariants(&terms)
            .unwrap_or_else(|e| panic!("case {case_idx} failed verify_invariants: {e:?}"));
        // Self-check internal SIR pool indices, capabilities, and `RuntimeValue` bindings.
        sem.verify_self_invariants()
            .unwrap_or_else(|e| panic!("case {case_idx} failed verify_self_invariants: {e:?}"));

        // Assert: `SchemaCapabilities` flags match the exact sampled feature bits.
        // In particular, `has_dynamic_bo_enc_or_unsignaled_utf` must be the logical OR
        // of dynamic `byteOrder`, dynamic `encoding`, and unsignaled UTF-16BE.
        let caps = sem.capabilities();
        // Hidden-group capability tracks `is_hidden` on `e1` regardless of container kind.
        assert_eq!(caps.has_hidden_groups(), use_hidden, "case {case_idx}");
        // Length-fn capability tracks `dfdl:contentLength` inside `e1`'s IVC expression.
        assert_eq!(caps.has_length_fn_exprs(), use_len_fn, "case {case_idx}");
        // Combined dynamic byteOrder/encoding/UTF-16 capability tracks exact boolean disjunction.
        assert_eq!(
            caps.has_dynamic_bo_enc_or_unsignaled_utf(),
            use_dyn_bo || use_dyn_enc || use_unsignaled_utf,
            "case {case_idx}"
        );
    }
}
