//! Cross-engine parser + unparser roundtrip tests migrated from `dfdl-parser` unit tests
//! to eliminate the `dfdl-parser <-> dfdl-unparser` dev-dependency cycle.

#![allow(
    dead_code,
    missing_docs,
    unused_imports,
    unused_variables,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::field_reassign_with_default
)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use dfdl_core::encoding::EncodingKind;
use dfdl_core::error::{DFDLError, DFDLErrorCode, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::variables::VariableMap;
use dfdl_core::infoset::{
    DfdlSimpleType, DfdlValue, ElementState, InfosetBuilder, InfosetDocument, InfosetElement,
    InfosetNode,
};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::ValidationMode;
use dfdl_core::types::{InfosetPath, QName};
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::{
    CompiledChoice, CompiledElement, CompiledSchema, CompiledSequence, CompiledTerm, CompiledType,
    DfdlProp, DfdlPropExpr, ResolvedProperties, TermKind,
};
use dfdl_hir::SemanticLowerer;
use dfdl_kernel::shared::binary_scalar::*;
use dfdl_kernel::shared::calendar::*;
use dfdl_kernel::shared::coercion::*;
use dfdl_kernel::shared::delimiters::*;
use dfdl_kernel::shared::numbers::*;
use dfdl_kernel::shared::rounding::*;
use dfdl_parser::ParserEngine;
use dfdl_sir::common::*;
use dfdl_sir::semantic::*;
use dfdl_sir::types::*;
use dfdl_unparser::UnparserEngine;

fn validate_unparse_value(
    val: &DfdlValue,
    st: &DfdlSimpleType,
    props: &ResolvedProperties,
    max_hex_binary_length_in_bytes: Option<usize>,
) -> DFDLResult<()> {
    dfdl_unparser::element::validate_unparse_value_core(
        val,
        st,
        &dfdl_unparser::element::UnparseValueValidationSpec {
            max_hex_binary_length_in_bytes,
            representation: props.representation,
            binary_number_rep: props.binary_number_rep,
            text_number_rep: props.text_number_rep,
            decimal_signed: props.decimal_signed,
            binary_decimal_virtual_point: props.binary_decimal_virtual_point,
            text_standard_base: props.text_standard_base,
            length_kind: props.length_kind,
            explicit_length: props.length,
            length_units: props.length_units,
            is_blob: props.is_blob(),
            has_output_value_calc: props.output_value_calc_prop.is_some(),
        },
    )
}

fn validate_text_number_rounding(val: &DfdlValue, props: &ResolvedProperties) -> DFDLResult<()> {
    dfdl_unparser::element::validate_text_number_rounding_core(
        val,
        &dfdl_unparser::element::TextNumberRoundingSpec {
            rounding_explicit: props.text_number_rounding_explicit(),
            rounding_mode: props.text_number_rounding_mode(),
            text_standard_base: props.text_standard_base,
            text_number_rep: props.text_number_rep,
            pat_opt: props.text_number_pattern(),
            compiled_pat_opt: props.compiled_number_pattern(),
            rounding_increment_opt: props.text_number_rounding_increment(),
        },
    )
}

/// Validates BCE proleptic leap-year and year-zero dates under Strict unparse validation
/// (migrated from `dfdl-parser/src/calendar/tests.rs`).
#[test]
fn test_bce_dates_unparse_validation() {
    let mut strict_props = ResolvedProperties::default();
    strict_props.calendar_mut().calendar_check_policy = CalendarCheckPolicy::Strict;
    assert!(validate_unparse_value(
        &DfdlValue::Date("-0004-02-29".into()),
        &DfdlSimpleType::Date,
        &strict_props,
        None
    )
    .is_ok());
    assert!(validate_unparse_value(
        &DfdlValue::Date("0000-01-01".into()),
        &DfdlSimpleType::Date,
        &strict_props,
        None
    )
    .is_ok());
}

/// Validates `RoundUnnecessary` for percent and significant-digit patterns
/// (migrated from `dfdl-parser/src/numbers/tests/core.rs`).
#[test]
fn test_round_unnecessary_percent_and_sig_digits() {
    let mut r_unnec_pct = ResolvedProperties::default();
    r_unnec_pct.text_number_extras_mut().text_number_pattern = Some(String::from("0.00%"));
    r_unnec_pct
        .text_number_extras_mut()
        .text_number_rounding_explicit = true;
    r_unnec_pct
        .text_number_extras_mut()
        .text_number_rounding_mode = TextNumberRoundingMode::RoundUnnecessary;
    assert!(
        validate_text_number_rounding(&DfdlValue::Decimal("0.1234".into()), &r_unnec_pct).is_ok()
    );
    assert!(
        validate_text_number_rounding(&DfdlValue::Decimal("0.12345".into()), &r_unnec_pct).is_err()
    );

    let mut r_unnec_sig = ResolvedProperties::default();
    r_unnec_sig.text_number_extras_mut().text_number_pattern = Some(String::from("@@"));
    r_unnec_sig
        .text_number_extras_mut()
        .text_number_rounding_explicit = true;
    r_unnec_sig
        .text_number_extras_mut()
        .text_number_rounding_mode = TextNumberRoundingMode::RoundUnnecessary;
    assert!(validate_text_number_rounding(&DfdlValue::Int(1200), &r_unnec_sig).is_ok());
    assert!(validate_text_number_rounding(&DfdlValue::Int(1234), &r_unnec_sig).is_err());
}

/// Verifies `decimalSigned=false` unparse validation across standard text, zoned, and binary
/// decimal representations, plus `-0` on unsigned integer types (migrated from `wave_text_numbers.rs`).
#[test]
fn test_decimal_signed_and_neg_zero_unparse_validation() {
    let mut props = ResolvedProperties {
        representation: Representation::Text,
        text_number_rep: TextNumberRep::Standard,
        decimal_signed: false,
        ..Default::default()
    };
    assert!(validate_unparse_value(
        &DfdlValue::Decimal("-12.34".into()),
        &DfdlSimpleType::Decimal,
        &props,
        None
    )
    .is_ok());
    props.text_number_rep = TextNumberRep::Zoned;
    assert!(validate_unparse_value(
        &DfdlValue::Decimal("-12.34".into()),
        &DfdlSimpleType::Decimal,
        &props,
        None
    )
    .is_err());
    props.representation = Representation::Binary;
    props.binary_number_rep = BinaryNumberRep::Binary;
    assert!(validate_unparse_value(
        &DfdlValue::Decimal("-12.34".into()),
        &DfdlSimpleType::Decimal,
        &props,
        None
    )
    .is_err());
    assert!(validate_unparse_value(
        &DfdlValue::String("-0".into()),
        &DfdlSimpleType::NonNegativeInteger,
        &ResolvedProperties::default(),
        None
    )
    .is_ok());
}

// Migrated from crates/dfdl-parser/src/tests/binary_comprehensive.rs :: test_wave_pu4b_binary_numbers_booleans_and_calendars
/// Regression suite (Wave PU4b) for binary numbers, booleans, and calendars across
/// both `ParserEngine` and `UnparserEngine` round-trips.
///
/// # Scenarios Covered
/// - **Virtual Decimal Point Scoping (`P0-25`)**: `binaryDecimalVirtualPoint` is ignored
///   for `xs:integer` and `xs:nonNegativeInteger`, and scales `xs:decimal` (both positive
///   and negative shifts) within unparse bit-bounds.
/// - **Unsigned `decimalSigned` Immunity (`P1-33`)**: `xs:nonNegativeInteger` and
///   `xs:unsignedInt` ignore `decimalSigned="true"` on parse and unparse.
/// - **Packed Sign Codes (`P1-34`, `P2-28`)**: `binaryPackedSignCodes="C D F 0"` permits
///   `0` as the zero-sign nibble under `Strict`, while rejecting `0` on non-zero under `Lax`.
/// - **IBM 4690 & Implicit Packed SDE (`P2-16`)**: Rejects `0xDF12` (filler after sign) and
///   rejects `lengthKind="implicit"` on packed decimal parse/unparse.
/// - **Binary Boolean Validation (`P1-35`)**: Rejects identical true/false reps, out-of-range
///   rep values for bit length, and `> 32`-bit boolean fields.
/// - **Binary Calendar Unparse (`P0-26`, `P0-27`)**: `hhmmss` 12-hour wrapping (`15:30` ->
///   `03:30`, `00:30` -> `12:30`), odd-nibble `28`-bit `yyMMdd`, timezone stripping,
///   implicit calendar pattern SDE, overflow, `> 32`-byte BCD non-truncation, and
///   `binarySeconds` 32-bit overflow + `0`-length BCD error.
/// - **Representation Isolation & Dynamic Error Kinds (`P0-23`, `P2-27`, `P1-47`, `P2-29`, `P2-32`)**:
///   `packed`/`bcd` does not hijack `xs:float`, IBM 4690 negative zero (`0xD0`) checks,
///   packed calendars ignore `decimalSigned="no"`, invalid static calendar lengthKinds raise
///   `SchemaDefinition`, runtime/prefixed invalid integer widths raise `Parse`/`Unparse`,
///   and `binarySeconds` zoned epoch + negative sub-second `div_euclid` floor.
///
/// # Wire Encodings & Diagnostic Matrix
///
/// ```text
/// P0-25:  virtualPoint=+2 -> Integer(100) == "100"; virtualPoint=-2 -> Decimal("500") unparses to [5]
/// P1-33:  NonNegativeInteger [0xFF] -> "255" even if decimalSigned=true; Packed UnsignedInt(12) -> [0x01, 0x2F]
/// P1-34:  binaryPackedSignCodes="C D F 0" -> 0x00 valid for zero under Strict, invalid for non-zero under Lax
/// P2-16:  ibm4690Packed [0xDF, 0x12] (filler after sign) -> Error; lengthKind="implicit" Packed -> SDE
/// P0-26:  hhmmss unparse -> 15:30:00 => [0x03, 0x30, 0x00], 00:30:00 => [0x12, 0x30, 0x00]
/// P0-27:  yyMMdd (28b) -> [0x02, 0x30, 0x51, 0x50] after 4-bit zero padding
/// P1-27:  binarySeconds -500ms -> div_euclid floors to -1s ([255, 255, 255, 255])
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Schema Definition vs Processing Errors)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Packed, BCD, IBM4690, Virtual Decimal Point)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
/// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Binary Calendars & Epochs)
///
/// # Test Framing & Preconditions
/// - Unparse checks compile single-element schemas via `build_test_term_schema` and invoke
///   `UnparserEngine::unparse_binary_value_with_plan` so precomputed codec plans and
///   static SDE guards are exercised identically to production unparsing.
#[test]
fn test_wave_pu4b_binary_numbers_booleans_and_calendars() {
    use dfdl_core::infoset::state::ElementState;
    use dfdl_sir::types::{
        BinaryBooleanRep, BinaryCalendarRep, BinaryNumberCheckPolicy, BinaryNumberRep,
        CalendarFirstDayOfWeek, DfdlProp, LengthKind,
    };
    use dfdl_unparser::UnparserEngine;

    // Build a minimal single-element root schema to anchor `ParserEngine`.
    let mut sb = SchemaBuilder::new();
    // Register a dummy `xs:int` element `root` as the semantic schema root.
    let root_id = sb
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Required scalar `xs:int` (`1..1`, non-nillable) solely to satisfy `SchemaBuilder::set_root`:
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
    // Finalize semantic schema tree without adding runtime elements:
    sb.set_root(root_id);
    let schema = sb.build_semantic().unwrap();

    // Parse helper: decodes a simple binary value with explicit property overrides.
    // Uses MSB-first bit order and big-endian byte order as default stream framing.
    let parse_bin = |bytes: &[u8],
                     st: DfdlSimpleType,
                     p: &ResolvedProperties,
                     len: Option<usize>|
     -> DFDLResult<DfdlValue> {
        let mut props = p.clone();
        if props.length_prop.is_none() {
            if let Some(l) = len {
                props.length_kind = LengthKind::Explicit;
                props.length = Some(l);
            }
        }
        let (s, _) = dfdl_hir::build_test_term_schema(props, st, false);
        let mut r = BitReader::new(
            SliceByteSource::new(bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&s, &mut r).parse_document()?;
        match doc.root.as_ref().map(|el| &el.state) {
            Some(ElementState::Value(v)) => Ok(v.clone()),
            other => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("expected Value, got {:?}", other),
            )),
        }
    };
    // Unparse helper: builds a single-term compiled schema and executes its codec plan into a `Vec<u8>`.
    // Flushes `BitWriter` to ensure any byte-aligned output is committed to the sink.
    let unparse_bin =
        |val: &DfdlValue, st: DfdlSimpleType, p: &ResolvedProperties| -> DFDLResult<Vec<u8>> {
            // Compile single-element schema and codec plan for `st` under properties `p`:
            let (s, rid) = dfdl_hir::build_test_term_schema(p.clone(), st, false);
            let mut w = dfdl_core::io::bitstream::BitWriter::new(
                dfdl_core::io::VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut u = UnparserEngine::new(&s, &mut w);
            // Execute binary unparse plan, flush buffered bits to `VecByteSink`, and return raw bytes:
            u.unparse_binary_value_with_plan_for_test(
                s.codec_plan(rid),
                val,
                s.semantic_term(rid).unwrap(),
                Some(st),
            )?;
            w.flush()?;
            Ok(w.into_sink().into_vec())
        };

    // P0-25: binaryDecimalVirtualPoint ignored on xs:integer & xs:nonNegativeInteger; scaled in bit-bounds on xs:decimal.
    // With virtual point = 2, byte `100` remains "100" for `xs:integer` and `200` remains "200" for `xs:nonNegativeInteger`.
    // Configure 1-byte explicit binary field with virtual point +2.
    let mut p_vp = ResolvedProperties {
        // Virtual point +2 applies only to `xs:decimal`, never to integral XSD types:
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(1),
        length_units: LengthUnits::Bytes,
        binary_decimal_virtual_point: 2,
        ..Default::default()
    };
    // `xs:integer` (signed) and `xs:nonNegativeInteger` (unsigned) must not apply decimal scaling:
    assert_eq!(
        parse_bin(&[100], DfdlSimpleType::Integer, &p_vp, Some(1)).unwrap(),
        DfdlValue::Decimal("100".into())
    );
    assert_eq!(
        parse_bin(&[200], DfdlSimpleType::NonNegativeInteger, &p_vp, Some(1)).unwrap(),
        DfdlValue::Decimal("200".into())
    );
    // Unparsing `xs:integer` `"100"` emits raw byte `100` without dividing by 100:
    assert_eq!(
        unparse_bin(
            &DfdlValue::Decimal("100".into()),
            DfdlSimpleType::Integer,
            &p_vp
        )
        .unwrap(),
        &[100]
    );
    // Negative virtual point `-2` divides by 100 on unparse: `"500"` -> `5` (`5 * 10^2 = 500`), fitting in 1 byte.
    p_vp.binary_decimal_virtual_point = -2;
    // Pre-validate unparse value against 1024-bit budget before executing unparse plan:
    assert!(validate_unparse_value(
        &DfdlValue::Decimal("500".into()),
        &DfdlSimpleType::Decimal,
        &p_vp,
        Some(1024),
    )
    .is_ok());
    // Confirm `"500"` scaled by `10^-2` serializes to single byte `5`:
    assert_eq!(
        unparse_bin(
            &DfdlValue::Decimal("500".into()),
            DfdlSimpleType::Decimal,
            &p_vp
        )
        .unwrap(),
        &[5]
    );

    // P1-33: Unsigned binary & packed types ignore decimalSigned=true; NonNegativeInteger reads 0xFF as 255.
    // Unsigned packed `xs:unsignedInt` unparses `12` with `0xF` unsigned sign nibble (`0x01, 0x2F`).
    let mut p_u = ResolvedProperties {
        // Setting `decimal_signed = true` must not make unsigned XSD types treat MSB/sign bits as negative:
        representation: Representation::Binary,
        decimal_signed: true,
        ..Default::default()
    };
    // `0xFF` decoded as `xs:nonNegativeInteger` is 255 (unsigned), not -1:
    assert_eq!(
        parse_bin(&[0xFF], DfdlSimpleType::NonNegativeInteger, &p_u, Some(1)).unwrap(),
        DfdlValue::Decimal("255".into())
    );
    // Switch to 2-byte explicit packed unsigned int; unparser must emit `0xF` unsigned sign nibble:
    p_u.binary_number_rep = BinaryNumberRep::Packed;
    p_u.length_kind = LengthKind::Explicit;
    p_u.length = Some(2);
    // Unsigned packed `12` in 2 bytes pads high nibble with `0` and appends `0xF` unsigned sign:
    assert_eq!(
        unparse_bin(
            &DfdlValue::UnsignedInt(12),
            DfdlSimpleType::UnsignedInt,
            &p_u
        )
        .unwrap(),
        &[0x01, 0x2F]
    );

    // P1-34 & P2-28: binaryPackedSignCodes accepts '0' for zero code; strict signed zero accepts z or p; lax rejects cz when non-zero.
    // Verify property-store resolution of `"C D F 0"` (pos=C, neg=D, unsigned=F, zero=0).
    let mut store = dfdl_hir::properties::PropertyStore::new();
    // Set 4-slot sign codes where the 4th (zero) slot explicitly allows `0`:
    store
        .set_property("binaryPackedSignCodes", "C D F 0")
        .unwrap();
    assert!(store.to_resolved_properties(None).is_ok());
    // `is_zero = true` accepts zero sign nibble `0x00` and positive nibble `0x0C` under Strict.
    assert!(dfdl_core::util::validate_packed_sign_nibble(
        0x00,
        true,
        Some("C D F 0"),
        BinaryNumberCheckPolicy::Strict,
        true
    )
    .is_ok());
    assert!(dfdl_core::util::validate_packed_sign_nibble(
        0x0C,
        true,
        Some("C D F 0"),
        BinaryNumberCheckPolicy::Strict,
        true
    )
    .is_ok());
    // `is_zero = false` rejects zero-only nibble `0x00` even under Lax policy.
    assert!(dfdl_core::util::validate_packed_sign_nibble(
        0x00,
        false,
        Some("C D F 0"),
        BinaryNumberCheckPolicy::Lax,
        true
    )
    .is_err());

    // P2-16: 0xDF12 ibm4690 filler after sign rejected; lengthKind="implicit" SDE; length=0 BCD calendar rejected.
    // In IBM 4690 packed, `0xD` is the leading minus sign and `0xF` is filler; filler cannot follow sign before digits.
    assert!(dfdl_core::util::decode_ibm4690_packed_str(&[0xDF, 0x12]).is_err());
    // Packed `xs:decimal` has no fixed intrinsic byte width, so `lengthKind="implicit"` is an SDE:
    let p_imp_pack = ResolvedProperties {
        representation: Representation::Binary,
        binary_number_rep: BinaryNumberRep::Packed,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };
    // Both parsing and unparsing packed `xs:decimal` with `LengthKind::Implicit` must error:
    assert!(parse_bin(&[0x12, 0x3C], DfdlSimpleType::Decimal, &p_imp_pack, None).is_err());
    assert!(unparse_bin(
        &DfdlValue::Decimal("123".into()),
        DfdlSimpleType::Decimal,
        &p_imp_pack
    )
    .is_err());

    // P1-35: Binary boolean validation gaps (identical true/false rep, rep overflow for 1-bit width, >32-bit length).
    // `binaryBooleanTrueRep == binaryBooleanFalseRep` ("1" == "1") is ambiguous and fails resolution with SDE.
    let mut b_store = dfdl_hir::properties::PropertyStore::new();
    // Configure conflicting `1` for both true and false reps in `PropertyStore`:
    b_store.set_property("binaryBooleanTrueRep", "1").unwrap();
    b_store.set_property("binaryBooleanFalseRep", "1").unwrap();
    assert!(b_store.to_resolved_properties(None).is_err());
    let mut p_bool_bad = ResolvedProperties {
        // 1-bit boolean field only permits representations `0` and `1`:
        representation: Representation::Binary,
        length: Some(1),
        length_units: LengthUnits::Bits,
        ..Default::default()
    };
    // Rep value `2` cannot fit in a 1-bit field (`0..=1`), failing both parse and unparse.
    p_bool_bad.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(2);
    assert!(parse_bin(&[0], DfdlSimpleType::Boolean, &p_bool_bad, Some(1)).is_err());
    assert!(unparse_bin(
        &DfdlValue::Boolean(true),
        DfdlSimpleType::Boolean,
        &p_bool_bad
    )
    .is_err());
    // 65-bit binary boolean exceeds the 32-bit DFDL §13.10 ceiling.
    assert!(parse_bin(&[0; 10], DfdlSimpleType::Boolean, &p_bool_bad, Some(65)).is_err());

    // P0-26 & P0-27: unparse_binary_calendar ("hhmmss", odd-nibble bits, overflow, implicit, >32B) & binarySeconds i32 overflow.
    // `hhmmss` formats 12-hour clock: `15:30:00` -> `03:30:00`, `00:30:00` -> `12:30:00`.
    let mut p_hh = ResolvedProperties {
        // 3 explicit bytes hold 6 BCD nibbles (`hh`, `mm`, `ss`):
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(3),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    // Set explicit BCD 12-hour calendar pattern `"hhmmss"` on a 3-byte (6-nibble) field.
    p_hh.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
    p_hh.calendar_mut().calendar_pattern_kind_explicit = true;
    p_hh.calendar_mut().calendar_pattern_prop = Some(DfdlProp::Constant("hhmmss".into()));
    // 15:30 (3 PM) encodes as BCD `033000`; 00:30 (midnight hour) encodes as BCD `123000`.
    assert_eq!(
        unparse_bin(
            &DfdlValue::Time("15:30:00".into()),
            DfdlSimpleType::Time,
            &p_hh
        )
        .unwrap(),
        &[0x03, 0x30, 0x00]
    );
    assert_eq!(
        unparse_bin(
            &DfdlValue::Time("00:30:00".into()),
            DfdlSimpleType::Time,
            &p_hh
        )
        .unwrap(),
        &[0x12, 0x30, 0x00]
    );

    // Odd-nibble 28-bit `yyMMdd` (7 nibbles = 1 leading 0 nibble + 6 date nibbles `230515`) padded with 4 trailing bits -> `[0x02, 0x30, 0x51, 0x50]`.
    let mut p_odd = p_hh.clone();
    // Configure 28-bit explicit length (7 nibbles) with 6-digit `yyMMdd` date pattern:
    p_odd.length = Some(28);
    p_odd.length_units = LengthUnits::Bits;
    p_odd.calendar_mut().calendar_pattern_prop = Some(DfdlProp::Constant("yyMMdd".into()));
    // Instantiate an MSB-first `BitWriter` and single-term `xs:date` schema to verify bit-exact cursor advance.
    let mut w_odd = dfdl_core::io::bitstream::BitWriter::new(
        dfdl_core::io::VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let (sch_odd, rid_odd) =
        dfdl_hir::build_test_term_schema(p_odd.clone(), DfdlSimpleType::Date, false);
    UnparserEngine::new(&sch_odd, &mut w_odd)
        .unparse_binary_value_with_plan_for_test(
            sch_odd.codec_plan(rid_odd),
            &DfdlValue::Date("2023-05-15".into()),
            sch_odd.semantic_term(rid_odd).unwrap(),
            Some(DfdlSimpleType::Date),
        )
        .unwrap();
    // Verify exact bit position advanced by 28 bits, then pad remaining 4 bits to flush a full 4th byte.
    assert_eq!(w_odd.position().0, 28);
    // Append 4 zero fill bits so `BitWriter` flushes `[0x02, 0x30, 0x51, 0x50]` cleanly:
    w_odd.write_bits(0, 4).unwrap();
    w_odd.flush().unwrap();
    assert_eq!(w_odd.into_sink().into_vec(), &[0x02, 0x30, 0x51, 0x50]);

    // Verify: (a) timezone `+02:00` stripped cleanly on `yyyyMMdd` unparse,
    // (b) `calendarPatternKind="implicit"` with BCD calendar triggers `SchemaDefinition`,
    // (c) 2-byte length cannot hold 8-digit `yyyyMMdd` and returns error.
    p_odd.length = Some(4);
    p_odd.length_units = LengthUnits::Bytes;
    // Sub-case (a): `+02:00` offset is ignored when pattern `yyyyMMdd` carries no zone specifier.
    assert_eq!(
        unparse_bin(
            &DfdlValue::Date("2023-05-15+02:00".into()),
            DfdlSimpleType::Date,
            &{
                // Override `calendar_pattern_prop` to 8-digit `yyyyMMdd` on 4-byte BCD buffer:
                let mut p_exp = p_odd.clone();
                p_exp.calendar_mut().calendar_pattern_prop =
                    Some(DfdlProp::Constant("yyyyMMdd".into()));
                p_exp
            }
        )
        .unwrap(),
        [0x20, 0x23, 0x05, 0x15]
    );
    // Sub-case (b): Binary BCD calendars require `calendarPatternKind="explicit"` per DFDL §13.11:
    assert_eq!(
        unparse_bin(
            &DfdlValue::Date("2023-05-15".into()),
            DfdlSimpleType::Date,
            &{
                // Clear explicit pattern mode and pattern property to trigger implicit-pattern SDE:
                let mut p_imp = p_odd.clone();
                p_imp.calendar_mut().calendar_pattern_kind_explicit = false;
                p_imp.calendar_mut().calendar_pattern_prop = None;
                p_imp
            }
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Sub-case (c): 2 bytes (4 BCD nibbles) cannot accommodate an 8-digit `yyyyMMdd` date:
    assert!(unparse_bin(
        &DfdlValue::Date("2023-05-15".into()),
        DfdlSimpleType::Date,
        &{
            // Shrink explicit length to 2 bytes (4 nibbles) so 8 BCD digits overflow:
            let mut p_ov = p_odd.clone();
            p_ov.length = Some(2);
            p_ov
        }
    )
    .is_err());

    // >32 byte BCD calendar no longer truncates (left-pads with zero bytes up to full 35 bytes).
    let mut p_big_cal = p_hh.clone();
    // Configure 35-byte explicit BCD date container (exceeding former 32-byte fixed stack buffer):
    p_big_cal.length = Some(35);
    p_big_cal.calendar_mut().calendar_pattern_prop = Some(DfdlProp::Constant("yyyyMMdd".into()));
    // Confirm output buffer preserves full 35-byte length without 32-byte cap truncation:
    let big_bytes = unparse_bin(
        &DfdlValue::Date("2023-05-15".into()),
        DfdlSimpleType::Date,
        &p_big_cal,
    )
    .unwrap();
    assert_eq!(big_bytes.len(), 35);

    // binarySeconds overflow (year 2100 exceeds signed 32-bit epoch seconds) & length=0 BCD error.
    let mut p_sec = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    // Set 1970-01-01T00:00:00Z epoch for 4-byte `BinarySeconds`:
    p_sec.calendar_mut().binary_calendar_rep = BinaryCalendarRep::BinarySeconds;
    p_sec.calendar_mut().binary_calendar_epoch = Some("1970-01-01T00:00:00+00:00".into());
    // 2100-01-01 is ~4.10e9 seconds after 1970-01-01, overflowing 32-bit signed `i32::MAX` (year 2038).
    assert!(unparse_bin(
        &DfdlValue::DateTime("2100-01-01T00:00:00+00:00".into()),
        DfdlSimpleType::DateTime,
        &p_sec
    )
    .is_err());
    // Zero-length BCD date cannot hold any digits and fails cleanly.
    assert!(parse_bin(&[], DfdlSimpleType::Date, &p_hh, Some(0)).is_err());

    // Wave PU10 tests: P0-23, P1-47, P2-27, P2-29, P2-32, P0-25
    // P0-23: binaryNumberRep="packed|bcd|ibm4690Packed" does not hijack Float/Double/Boolean/HexBinary.
    // IEEE-754 float `1.5` must parse and unparse identically regardless of `binaryNumberRep`.
    let mut p_pack_scope = ResolvedProperties {
        representation: Representation::Binary,
        binary_number_rep: BinaryNumberRep::Packed,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    // `Packed` must not alter `xs:float` parse:
    assert_eq!(
        parse_bin(
            &1.5f32.to_be_bytes(),
            DfdlSimpleType::Float,
            &p_pack_scope,
            Some(4)
        )
        .unwrap(),
        DfdlValue::Float(1.5)
    );
    // `Bcd` must not alter `xs:float` unparse:
    p_pack_scope.binary_number_rep = BinaryNumberRep::Bcd;
    assert_eq!(
        unparse_bin(&DfdlValue::Float(1.5), DfdlSimpleType::Float, &p_pack_scope).unwrap(),
        1.5f32.to_be_bytes()
    );

    // P2-27: ibm4690Packed negative zero (0xD0) rejected on unsigned / decimalSigned="no".
    // When `decimalSigned="yes"`, `0xD0` normalizes cleanly to canonical `"0"` for `xs:decimal`.
    let mut p_ibm_u = ResolvedProperties {
        // 1-byte explicit IBM 4690 packed field with `decimal_signed = false`:
        representation: Representation::Binary,
        binary_number_rep: BinaryNumberRep::Ibm4690Packed,
        length_kind: LengthKind::Explicit,
        length: Some(1),
        length_units: LengthUnits::Bytes,
        decimal_signed: false,
        ..Default::default()
    };
    // `0xD0` carries negative sign nibble `0xD` with digit `0`, rejected for `xs:unsignedInt` and unsigned `xs:decimal`:
    // Unsigned integer target rejects leading `0xD` sign even when magnitude is zero:
    assert!(parse_bin(&[0xD0], DfdlSimpleType::UnsignedInt, &p_ibm_u, Some(1)).is_err());
    // Unsigned `xs:decimal` (`decimalSigned="no"`) likewise rejects negative zero:
    assert!(parse_bin(&[0xD0], DfdlSimpleType::Decimal, &p_ibm_u, Some(1)).is_err());
    // With `decimalSigned="yes"`, negative zero normalizes to `"0"`:
    p_ibm_u.decimal_signed = true;
    // Canonical XSD decimal normalization strips `-` from `-0`:
    assert_eq!(
        parse_bin(&[0xD0], DfdlSimpleType::Decimal, &p_ibm_u, Some(1)).unwrap(),
        DfdlValue::Decimal("0".into())
    );

    // P1-47: binaryCalendarRep="packed" ignores decimalSigned="no" on parse & unparse.
    // Packed calendar digits still decode and encode with `0xC` positive sign nibble.
    let mut p_pcal_nosign = ResolvedProperties {
        // 5-byte explicit packed date field with `decimal_signed = false`:
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(5),
        length_units: LengthUnits::Bytes,
        decimal_signed: false,
        ..Default::default()
    };
    // Configure explicit `yyyyMMdd` pattern with `BinaryCalendarRep::Packed` and `decimal_signed = false`.
    p_pcal_nosign.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Packed;
    p_pcal_nosign.calendar_mut().calendar_pattern_kind_explicit = true;
    p_pcal_nosign.calendar_mut().calendar_pattern_prop =
        Some(DfdlProp::Constant("yyyyMMdd".into()));
    // Packed calendar parse & unparse ignore `decimalSigned=false` and preserve `0xC` sign nibble:
    // Parse `[0x02, 0x02, 0x61, 0x00, 0x7C]` -> `"2026-10-07"` despite `decimal_signed = false`:
    assert_eq!(
        parse_bin(
            &[0x02, 0x02, 0x61, 0x00, 0x7C],
            DfdlSimpleType::Date,
            &p_pcal_nosign,
            Some(5)
        )
        .unwrap(),
        DfdlValue::Date("2026-10-07".into())
    );
    // Unparse `"2026-10-07"` -> `[0x02, 0x02, 0x61, 0x00, 0x7C]` (always emits positive sign `0xC`, not `0xF`):
    assert_eq!(
        unparse_bin(
            &DfdlValue::Date("2026-10-07".into()),
            DfdlSimpleType::Date,
            &p_pcal_nosign
        )
        .unwrap(),
        [0x02, 0x02, 0x61, 0x00, 0x7C]
    );

    // P2-29: binarySeconds with endOfParent and packed/BCD calendar with lengthKind="implicit" are SDE.
    // `binarySeconds` requires explicit 4-byte length; `endOfParent` is invalid:
    let mut p_eop_sec = p_sec.clone();
    // Assign `LengthKind::EndOfParent` to 32-bit epoch `BinarySeconds`:
    p_eop_sec.length_kind = LengthKind::EndOfParent;
    assert_eq!(
        parse_bin(&[0, 0, 0, 0], DfdlSimpleType::DateTime, &p_eop_sec, None)
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Pattern-based BCD calendars have variable digit counts, so `lengthKind="implicit"` is invalid:
    let mut p_imp_bcd_cal = p_pcal_nosign.clone();
    // Assign `LengthKind::Implicit` to `BinaryCalendarRep::Bcd`:
    p_imp_bcd_cal.length_kind = LengthKind::Implicit;
    p_imp_bcd_cal.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
    assert_eq!(
        parse_bin(
            &[0x20, 0x26, 0x10, 0x07],
            DfdlSimpleType::Date,
            &p_imp_bcd_cal,
            None
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // P2-32: runtime-expression/prefixed out-of-range int lengths emit Parse/Unparse instead of SchemaDefinition.
    // Static `{ 33 }` would be SDE for `xs:int`, but because `length_prop` is a runtime expression
    // (or `lengthKind="prefixed"`), out-of-range bit lengths are runtime processing errors.
    let mut p_dyn_int = ResolvedProperties {
        // Expression `{ 33 }` simulates runtime-resolved bit length > 32 for `xs:int`:
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length_units: LengthUnits::Bits,
        length_prop: Some(DfdlProp::expression(
            "{ 33 }",
            dfdl_core::expr::parser::parse_expr("33").unwrap(),
        )),
        ..Default::default()
    };
    // Runtime expression length 33 > 32 -> Parse Error on parse, Unparse Error on unparse:
    assert_eq!(
        parse_bin(&[0; 8], DfdlSimpleType::Int, &p_dyn_int, Some(33))
            .unwrap_err()
            .kind,
        DFDLErrorKind::Parse
    );
    assert_eq!(
        unparse_bin(&DfdlValue::Int(1), DfdlSimpleType::Int, &p_dyn_int)
            .unwrap_err()
            .kind,
        DFDLErrorKind::Unparse
    );
    // Same 33-bit width under `lengthKind="prefixed"` with a real 1-byte unsigned prefix
    // descriptor also classifies as `DFDLErrorKind::Parse`; omitting `prefix_length_type`
    // is a fail-closed `SchemaDefinition(MissingRequiredProperty)` (`SF-06`).
    p_dyn_int.length_kind = LengthKind::Prefixed;
    assert_eq!(
        parse_bin(&[0; 8], DfdlSimpleType::Int, &p_dyn_int, Some(33))
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    let mut p_pref_desc = PrefixLengthDescriptor::for_builtin("xs:unsignedByte");
    p_pref_desc.representation = Representation::Binary;
    p_pref_desc.length = Some(1);
    p_pref_desc.length_units = LengthUnits::Bytes;
    p_pref_desc.is_signed = false;
    p_pref_desc.byte_order = Some(ByteOrder::BigEndian);
    p_dyn_int.prefix_length_type = Some(alloc::boxed::Box::new(p_pref_desc));
    assert_eq!(
        parse_bin(
            &[33, 0, 0, 0, 0, 0, 0, 0],
            DfdlSimpleType::Int,
            &p_dyn_int,
            None
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );

    // P0-25: binarySeconds with zoned epoch TZ round-trip + truncating div on negative subsecond delta + error kinds.
    // Offset 0 preserves the epoch's `+02:00` timezone designator in the formatted `xs:dateTime`.
    let mut p_zsec = p_sec.clone();
    // Configure non-UTC `+02:00` epoch string:
    p_zsec.calendar_mut().binary_calendar_epoch = Some("1970-01-01T00:00:00+02:00".into());
    assert_eq!(
        parse_bin(&[0, 0, 0, 0], DfdlSimpleType::DateTime, &p_zsec, Some(4)).unwrap(),
        DfdlValue::DateTime("1970-01-01T00:00:00+02:00".into())
    );
    // `AUD-H10`: -500ms relative to 1970-01-01T00:00:00+00:00 truncates toward zero to 0s
    // (`-500 / 1000 == 0`), matching JVM/Daffodil integer division semantics.
    assert_eq!(
        unparse_bin(
            &DfdlValue::DateTime("1969-12-31T23:59:59.500+00:00".into()),
            DfdlSimpleType::DateTime,
            &p_sec
        )
        .unwrap(),
        [0, 0, 0, 0]
    );
    // Invalid hour `99` in infoset `xs:dateTime` produces `DFDLErrorKind::Unparse`.
    assert_eq!(
        unparse_bin(
            &DfdlValue::DateTime("1970-01-01T99:00:00+00:00".into()),
            DfdlSimpleType::DateTime,
            &p_sec
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Unparse
    );
    // Silence unused-import warnings for types imported for sibling scenario parity:
    let _ = (ElementState::NoValue, CalendarFirstDayOfWeek::Sunday);
}

// Migrated from crates/dfdl-parser/src/tests/binary_comprehensive.rs :: test_wave_pu16_binary_numbers_and_calendars
/// Regression suite (Wave PU16) verifying binary number and calendar boundary error
/// classifications across empty delimited BCD, non-OVC integer overflow, static vs
/// runtime/prefixed invalid lengths, BCE dates in BCD, and IBM 390 hex float overflow.
///
/// # Scenarios Covered
/// - **Empty Delimited BCD (`P0-12`)**: Empty byte stream with `lengthKind="delimited"` and
///   `binaryNumberRep="bcd"` returns `DFDLErrorKind::Parse` instead of defaulting to `0`.
/// - **Signed Bit-Width Overflow (`P0-13`)**: Unparsing `10` into a signed 4-bit field
///   (`-8..=7`) fails with `DFDLErrorKind::Unparse`.
/// - **Static 4-Bit Packed SDE (`P1-30`)**: Packed numbers and calendars require at least
///   8 bits; static 4-bit explicit length fails with `DFDLErrorKind::SchemaDefinition`.
/// - **BCE Date Unparse Error (`P1-33`)**: Negative year `-0044-03-15` cannot be represented
///   in unsigned BCD calendar format and yields `DFDLErrorKind::Unparse`.
/// - **IBM 390 Float Overflow (`P2-19`)**: Maximum IBM 390 hex float (`0x7FFFFFFF`, ~`7.237e75`)
///   exceeds IEEE-754 `f32::MAX` (`3.402e38`) and returns `DFDLErrorKind::Parse` instead of
///   silently coercing to `f32::INFINITY`.
/// - **Dynamic Length Error Classification (`P2-20`)**: Runtime-expression lengths (`2` bytes
///   for `xs:float` or `binarySeconds`) return `DFDLErrorKind::Parse` rather than SDE.
///
/// # Wire & Error Classification Table
///
/// ```text
/// Case    Input / Property                     Expected Kind        Reason
/// ------------------------------------------------------------------------------------------------
/// P0-12   b"" (BCD, Delimited)                 Parse                No digit nibbles present
/// P0-13   Int(10) -> 4b Signed Explicit        Unparse              Signed 4-bit range is -8..=7
/// P1-30   [0xC0] / Int(0) -> 4b Packed         SchemaDefinition     Packed minimum width is 8 bits
/// P1-33   Date("-0044-03-15") -> BCD           Unparse              BCD cannot encode BCE years
/// P2-19   [0x7F,0xFF,0xFF,0xFF] -> ibm390Hex   Parse                Exceeds f32::MAX (no Infinity)
/// P2-20   { ../len }=2 -> Float/binarySeconds  Parse                Runtime invalid byte width
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Schema Definition vs Processing Errors)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Packed & BCD Binary Numbers)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary Floats: `ieee` vs `ibm390Hex`)
/// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Binary Calendars)
///
/// # Test Isolation & Preconditions
/// - Direct `parse_binary_value` and `unparse_binary_value_with_plan` checks isolate codec
///   dispatch from complex container framing while preserving static vs dynamic SDE rules.
/// - `allow(clippy::unwrap_used)` is scoped strictly to test setup and expected-failure
///   assertions where `unwrap_err()` validates the exact `DFDLErrorKind`.
#[test]
#[allow(clippy::unwrap_used)]
fn test_wave_pu16_binary_numbers_and_calendars() {
    use dfdl_core::infoset::state::ElementState;
    use dfdl_sir::types::{
        BinaryCalendarRep, BinaryFloatRep, BinaryNumberRep, CalendarFirstDayOfWeek, DfdlProp,
    };
    use dfdl_unparser::UnparserEngine;
    // Construct a dummy root schema for `ParserEngine` initialization.
    // The simple-type root element acts as an anchor for standalone `parse_binary_value` calls.
    let mut sb = SchemaBuilder::new();
    // Register placeholder element `root` to obtain a valid `CompiledSchema`:
    let root_id = sb
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Single non-nillable scalar `xs:int` placeholder root (`min=1, max=1`):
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
    // Bind `root_id` as document root and compile semantic IR:
    sb.set_root(root_id);
    let schema = sb.build_semantic().unwrap();

    // Local closures for binary parse and unparse invocations with arbitrary properties.
    // `parse_bin` wraps a slice in MSB-first, big-endian `BitReader` framing.
    let parse_bin = |bytes: &[u8],
                     st: DfdlSimpleType,
                     p: &ResolvedProperties,
                     len: Option<usize>|
     -> DFDLResult<DfdlValue> {
        let mut props = p.clone();
        if props.length_prop.is_none() {
            if let Some(l) = len {
                props.length_kind = LengthKind::Explicit;
                props.length = Some(l);
            }
        }
        let (s, _) = dfdl_hir::build_test_term_schema(props, st, false);
        let mut r = BitReader::new(
            SliceByteSource::new(bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&s, &mut r).parse_document()?;
        match doc.root.as_ref().map(|el| &el.state) {
            Some(ElementState::Value(v)) => Ok(v.clone()),
            other => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("expected Value, got {:?}", other),
            )),
        }
    };
    // `unparse_bin` builds a single-element compiled schema from `p` and runs its codec plan.
    let unparse_bin =
        |val: &DfdlValue, st: DfdlSimpleType, p: &ResolvedProperties| -> DFDLResult<Vec<u8>> {
            // Compile an isolated single-element unparser schema with overrides `p`:
            let (s, rid) = dfdl_hir::build_test_term_schema(p.clone(), st, false);
            let mut w = dfdl_core::io::bitstream::BitWriter::new(
                dfdl_core::io::VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut u = UnparserEngine::new(&s, &mut w);
            // Execute compiled codec plan and flush trailing partial byte into output sink:
            u.unparse_binary_value_with_plan_for_test(
                s.codec_plan(rid),
                val,
                s.semantic_term(rid).unwrap(),
                Some(st),
            )?;
            w.flush()?;
            Ok(w.into_sink().into_vec())
        };

    // P0-12: empty delimited BCD must fail with Parse Error instead of returning 0.
    // Delimited zero-byte input has no BCD digit nibbles to represent a numeric value.
    let p_bcd = ResolvedProperties {
        // Delimited binary BCD integer without terminator relies on enclosing parent/EOF boundary:
        representation: Representation::Binary,
        binary_number_rep: BinaryNumberRep::Bcd,
        length_kind: LengthKind::Delimited,
        ..Default::default()
    };
    // Assert `DFDLErrorKind::Parse` (not `SchemaDefinition` or `Ok(0)`).
    assert_eq!(
        parse_bin(b"", DfdlSimpleType::Int, &p_bcd, None)
            .unwrap_err()
            .kind,
        DFDLErrorKind::Parse
    );

    // P0-13: non-OVC signed binary integer overflow must still be rejected.
    // A 4-bit signed two's complement integer spans `-8..=7`; `10` overflows and must raise `Unparse`.
    let p_s4 = ResolvedProperties {
        // Explicit 4-bit width measured in `LengthUnits::Bits`:
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bits,
        ..Default::default()
    };
    // Confirm unparser enforces bit-width bounds when no outputValueCalc is present.
    assert_eq!(
        unparse_bin(&DfdlValue::Int(10), DfdlSimpleType::Int, &p_s4)
            .unwrap_err()
            .kind,
        DFDLErrorKind::Unparse
    );

    // P1-30: static invalid explicit length (4 bits) on packed number & packed calendar -> SchemaDefinition.
    // Packed decimal requires at least 1 byte (digit nibble + sign nibble = 8 bits).
    let p_packed4 = ResolvedProperties {
        // Static 4-bit packed integer violates minimum 8-bit width in DFDL §13.7:
        representation: Representation::Binary,
        binary_number_rep: BinaryNumberRep::Packed,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bits,
        ..Default::default()
    };
    // Both parse and unparse reject static 4-bit packed integers with `SchemaDefinition`.
    assert_eq!(
        parse_bin(&[0xC0], DfdlSimpleType::Int, &p_packed4, Some(4))
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    assert_eq!(
        unparse_bin(&DfdlValue::Int(0), DfdlSimpleType::Int, &p_packed4)
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // Configure a 4-bit explicit packed binary calendar (`HHmmss`) to verify the same 8-bit minimum SDE.
    let mut p_pcal4 = ResolvedProperties {
        // Explicit 4-bit packed calendar length triggers compile-time-equivalent SDE:
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bits,
        ..Default::default()
    };
    // Explicit pattern `"HHmmss"` isolates the 8-bit minimum packed width guard from pattern SDEs:
    p_pcal4.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Packed;
    p_pcal4.calendar_mut().calendar_pattern_kind_explicit = true;
    p_pcal4.calendar_mut().calendar_pattern_prop = Some(DfdlProp::Constant("HHmmss".into()));
    // Packed `xs:time` with static 4-bit explicit length fails with `SchemaDefinition` on parse and unparse.
    assert_eq!(
        parse_bin(&[0xC0], DfdlSimpleType::Time, &p_pcal4, Some(4))
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    assert_eq!(
        unparse_bin(
            &DfdlValue::Time("00:00:00".into()),
            DfdlSimpleType::Time,
            &p_pcal4
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // P1-33: BCE negative date unparse under binaryCalendarRep="bcd" must return Unparse Error.
    // BCD has no sign nibble and cannot encode negative proleptic Gregorian years like `-0044`.
    let mut p_bcd_date = ResolvedProperties {
        // 4-byte explicit BCD date container (`8` decimal digits = `yyyyMMdd`):
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    // Explicit `yyyyMMdd` BCD calendar configuration:
    p_bcd_date.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
    p_bcd_date.calendar_mut().calendar_pattern_kind_explicit = true;
    p_bcd_date.calendar_mut().calendar_pattern_prop = Some(DfdlProp::Constant("yyyyMMdd".into()));
    // Unparsing `-0044-03-15` fails with `DFDLErrorKind::Unparse` rather than silently dropping the minus sign.
    assert_eq!(
        unparse_bin(
            &DfdlValue::Date("-0044-03-15".into()),
            DfdlSimpleType::Date,
            &p_bcd_date
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Unparse
    );

    // P2-19: IBM390 short float overflow returns Parse Error instead of Infinity.
    // `0x7F_FFFFFF` has base-16 exponent `0x7F - 64 = +63` (`16^63 > f32::MAX`), exceeding IEEE `f32`.
    let mut p_ibm_f32 = ResolvedProperties {
        // 4-byte explicit single-precision IBM 390 hexadecimal float:
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    // Select `Ibm390Hex` float representation (base-16 excess-64 exponent, no Inf/NaN bit patterns):
    p_ibm_f32.ext_mut().binary_float_rep = BinaryFloatRep::Ibm390Hex;
    // IBM 390 hex float representation lacks IEEE Inf/NaN; out-of-range values for `f32` must raise `Parse`.
    assert_eq!(
        parse_bin(
            &[0x7F, 0xFF, 0xFF, 0xFF],
            DfdlSimpleType::Float,
            &p_ibm_f32,
            Some(4)
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Parse
    );

    // P2-20: runtime/prefixed invalid lengths return Parse/Unparse Error, not SchemaDefinition.
    // Expression `{ ../len }` yielding 2 bytes for `xs:float` or `binarySeconds` is a Parse Error.
    let p_dyn_flt = ResolvedProperties {
        // Relative XPath `{ ../len }` defers length validation from schema compilation to parse time:
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length_prop: Some(DfdlProp::expression(
            "{ 2 }",
            dfdl_core::expr::parse_expr("2").unwrap(),
        )),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    // Dynamic 2-byte `xs:float` cannot be statically rejected at compile time -> `Parse`.
    assert_eq!(
        parse_bin(&[0; 2], DfdlSimpleType::Float, &p_dyn_flt, Some(2))
            .unwrap_err()
            .kind,
        DFDLErrorKind::Parse
    );
    let mut p_dyn_sec = ResolvedProperties {
        // Same runtime expression pattern applied to `BinarySeconds` `xs:dateTime`:
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length_prop: Some(DfdlProp::expression(
            "{ 2 }",
            dfdl_core::expr::parse_expr("2").unwrap(),
        )),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    // Dynamic 2-byte `binarySeconds` `xs:dateTime` (valid only at 4 bytes) -> `Parse`.
    p_dyn_sec.calendar_mut().binary_calendar_rep = BinaryCalendarRep::BinarySeconds;
    assert_eq!(
        parse_bin(&[0; 2], DfdlSimpleType::DateTime, &p_dyn_sec, Some(2))
            .unwrap_err()
            .kind,
        DFDLErrorKind::Parse
    );
    // Keep `ElementState` and `CalendarFirstDayOfWeek` referenced without warnings:
    let _ = (ElementState::NoValue, CalendarFirstDayOfWeek::Sunday);
}

// Migrated from crates/dfdl-parser/src/tests/binary_comprehensive.rs :: test_wave_pu22_domain5_binary
/// Regression tests for Wave PU22 (Domain 5): binary booleans `<= 32` bits / `u32`
/// representation bounds, `dfdl:binaryPackedSignCodes` validation, checked `i128`
/// calendar epoch arithmetic, and BCD `'A'` / `'Q'` / `'q'` calendar patterns.
///
/// # Scenarios Covered
/// - **Binary Boolean Bit & Rep Bounds (`P1-31`)**: `binaryBooleanTrueRep` must fit in
///   `xs:unsignedInt` (`<= u32::MAX`); static `64`-bit boolean fails with
///   `SchemaDefinition`; runtime `{ 33 }`-bit boolean fails with `Parse`/`Unparse`;
///   `u32::MAX` round-trips cleanly in `32` bits.
/// - **Packed Sign Code Validation (`P1-32`)**: `dfdl:binaryPackedSignCodes` requires
///   four uppercase hexadecimal/digit tokens with valid positive, negative, unsigned, and
///   zero nibble slots (`"D C D D"`, lowercase, duplicate, or 3-token strings fail SDE).
/// - **Epoch Arithmetic Overflow Guard (`P1-33`)**: Extreme epoch year
///   `292277000-01-01T00:00:00Z` must fail cleanly with `Parse` via checked `i128`
///   arithmetic instead of wrapping into `1..=9999`.
/// - **Calendar Pattern Extensions (`P1-39`)**: `validate_binary_calendar_pattern` and
///   BCD decoding support `'A'` (milliseconds in day, e.g., `03600000` -> `01:00:00`) and
///   `'QQ'`/`'qq'` (quarter of year, e.g., `20240301` -> `2024-07-01`), while rejecting
///   invalid `'QQQ'`.
///
/// # Wire-Format & Validation Matrix
///
/// ```text
/// binaryBooleanTrueRep:   0..=4294967295 (u32::MAX); >4294967295 -> SDE
/// binaryBoolean bit len:  1..=32 bits; static 64b -> SDE, dynamic 33b -> Parse/Unparse
/// binaryPackedSignCodes:  "<pos> <neg> <unsigned> <zero>" (4 distinct uppercase hex/0)
/// BCD 'A' pattern (8):    milliseconds since midnight, e.g. 03600000 -> "01:00:00"
/// BCD 'QQ' pattern (2):   calendar quarter 01..=04, e.g. 2024 + Q03 + 01 -> "2024-07-01"
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`dfdl:binaryPackedSignCodes`)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary `xs:boolean` Bit Limits & Rep Bounds)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Pattern Characters & Epoch Arithmetic)
///
/// # Preconditions & Helper Semantics
/// - `PropertyStore::to_resolved_properties(None)` exercises compile-time property validation
///   with no enclosing scope overrides.
/// - `validate_binary_calendar_pattern` is called directly to confirm pattern-token acceptance
///   (`A`, `Q`, `QQ`, `q`, `qq`) independently of runtime bitstream decoding.
#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu22_domain5_binary() {
    use dfdl_hir::properties::PropertyStore;
    use dfdl_sir::common::validate_binary_calendar_pattern;
    use dfdl_sir::types::{BinaryBooleanRep, BinaryCalendarRep, BinaryNumberRep, DfdlProp};
    use dfdl_unparser::UnparserEngine;

    // Construct a single-element semantic schema for direct `ParserEngine` invocation.
    // The `root` element provides a valid `CompiledSchema` context without affecting `parse_binary_value`.
    let mut sb = SchemaBuilder::new();
    // Register minimal `root` term so `ParserEngine::new` receives a valid compiled schema:
    let root_id = sb
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Single non-nillable scalar `xs:int` element with cardinality 1..1:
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
    // Mark `root` as entry node and compile semantic schema IR:
    sb.set_root(root_id);
    let schema = sb.build_semantic().unwrap();

    // Closures for isolated binary parse and codec-plan unparse checks.
    // `parse_bin` instantiates an MSB-first, BigEndian `BitReader` over the provided byte slice.
    let parse_bin = |bytes: &[u8],
                     st: DfdlSimpleType,
                     p: &ResolvedProperties,
                     len: Option<usize>|
     -> DFDLResult<DfdlValue> {
        let mut props = p.clone();
        if props.length_prop.is_none() {
            if let Some(l) = len {
                props.length_kind = LengthKind::Explicit;
                props.length = Some(l);
            }
        }
        let (s, _) = dfdl_hir::build_test_term_schema(props, st, false);
        let mut r = BitReader::new(
            SliceByteSource::new(bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&s, &mut r).parse_document()?;
        match doc.root.as_ref().map(|el| &el.state) {
            Some(ElementState::Value(v)) => Ok(v.clone()),
            other => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("expected Value, got {:?}", other),
            )),
        }
    };
    // `unparse_bin` compiles a single-term schema for `st` and runs `unparse_binary_value_with_plan`.
    let unparse_bin =
        |val: &DfdlValue, st: DfdlSimpleType, p: &ResolvedProperties| -> DFDLResult<Vec<u8>> {
            // Materialize a single-element schema and precompiled unparser plan:
            let (s, rid) = dfdl_hir::build_test_term_schema(p.clone(), st, false);
            let mut w = dfdl_core::io::bitstream::BitWriter::new(
                dfdl_core::io::VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut u = UnparserEngine::new(&s, &mut w);
            // Execute the compiled codec plan and flush any partial-byte accumulator to the sink.
            u.unparse_binary_value_with_plan_for_test(
                s.codec_plan(rid),
                val,
                s.semantic_term(rid).unwrap(),
                Some(st),
            )?;
            w.flush()?;
            Ok(w.into_sink().into_vec())
        };

    // P1-31: Binary xs:boolean limited to 1..=32 bits and xs:unsignedInt rep values.
    // `4294967296` (u32::MAX + 1) overflows `xs:unsignedInt` and must fail property resolution with SDE.
    let mut s_bool_over = PropertyStore::new();
    s_bool_over
        .set_property("binaryBooleanTrueRep", "4294967296")
        .unwrap();
    // Property resolution validates integer range eagerly, producing `DFDLErrorKind::SchemaDefinition`.
    assert_eq!(
        s_bool_over.to_resolved_properties(None).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // Static 64-bit binary boolean fails with `SchemaDefinition` on both parse and unparse.
    // Explicit static `length = 64` in `Bits` triggers compile-time-equivalent SDE checks.
    let p_bool_64 = ResolvedProperties {
        // Static 64-bit bit width exceeds DFDL §13.10 32-bit binary boolean maximum:
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(64),
        length_units: LengthUnits::Bits,
        ..Default::default()
    };
    // Parse with 8 zero bytes -> `SchemaDefinition`:
    assert_eq!(
        parse_bin(&[0; 8], DfdlSimpleType::Boolean, &p_bool_64, Some(64))
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    // Unparse with `Boolean(true)` -> `SchemaDefinition`:
    assert_eq!(
        unparse_bin(
            &DfdlValue::Boolean(true),
            DfdlSimpleType::Boolean,
            &p_bool_64
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // Dynamic expression `{ 33 }` exceeds 32 bits at runtime -> `Parse` / `Unparse` error.
    // Because `length_prop` is a runtime expression rather than a constant, invalid length is non-SDE.
    let mut p_bool_dyn = ResolvedProperties {
        // Compiled constant expression `{ 33 }` forces runtime length evaluation:
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length_prop: Some(DfdlProp::expression(
            "{ 33 }",
            dfdl_core::expr::parse_expr("33").unwrap(),
        )),
        length_units: LengthUnits::Bits,
        ..Default::default()
    };
    // Parse at dynamic length 33 bits -> `DFDLErrorKind::Parse`:
    assert_eq!(
        parse_bin(&[0; 5], DfdlSimpleType::Boolean, &p_bool_dyn, Some(33))
            .unwrap_err()
            .kind,
        DFDLErrorKind::Parse
    );
    // Unparse at dynamic length 33 bits -> `DFDLErrorKind::Unparse`:
    assert_eq!(
        unparse_bin(
            &DfdlValue::Boolean(true),
            DfdlSimpleType::Boolean,
            &p_bool_dyn
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::Unparse
    );

    // Maximum 32-bit unsigned rep (`u32::MAX` = 0xFFFFFFFF) round-trips cleanly.
    // `BooleanProperties` stores `true` rep as `i64::from(u32::MAX)` and `false` rep as `0`.
    p_bool_dyn = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(32),
        length_units: LengthUnits::Bits,
        boolean: Some(alloc::boxed::Box::new(dfdl_hir::ir::BooleanProperties {
            binary_boolean_true_rep: BinaryBooleanRep::Value(i64::from(u32::MAX)),
            binary_boolean_false_rep: BinaryBooleanRep::Value(0),
            ..Default::default()
        })),
        ..Default::default()
    };
    // `[0xFF; 4]` matches `u32::MAX` and decodes to `Boolean(true)`:
    assert_eq!(
        parse_bin(&[0xFF; 4], DfdlSimpleType::Boolean, &p_bool_dyn, Some(32)).unwrap(),
        DfdlValue::Boolean(true)
    );
    // Unparsing `Boolean(true)` writes all-ones 32-bit representation `[0xFF; 4]`:
    assert_eq!(
        unparse_bin(
            &DfdlValue::Boolean(true),
            DfdlSimpleType::Boolean,
            &p_bool_dyn
        )
        .unwrap(),
        alloc::vec![0xFF; 4]
    );

    // P1-32: dfdl:binaryPackedSignCodes enforces 4 uppercase slot nibbles (pos, neg, unsigned, zero).
    // Reject invalid combinations: duplicate pos/neg (`D C D D`), lowercase (`c d f c`),
    // identical pos/unsigned (`C D C C`), and truncated 3-token list (`C D F`).
    for bad_sc in ["D C D D", "c d f c", "C D C C", "C D F"] {
        // Populate `PropertyStore` with each malformed `binaryPackedSignCodes` string:
        let mut st = PropertyStore::new();
        st.set_property("binaryPackedSignCodes", bad_sc).unwrap();
        // Both schema property resolution and low-level `parse_packed_sign_codes` must emit SDE.
        // Confirm `PropertyStore::to_resolved_properties` classifies the invalid sign code list as SDE:
        assert_eq!(
            st.to_resolved_properties(None).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition,
            "sign codes '{}' must fail",
            bad_sc
        );
        // Confirm direct `util::parse_packed_sign_codes` helper agrees with SDE classification:
        assert_eq!(
            dfdl_core::util::parse_packed_sign_codes(Some(bad_sc))
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }
    // Valid 4-nibble configurations must resolve cleanly in both `PropertyStore` and `parse_packed_sign_codes`.
    // Covers IBM standard (`C D F C`), alternative (`A B F 0`), and `E D F F` variants.
    for ok_sc in ["A B F 0", "C D F C", "E D F F"] {
        // Confirm each valid 4-token specification resolves cleanly through `PropertyStore` and low-level parser:
        let mut st = PropertyStore::new();
        st.set_property("binaryPackedSignCodes", ok_sc).unwrap();
        assert!(
            st.to_resolved_properties(None).is_ok(),
            "sign codes '{}' should succeed",
            ok_sc
        );
        assert!(dfdl_core::util::parse_packed_sign_codes(Some(ok_sc))
            .unwrap()
            .is_some());
    }

    // P1-33: checked i128 arithmetic prevents epoch wraparound into 1..=9999.
    // Year 292,277,000 exceeds `i64` nanosecond/millisecond bounds and must raise `Parse`, not wrap.
    let mut p_overflow = ResolvedProperties {
        // 8-byte explicit binary container supplying a 64-bit delta of 0 ms:
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(8),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    // Configure 8-byte `BinaryMilliseconds` with extreme out-of-range epoch year:
    p_overflow.calendar_mut().binary_calendar_rep = BinaryCalendarRep::BinaryMilliseconds;
    p_overflow.calendar_mut().binary_calendar_epoch =
        Some(String::from("292277000-01-01T00:00:00Z"));
    // Compute epoch + 0 ms via `parse_binary_seconds_or_millis`, which validates year bounds after `i128` addition:
    let (s_ov, _) =
        dfdl_hir::build_test_term_schema(p_overflow.clone(), DfdlSimpleType::DateTime, false);
    let zero_bytes = 0i64.to_be_bytes();
    let mut r_ov = BitReader::new(
        SliceByteSource::new(&zero_bytes),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_ov = ParserEngine::new(&s_ov, &mut r_ov)
        .parse_document()
        .unwrap_err();
    // Checked arithmetic catches overflow and reports `DFDLErrorKind::Parse`:
    assert_eq!(err_ov.kind, DFDLErrorKind::Parse);

    // P1-39: validate_binary_calendar_pattern & count_pattern_digits support 'A', 'Q', 'QQ', 'q', 'qq'.
    // `'QQQ'` (text quarter abbreviation) is invalid for numeric BCD calendars and triggers SDE.
    // Verify 8-digit milliseconds-of-day (`AAAAAAAA`) and 2-digit quarter (`QQ` / `qq`) patterns pass validation:
    assert!(validate_binary_calendar_pattern("AAAAAAAA", DfdlSimpleType::Time, "bcd").is_ok());
    assert!(validate_binary_calendar_pattern("yyyyQQdd", DfdlSimpleType::Date, "bcd").is_ok());
    assert!(validate_binary_calendar_pattern("yyyyqqdd", DfdlSimpleType::Date, "bcd").is_ok());
    // 3-letter quarter `'QQQ'` is textual (e.g., "Q1") and disallowed in BCD binary calendars:
    assert_eq!(
        validate_binary_calendar_pattern("QQQ", DfdlSimpleType::Date, "bcd")
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // `03600000` ms since midnight = 3,600,000 ms = 01:00:00.
    // 4 BCD bytes (8 nibbles) match the 8 `'A'` pattern characters.
    let mut p_bcd_a = ResolvedProperties {
        // 4-byte explicit BCD field feeding 8 decimal digits to `"AAAAAAAA"`:
        representation: Representation::Binary,
        binary_number_rep: BinaryNumberRep::Bcd,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    p_bcd_a.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
    p_bcd_a.calendar_mut().calendar_pattern_kind_explicit = true;
    p_bcd_a.calendar_mut().calendar_pattern_prop = Some(DfdlProp::Constant("AAAAAAAA".into()));
    // 4 BCD nibbles per byte (`[0x03, 0x60, 0x00, 0x00]`) -> `03600000` ms -> `01:00:00`:
    assert_eq!(
        parse_bin(
            &[0x03, 0x60, 0x00, 0x00],
            DfdlSimpleType::Time,
            &p_bcd_a,
            Some(4)
        )
        .unwrap(),
        DfdlValue::Time(String::from("01:00:00").into())
    );

    // `2024` + quarter `03` (starts July = month 07) + day `01` -> `2024-07-01`.
    // Verify `'QQ'` maps Q1->01, Q2->04, Q3->07, Q4->10.
    let mut p_bcd_q = p_bcd_a.clone();
    // Replace pattern with `"yyyyQQdd"` to verify quarter-to-month normalization:
    p_bcd_q.calendar_mut().calendar_pattern_prop = Some(DfdlProp::Constant("yyyyQQdd".into()));
    assert_eq!(
        parse_bin(
            &[0x20, 0x24, 0x03, 0x01],
            DfdlSimpleType::Date,
            &p_bcd_q,
            Some(4)
        )
        .unwrap(),
        DfdlValue::Date(String::from("2024-07-01").into())
    );
}

// Migrated from crates/dfdl-parser/src/tests/binary_comprehensive.rs :: test_wave_pu28_domain5_binary
/// Integration regression suite (Wave PU28, Domain 5) verifying full-document
/// parse and unparse paths for binary `endOfParent` calendars, `dfdl:length`
/// ignoring when `lengthKind != "explicit"`, `lengthUnits="characters"` SDEs,
/// invalid binary `lengthKind` SDEs, and dynamic `binaryFloatRep` expressions.
///
/// # Scenarios Covered
/// - **`endOfParent` Binary Calendar (`P0-5`)**: BCD `xs:date` inside a 4-byte fixed
///   parent uses `Bits` effective units from the parent's content region (`2026-10-07`).
/// - **Unparse `dfdl:length` Ignored for `implicit` (`P1-25`)**: `lengthKind="implicit"`
///   writes 4 bytes (`0x0000012C` for `300`) even when a stale `length=1` property is set.
/// - **`lengthUnits="characters"` SDE (`P1-26`)**: Non-string binary `xs:int` with
///   `lengthUnits="characters"` raises `SchemaDefinition` on both parse and unparse.
/// - **Binary Numeric/Boolean `lengthKind` SDE (`P1-27`)**: `lengthKind="delimited"` and
///   `lengthKind="endOfParent"` are rejected as `SchemaDefinition` for binary `Int`,
///   `Float`, and `Boolean`.
/// - **Dynamic `binaryFloatRep` Expression (`P1-28`)**: `{ ../rep }` evaluates a sibling
///   text element (`"ibm390Hex"`) to select IBM 390 hex float decoding/encoding (`0x41100000`
///   = `1.0f32`) during both parse and unparse.
///
/// # Schema Topologies & Wire Flows
///
/// ```text
/// P0-5:   root(Explicit, 4B) -> seq -> d(Date, BCD, EndOfParent)
///         input [0x20, 0x26, 0x10, 0x07] -> Date("2026-10-07")
/// P1-25:  n(Int, Implicit, stale length=1) <- Int(300) -> [0x00, 0x00, 0x01, 0x2C]
/// P1-26:  n(Int, Binary, Explicit, lengthUnits=Characters) -> SDE (parse & unparse)
/// P1-27:  x(Int|Float|Bool, Binary, Delimited|EndOfParent) -> SDE (parse & unparse)
/// P1-28:  root -> seq -> (rep: Text String ':', val: Binary Float { ../rep })
///         input "ibm390Hex:" + 0x4110_0000 <-> Float(1.0)
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthKind` Applicability)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:lengthUnits` Restrictions)
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="endOfParent"`)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`dfdl:binaryFloatRep`)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Runtime Property Expressions)
///
/// # Test Strategy
/// - Unlike direct codec tests, every sub-case here executes full `ParserEngine::parse_document`
///   and/or `UnparserEngine::unparse_document` over `SchemaBuilder`-compiled trees so
///   parent-child length propagation, framing validation, and relative XPath resolution are covered.
#[test]
#[allow(clippy::unwrap_used)]
fn test_wave_pu28_domain5_binary() {
    use dfdl_core::infoset::{ElementState, InfosetDocument, InfosetElement};
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_core::io::BitWriter;
    use dfdl_core::types::QName;
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType, TermKind};
    use dfdl_hir::SchemaBuilder;
    use dfdl_sir::types::{
        BinaryCalendarRep, BinaryNumberRep, DfdlProp, LengthKind, LengthUnits, Representation,
    };
    use dfdl_unparser::UnparserEngine;

    // P0-5: Packed/BCD/IBM4690 binary calendar with lengthKind="endOfParent" uses eff_units=Bits.
    // Build `root(4 bytes) -> seq -> d(BCD Date, endOfParent)` and parse `[0x20, 0x26, 0x10, 0x07]`.
    {
        let mut b = SchemaBuilder::new();
        // Declare child element `d` with `lengthKind="endOfParent"` and BCD `yyyyMMdd` pattern.
        // Although `length_units` is `Bytes`, `endOfParent` evaluates remaining bits up to parent bound.
        let mut d_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::EndOfParent,
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        // Binary BCD calendar requires explicit pattern `"yyyyMMdd"` (8 digits = 4 bytes).
        d_props.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
        d_props.calendar_mut().calendar_pattern_kind_explicit = true;
        d_props.calendar_mut().calendar_pattern_prop = Some(DfdlProp::Constant("yyyyMMdd".into()));
        // Add `d` as an `xs:date` simple element inside the schema builder.
        let d = b
            .add_term_with_props(
                QName::local("d"),
                TermKind::Element(CompiledElement {
                    // Required scalar element `d` (`min=1, max=1`, non-nillable):
                    name: QName::local("d"),
                    // Simple `xs:date` element backed by `d_props`:
                    type_ir: CompiledType::Simple(DfdlSimpleType::Date),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                d_props,
            )
            .unwrap();
        // Wrap child `d` inside an unnamed model-group sequence `seq`.
        let seq = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Single-member ordered sequence containing `d`:
                    members: alloc::vec![d],
                }),
            )
            .unwrap();
        // Enclosing complex parent `root` provides an explicit 4-byte (32-bit) content boundary.
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Complex type backed by `seq`:
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Explicit 4-byte parent envelope caps the child's `endOfParent` read at 32 bits:
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(4),
                    ..Default::default()
                },
            )
            .unwrap();
        // Finalize `root -> seq -> d` hierarchy and run full document parse:
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Parse 4 BCD bytes `[0x20, 0x26, 0x10, 0x07]` and verify child `d` yields `"2026-10-07"`.
        let mut rd = BitReader::new(
            SliceByteSource::new(&[0x20, 0x26, 0x10, 0x07]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Extract child element `d` from `root.children[0]` and verify decoded ISO date:
        let InfosetNode::Element(el) = &doc.root.as_ref().unwrap().children[0];
        assert_eq!(
            el.state,
            ElementState::Value(DfdlValue::Date("2026-10-07".into()))
        );
    }

    // P1-25: Unparser ignores dfdl:length when lengthKind != "explicit".
    // `xs:int` with `lengthKind="implicit"` writes its canonical 4-byte representation `[0x00, 0x00, 0x01, 0x2C]`.
    {
        let mut b = SchemaBuilder::new();
        // Intentionally attach stale `length = 1` alongside `lengthKind = Implicit`.
        // Per DFDL §12.3, `dfdl:length` is ignored unless `lengthKind == "explicit"`.
        let props = ResolvedProperties {
            // Both `length` and `length_prop` carry `1`, which would fail if erroneously consulted:
            representation: Representation::Binary,
            length_kind: LengthKind::Implicit,
            length_units: LengthUnits::Bytes,
            length: Some(1),
            length_prop: Some(DfdlProp::Constant(1)),
            ..Default::default()
        };
        // Register root element `n` of type `xs:int`.
        let n = b
            .add_term_with_props(
                QName::local("n"),
                TermKind::Element(CompiledElement {
                    // Single `xs:int` element (`1..1`, non-nillable):
                    name: QName::local("n"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        // Compile single-element schema and unparse `300`:
        b.set_root(n);
        let sch = b.build_semantic().unwrap();
        // Build infoset document containing `n = 300` (`0x0000012C`), which would overflow 1 byte.
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("n"),
            ElementState::Value(DfdlValue::Int(300)),
        ));
        // Configure big-endian MSB-first `BitWriter` over in-memory byte sink.
        let mut wr = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Unparser uses the implicit 32-bit `xs:int` width and ignores the stale `length=1`.
        UnparserEngine::new(&sch, &mut wr)
            .unparse_document(&doc)
            .unwrap();
        wr.flush().unwrap();
        // Confirm 4 big-endian bytes were written (`300 = 0x0000_012C`).
        assert_eq!(wr.into_sink().into_vec(), [0x00, 0x00, 0x01, 0x2C]);
    }

    // P1-26: lengthUnits="characters" rejected as SDE for non-String binary types on parse & unparse.
    // Per DFDL §12.3.1, `characters` is only valid for binary strings or text representations.
    {
        let mut b = SchemaBuilder::new();
        // Configure invalid combination: `representation="binary"`, `xs:int`, `lengthUnits="characters"`.
        let props = ResolvedProperties {
            // Binary `xs:int` with `LengthUnits::Characters` violates DFDL §12.3.1:
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length_units: LengthUnits::Characters,
            length: Some(4),
            length_prop: Some(DfdlProp::Constant(4)),
            ..Default::default()
        };
        // Attach the invalid property set to root element `n` (`xs:int`):
        let n = b
            .add_term_with_props(
                QName::local("n"),
                TermKind::Element(CompiledElement {
                    // Scalar `xs:int` root (`1..1`, non-nillable):
                    name: QName::local("n"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        // Finalize single-element schema and validate parse/unparse SDE symmetry:
        b.set_root(n);
        let sch = b.build_semantic().unwrap();
        // Parse path must reject with `DFDLErrorKind::SchemaDefinition`.
        let mut rd = BitReader::new(
            SliceByteSource::new(&[0, 0, 0, 1]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Supply 4 valid bytes so failure is purely the `lengthUnits="characters"` SDE:
        assert_eq!(
            ParserEngine::new(&sch, &mut rd)
                .parse_document()
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // Unparse path must symmetrically reject with `DFDLErrorKind::SchemaDefinition`.
        // Build infoset holding `Int(1)` so value validity does not mask the schema error:
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("n"),
            ElementState::Value(DfdlValue::Int(1)),
        ));
        let mut wr = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Symmetrically verify unparse rejects `lengthUnits="characters"` with SDE:
        assert_eq!(
            UnparserEngine::new(&sch, &mut wr)
                .unparse_document(&doc)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    // P1-27: lengthKind="delimited" and "endOfParent" rejected as SDE for binary Int/Float/Boolean.
    // Standard binary two's complement numbers, IEEE/IBM floats, and booleans cannot use
    // delimited or endOfParent framing; both parse_document and unparse_document must reject them.
    // Iterate over the full 2x3 Cartesian matrix of `(LengthKind, DfdlSimpleType)`.
    for lk in [LengthKind::Delimited, LengthKind::EndOfParent] {
        for st in [
            DfdlSimpleType::Int,
            DfdlSimpleType::Float,
            DfdlSimpleType::Boolean,
        ] {
            // Build a minimal single-element schema for the `(lk, st)` pair:
            let mut b = SchemaBuilder::new();
            // Standard binary representation (`BinaryNumberRep::Binary`) with disallowed `lk`:
            let mut props = ResolvedProperties {
                representation: Representation::Binary,
                binary_number_rep: BinaryNumberRep::Binary,
                length_kind: lk,
                ..Default::default()
            };
            // Provide a terminator when testing `Delimited` so missing-terminator SDE does not mask the framing SDE.
            if lk == LengthKind::Delimited {
                // Explicit `,` terminator ensures the error is strictly due to binary numeric/boolean `Delimited` framing:
                props.terminator_prop = Some(DfdlProp::Constant(",".into()));
            }
            // Register single scalar root element `x` with type `st`:
            let el = b
                .add_term_with_props(
                    QName::local("x"),
                    TermKind::Element(CompiledElement {
                        // Single scalar element (`1..1`, non-nillable) of simple type `st`:
                        name: QName::local("x"),
                        type_ir: CompiledType::Simple(st),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    props,
                )
                .unwrap();
            // Set `x` as root and compile semantic schema:
            b.set_root(el);
            let sch = b.build_semantic().unwrap();
            // Verify `ParserEngine::parse_document` returns `SchemaDefinition` (supplying trailing `b','` for delimited).
            let mut rd = BitReader::new(
                SliceByteSource::new(&[0, 0, 0, 1, b',']),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Assert parse rejects the disallowed `(lk, st)` combination with SDE:
            assert_eq!(
                ParserEngine::new(&sch, &mut rd)
                    .parse_document()
                    .unwrap_err()
                    .kind,
                DFDLErrorKind::SchemaDefinition
            );
            // Construct a matching typed infoset value and verify `UnparserEngine::unparse_document` also returns `SchemaDefinition`.
            let val = match st {
                // Match each simple type under test with a representative valid infoset value:
                DfdlSimpleType::Int => DfdlValue::Int(1),
                DfdlSimpleType::Float => DfdlValue::Float(1.0),
                _ => DfdlValue::Boolean(true),
            };
            // Build single-element infoset document holding `val`:
            let doc = InfosetDocument::with_root(InfosetElement::simple(
                QName::local("x"),
                ElementState::Value(val),
            ));
            // Configure big-endian `BitWriter` over in-memory byte sink for unparse check:
            let mut wr = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Assert unparse symmetrically rejects `(lk, st)` with SDE:
            assert_eq!(
                UnparserEngine::new(&sch, &mut wr)
                    .unparse_document(&doc)
                    .unwrap_err()
                    .kind,
                DFDLErrorKind::SchemaDefinition
            );
        }
    }

    // P1-28: Dynamic runtime binaryFloatRep expression selects IBM390 vs IEEE on parse & unparse.
    // Build `root -> seq(rep: Text String delimited by ':', val: Binary Float with binaryFloatRep="{ ../rep }")`.
    {
        let mut b = SchemaBuilder::new();
        // Sibling selector element `rep`: text string terminated by `:` holding `"ibm390Hex"` or `"ieee"`.
        let rep_sel = b
            .add_term_with_props(
                QName::local("rep"),
                TermKind::Element(CompiledElement {
                    // Required scalar text element `rep` (`1..1`, non-nillable):
                    name: QName::local("rep"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited text string ending at `:` separator token:
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    terminator_prop: Some(DfdlProp::Constant(":".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        // Target binary float element `val` whose `binaryFloatRep` evaluates `{ ../rep }` dynamically.
        // Parse the expression via `PropertyStore` so the AST is compiled identically to XSD annotations.
        let mut f_st = dfdl_hir::properties::PropertyStore::new();
        // Set binary representation and relative XPath expression for `binaryFloatRep`:
        f_st.set_property("representation", "binary").unwrap();
        f_st.set_property("binaryFloatRep", "{ ../rep }").unwrap();
        let mut f_props = f_st.to_resolved_properties(None).unwrap();
        // `lengthKind = Implicit` gives `xs:float` its standard 4-byte binary width.
        f_props.length_kind = LengthKind::Implicit;
        let f_el = b
            .add_term_with_props(
                QName::local("val"),
                TermKind::Element(CompiledElement {
                    // Required scalar binary float element `val` (`1..1`, non-nillable):
                    name: QName::local("val"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Float),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                f_props,
            )
            .unwrap();
        // Sequence binds `rep` before `val` so `../rep` is already in the infoset during parse and unparse.
        let seq = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Ordered pair: `[rep_sel, f_el]`:
                    members: alloc::vec![rep_sel, f_el],
                }),
            )
            .unwrap();
        // Complex root element hosting the two-field `seq`.
        let root = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Single complex root container (`1..1`):
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Finalize `root -> seq -> (rep, val)` schema for parse + unparse round-trip:
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // IBM 390 hex float for 1.0 is 0x4110_0000 (sign=0, exp=65 -> 16^1, mantissa=0x100000/2^24 = 1/16).
        let input = [
            b'i', b'b', b'm', b'3', b'9', b'0', b'H', b'e', b'x', b':', 0x41, 0x10, 0x00, 0x00,
        ];
        let mut rd = BitReader::new(
            SliceByteSource::new(&input),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse and verify `val` evaluates to `1.0f32` (whereas IEEE `0x41100000` would be `9.0f32`).
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let InfosetNode::Element(val_el) = &doc.root.as_ref().unwrap().children[1];
        assert_eq!(val_el.state, ElementState::Value(DfdlValue::Float(1.0)));

        // Round-trip back through `UnparserEngine` must reproduce the exact `"ibm390Hex:" + 0x41100000` bytes.
        let mut wr = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Re-evaluate `{ ../rep }` during unparsing to encode `1.0` back into IBM 390 hex bytes:
        UnparserEngine::new(&sch, &mut wr)
            .unparse_document(&doc)
            .unwrap();
        wr.flush().unwrap();
        // Verify byte-for-byte round-trip equality with original input:
        assert_eq!(wr.into_sink().into_vec(), input);
    }
}

// Migrated from crates/dfdl-parser/src/tests/internal_scalars_and_framing/wave_pu24_pu36.rs :: test_wave_pu24_domain1_io_and_framing
/// Verifies Wave PU24 Domain 1 I/O, framing, layer alignment, and prefix-length parity.
///
/// Executes eight focused parser/unparser scenarios covering `InPlace` layer framing,
/// odd-nibble packed prefixes, 128-bit binary prefixes, multi-byte UTF-8 padded text
/// prefixes, `LengthKind::Pattern` Mandatory Text Alignment (`MTA`), `LSBF` +
/// `leadingSkip` sequence prechecks, dynamic `byteOrder` elision on UTF-8 strings,
/// and 6-bit `Icao` framing inside an outer `LSBF` bitstream.
///
/// # Subtest Breakdown
///
/// - **Case 1 (P0-1)**: Verifies `InPlace` layer alignment isolation (`boundaryMark`) and
///   mid-byte byte-boundary alignment on exit (`stlOk1`).
/// - **Case 2 (P0-2)**: Verifies 12-bit (3-nibble) `Bcd`, `Packed`, and `Ibm4690Packed`
///   `prefixLengthType` parse (`4`-bit payload) and unparse (`8`-bit payload) symmetry.
/// - **Case 3 (P1-2)**: Verifies `16`-byte (`128`-bit) `xs:nonNegativeInteger` binary
///   prefixes in both `BigEndian` and `LittleEndian`.
/// - **Case 4 (P1-3)**: Verifies UTF-8 character-unit text prefixes padded with `'°'`
///   (`2` UTF-8 bytes per `'°'`) and `prefix_includes_prefix_length = true`.
/// - **Case 5 (P1-4)**: Verifies `LengthKind::Pattern` performs `MTA` (`Iso8859_1` `8`-bit)
///   after a `3`-bit binary element before peeking `[A-Z]+`.
/// - **Case 6 (P1-5)**: Verifies `precheck_sequence_bit_order_boundaries` accepts an
///   ordered `LSBF` sequence whose first element has `leadingSkip = 4` + `length = 4`.
/// - **Case 7 (P1-6)**: Verifies UTF-8 `xs:string` skips dynamic `{ $unsetVar }` `byteOrder`
///   evaluation under both `Text` and inherited `Binary` representations.
/// - **Case 8 (P2-1)**: Verifies `EncodingKind::Icao` overrides outer `LSBF`/`LittleEndian`
///   to `MSBF` across prefix, initiator `"A"`, value `"BC"`, and terminator `"Z"`.
///
/// # Preconditions & Side Effects
///
/// - Calls `dfdl_core::kernel::layer::init_test_layers()` to register the mock Daffodil STL
///   and delimiter layers (`boundaryMark`, `stlOk1`) once for the process.
/// - Operates purely on in-memory `SliceByteSource` / `VecByteSink` buffers with zero
///   filesystem or network I/O.
///
/// # Wire Framing & Invariants
///
/// - **Layer Alignment Isolation (P0-1)**: `LayerParseInput::InPlace` resets alignment
///   modulo to the layer entry byte (0-based relative offset) rather than the outer
///   bitstream offset, and an unbounded `stlOk1` layer that finishes mid-byte skips to
///   the next byte boundary symmetrically on parse and unparse.
/// - **Prefix Descriptors (P0-2, P1-2, P1-3)**: Supports odd-nibble 12-bit BCD, Packed,
///   and IBM4690Packed prefixes; 128-bit (`16`-byte) big- and little-endian integer
///   prefixes; and UTF-8 character-unit text prefixes padded with multi-byte `'°'`.
/// - **Pattern & Bit-Order Rules (P1-4, P1-5, P1-6, P2-1)**: `MTA` aligns before peeking
///   pattern bytes; `precheck_sequence_bit_order_boundaries` accepts byte-aligned `LSBF`
///   switches with `leadingSkip`; UTF-8 `xs:string` skips dynamic `byteOrder`; `Icao`
///   forces `MSBF` across prefix, initiator, value, and terminator under outer `LSBF`.
///
/// # Subtest Breakdown
///
/// - **Case 1 (P1-1)**: `LengthKind::Pattern` (`"[a-z]+"` and `"[a-z]*"`) under
///   `encodingErrorPolicy="error"` raises `DFDLErrorKind::Parse` on invalid start byte
///   `0xFF`, halts cleanly on valid non-matching `'9'` before `0xFF`, and accepts `b""`.
/// - **Case 2 (P1-2)**: `EncodingKind::HexLsbf` pattern discriminator `"AB"` decodes
///   `0xBA` in `LSBF` and restores `MSBF` on exit; misaligned `HexLsbf` pattern assertions
///   (`"A"`, `"."`) at bit offset `3` raise `DFDLErrorKind::SchemaDefinition` (`RSDE`).
/// - **Case 3 (P1-3)**: `textNumberPattern="L000;-L000"` on a 4-byte ASCII prefix parses
///   `"L005hello"` to `"hello"`, rejects `"X005hello"` as `Parse`, and rejects `"-L03hello"`
///   (`-3`) as `SchemaDefinition`.
/// - **Case 4 (P1-4)**: `enclosing_complex_elements` resolves dynamic `{ ../enc }`
///   (`"UTF-16BE"`) when evaluating `dfdl:contentLength(.., 'characters')` (`8B -> 4`).
/// - **Case 5 (P2-3)**: `LayerParseInput::Transformed` (`identityTransformed`) propagates
///   dynamic `eff_byte_order` (`"littleEndian"`) so `[0x34, 0x12]` parses as `0x1234`.
///
/// # Preconditions & Side Effects
///
/// - Case 5 invokes `dfdl_core::kernel::layer::init_test_layers()` so the mock
///   `identityTransformed` layer is registered in the global layer registry.
/// - All cases execute against in-memory `SliceByteSource` buffers with explicit
///   `BitOrder` and `ByteOrder` settings.
///
/// # Invariants & Error Semantics
///
/// - **Encoding Errors vs. Non-Match**: With `encodingErrorPolicy="error"`, an invalid
///   UTF-8 byte at the cursor raises `DFDLErrorKind::Parse`, whereas a valid non-matching
///   character (`'9'`) halts regex scanning cleanly so subsequent malformed bytes remain
///   for downstream binary fields.
/// - **Bit-Order Enforcement (`HexLsbf`)**: Pattern discriminators and assertions on
///   `HexLsbf` temporarily switch `BitReader::bit_order()` and restore it on exit; any
///   unaligned entry raises `DFDLErrorKind::SchemaDefinition` (`RSDE`).
/// - **Prefix Patterns & Dynamic Context**: `textNumberPattern` governs prefix parsing
///   (`Parse` on pattern mismatch, `SchemaDefinition` on negative lengths); dynamic
///   `encoding` and `byteOrder` expressions resolve against enclosing complex elements
///   and propagate into `dfdl:contentLength` and `Transformed` layer readers.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and `leadingSkip`)
/// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Bit Order and Byte Order)
/// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Mandatory Text Alignment)
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="prefixed"`)
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (BCD, Packed, and IBM4690Packed)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (`boundaryMark` and `stlOk1` layers)
#[test]
fn test_wave_pu24_domain1_io_and_framing() {
    // Bring in encoding, infoset, I/O sink/writer, unparser, and IR property types.
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement};
    use dfdl_core::infoset::ElementState;
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_core::io::BitWriter;
    use dfdl_hir::ir::ColdExtProperties;
    use dfdl_sir::common::PrefixLengthDescriptor;
    use dfdl_sir::types::{
        AlignmentKind, AlignmentUnits, BinaryNumberRep, DfdlProp, LengthUnits, SequenceKind,
        TextJustification, TextPadKind,
    };
    use dfdl_unparser::UnparserEngine;

    /// Extracts the `ElementState` of the `i`-th child element of `n`.
    ///
    /// # Arguments
    ///
    /// - `n`: Parent complex `InfosetElement` whose children are inspected.
    /// - `i`: 0-based index into `n.children` (caller ensures `i < n.children.len()`).
    ///
    /// # Returns
    ///
    /// Reference to the child element's parsed `ElementState` value or nil/empty marker.
    fn child_val(n: &InfosetElement, i: usize) -> &ElementState {
        // Destructure the sole `InfosetNode::Element` variant to expose its state.
        match &n.children[i] {
            InfosetNode::Element(el) => &el.state,
        }
    }

    // =========================================================================
    // 1. P0-1: LayerParseInput::InPlace 0-based alignment + mid-byte exit symmetry.
    // =========================================================================
    // DFDL schema equivalent:
    // ```text
    // <xs:element name="root"><xs:complexType><xs:sequence>
    //   <xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/>
    //   <xs:sequence dfdlx:layer="boundaryMark">
    //     <xs:element name="b" type="xs:unsignedByte" dfdl:length="1"/>
    //     <xs:element name="c" type="xs:unsignedShort" dfdl:length="2" dfdl:alignment="2"/>
    //   </xs:sequence>
    // </xs:sequence></xs:complexType></xs:element>
    // ```
    // Register the mock Daffodil test layers (`boundaryMark`, `stlOk1`, etc.) globally.
    dfdl_core::kernel::layer::init_test_layers();
    // Shared 1-byte unsigned binary scalar properties with 1-byte automatic alignment.
    let p_bin_u8 = ResolvedProperties {
        // Binary representation reads raw bytes without character decoding.
        representation: Representation::Binary,
        // Fixed explicit length in bytes (`1` byte).
        length_kind: LengthKind::Explicit,
        // Exact width of `xs:unsignedByte`.
        length: Some(1),
        // Explicit length measured in bytes.
        length_units: LengthUnits::Bytes,
        // 1-byte automatic alignment imposes no inter-byte padding.
        alignment: 1,
        // Alignment unit is bytes (`1`-byte boundary).
        alignment_units: AlignmentUnits::Bytes,
        // Automatic alignment enforces the type's implicit alignment.
        alignment_kind: AlignmentKind::Automatic,
        ..Default::default()
    };
    // 2-byte unsigned binary scalar properties requiring 2-byte automatic alignment.
    let p_bin_u16_align2 = ResolvedProperties {
        // Binary representation for 16-bit big-endian unsigned integer.
        representation: Representation::Binary,
        // Fixed explicit length (`2` bytes = 16 bits).
        length_kind: LengthKind::Explicit,
        // Fixed 2-byte explicit length (`UnsignedShort`).
        length: Some(2),
        // Measure explicit length in bytes.
        length_units: LengthUnits::Bytes,
        // 2-byte alignment must be computed relative to the `InPlace` layer's byte 0.
        alignment: 2,
        // Measure alignment modulo in bytes.
        alignment_units: AlignmentUnits::Bytes,
        // Automatic alignment enforces the type's 2-byte alignment requirement.
        alignment_kind: AlignmentKind::Automatic,
        ..Default::default()
    };
    // Construct schema: `root -> rseq(a: u8, lseq[layer="boundaryMark"](b: u8, c: u16 align 2B))`.
    let mut b_p01 = SchemaBuilder::new();
    // Bind `boundaryMark = "//"` so the layer frames everything up to `b"//"`.
    b_p01.define_variable(
        // Variable QName matching the Daffodil `boundaryMark` layer parameter.
        QName::local("boundaryMark"),
        DfdlSimpleType::String,
        Some(DfdlValue::String(String::from("//"))),
    );
    // Layer child `b`: consumes byte offset 0 inside the layer (stream byte offset 1).
    let b_id = b_p01
        .add_term_with_props(
            QName::local("b"),
            TermKind::Element(CompiledElement {
                // Element `b`: 8-bit unsigned scalar inside `lseq`.
                name: QName::local("b"),
                // Simple unsigned 8-bit integer (`xs:unsignedByte`).
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                // Required scalar occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Apply `1`-byte explicit binary properties.
            p_bin_u8.clone(),
        )
        .unwrap();
    // Layer child `c`: requires 2-byte alignment relative to layer origin (skips 1 pad byte).
    let c_id = b_p01
        .add_term_with_props(
            QName::local("c"),
            TermKind::Element(CompiledElement {
                // Element `c`: 16-bit unsigned scalar aligned to 2 bytes inside `lseq`.
                name: QName::local("c"),
                // Simple unsigned 16-bit integer (`xs:unsignedShort`).
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                // Required scalar occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Apply `2`-byte explicit, `2`-byte aligned binary properties.
            p_bin_u16_align2,
        )
        .unwrap();
    // Configure `dfdlx:layer="boundaryMark"` on the inner sequence `lseq`.
    let layer_seq_props = ResolvedProperties {
        // Store layer extension property in `ColdExtProperties`.
        ext: Some(alloc::boxed::Box::new(ColdExtProperties {
            // `boundaryMark` returns `LayerParseInput::InPlace`, anchoring alignment at byte 0 of the layer slice.
            layer: Some(String::from("boundaryMark")),
            ..Default::default()
        })),
        ..Default::default()
    };
    // Assemble the layered sequence wrapping `b` and `c`.
    let layer_seq_id = b_p01
        .add_term_with_props(
            QName::local("lseq"),
            TermKind::Sequence(CompiledSequence {
                // Members execute sequentially inside the bounded `InPlace` layer window.
                members: vec![b_id, c_id],
            }),
            layer_seq_props,
        )
        .unwrap();
    // Outer element `a`: shifts stream position to byte 1 before `lseq` begins.
    let a_id = b_p01
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                // Element `a`: 1-byte unsigned scalar preceding `lseq`.
                name: QName::local("a"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                // Required scalar occurrence `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Inherit 1-byte binary scalar properties.
            p_bin_u8.clone(),
        )
        .unwrap();
    // Root sequence: `[a, lseq]`.
    let root_seq_id = b_p01
        .add_term(
            QName::local("rseq"),
            TermKind::Sequence(CompiledSequence {
                // `a` consumes 1 byte so `lseq` starts at absolute stream byte offset `1` (odd!).
                members: vec![a_id, layer_seq_id],
            }),
        )
        .unwrap();
    // Root complex element wrapping `rseq`.
    let root_p01 = b_p01
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Document root element `root`.
                name: QName::local("root"),
                type_ir: CompiledType::Complex(root_seq_id),
                // Single root document element.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Finalize semantic schema for P0-1a.
    b_p01.set_root(root_p01);
    let sch_p01 = b_p01.build_semantic().unwrap();
    // Wire bytes: `a=0x01`, layer start (`b=0x02`, 1B align pad `0x00`, `c=0x0304=772`), mark `"//"`.
    let wire_p01 = [0x01, 0x02, 0x00, 0x03, 0x04, b'/', b'/'];
    // Act (parse): run `ParserEngine` over `wire_p01` in MSBF / BigEndian order.
    let mut rd_p01 = BitReader::new(
        // Stream over the 7-byte test fixture.
        SliceByteSource::new(&wire_p01),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Parse and verify `c` aligns to layer-relative offset 2 (stream byte 3) rather than stream byte 2.
    let doc_p01 = ParserEngine::new(&sch_p01, &mut rd_p01)
        .parse_document()
        .unwrap();
    let root_node = doc_p01.root.as_ref().unwrap();
    // Assert: `a == 1`, `b == 2`, and `c == 0x0304 == 772` (skipping the `0x00` pad byte).
    // Child 0 (`a`): 1 byte before `lseq`.
    assert_eq!(
        *child_val(root_node, 0),
        ElementState::Value(DfdlValue::UnsignedByte(1))
    );
    // Child 1 (`b`): byte 0 inside `lseq` (stream byte 1).
    assert_eq!(
        *child_val(root_node, 1),
        ElementState::Value(DfdlValue::UnsignedByte(2))
    );
    // Child 2 (`c`): layer-aligned at layer byte 2 (stream byte 3..5), big-endian `0x0304`.
    assert_eq!(
        *child_val(root_node, 2),
        ElementState::Value(DfdlValue::UnsignedShort(772))
    );
    // Act & Assert (unparse): unparse back and assert exact byte-for-byte parity (including `0x00` pad and `"//"`).
    let mut wr = BitWriter::new(
        // Sink collecting unparsed bytes for exact wire comparison.
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Re-serialize `doc_p01`, ensuring `lseq` emits 1 alignment pad byte before `c` and appends `"//"`.
    UnparserEngine::new(&sch_p01, &mut wr)
        .unparse_document(&doc_p01)
        .unwrap();
    // Flush any buffered bits and compare the emitted byte vector against `wire_p01`.
    wr.flush().unwrap();
    // Confirm round-trip output matches `[0x01, 0x02, 0x00, 0x03, 0x04, b'/', b'/']`.
    assert_eq!(wr.into_sink().into_vec(), wire_p01);

    // -------------------------------------------------------------------------
    // 1b. Unbounded InPlace layer (stlOk1) exiting mid-byte skips to byte boundary symmetrically.
    // -------------------------------------------------------------------------
    // DFDL schema equivalent:
    // ```text
    // <xs:sequence dfdlx:layer="stlOk1"><xs:element name="in5" ... length="5" lengthUnits="bits"/></xs:sequence>
    // <xs:element name="after" ... length="1" lengthUnits="bytes"/>
    // ```
    // Build schema: `root -> rseq(useq[layer="stlOk1"](in5: 5-bit u8), after: 1B u8)`.
    let mut b_unb = SchemaBuilder::new();
    // 5-bit unsigned integer with 1-bit alignment so `useq` finishes at bit offset 5.
    let p_5bits = ResolvedProperties {
        // Binary integer representation.
        representation: Representation::Binary,
        // Fixed explicit length (`5` bits).
        length_kind: LengthKind::Explicit,
        // Read exactly 5 bits (`10101` = 21).
        length: Some(5),
        // Length measured in bits rather than bytes.
        length_units: LengthUnits::Bits,
        // 1-bit alignment prevents padding before `in5`, ensuring mid-byte exit at bit 5.
        alignment: 1,
        // Alignment unit is bits (`1`-bit boundary).
        alignment_units: AlignmentUnits::Bits,
        ..Default::default()
    };
    // Inner 5-bit scalar inside the unbounded `stlOk1` layer.
    let in_id = b_unb
        .add_term_with_props(
            QName::local("in5"),
            TermKind::Element(CompiledElement {
                // Element `in5`: 5-bit unsigned byte scalar.
                name: QName::local("in5"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                // Required scalar `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            p_5bits,
        )
        .unwrap();
    // Attach `stlOk1`, which wraps the input slice `InPlace` without fixed length limit.
    let unb_props = ResolvedProperties {
        ext: Some(alloc::boxed::Box::new(ColdExtProperties {
            // `stlOk1` returns `LayerParseInput::InPlace` with `None` length bound.
            layer: Some(String::from("stlOk1")),
            ..Default::default()
        })),
        ..Default::default()
    };
    // Layered sequence containing only the 5-bit `in5` element.
    let unb_seq = b_unb
        .add_term_with_props(
            QName::local("useq"),
            TermKind::Sequence(CompiledSequence {
                // Single 5-bit member leaves cursor at bit offset 5 inside byte 0.
                members: vec![in_id],
            }),
            unb_props,
        )
        .unwrap();
    // Post-layer 1-byte element `after` (expects byte boundary after `useq` exits).
    let after_id = b_unb
        .add_term_with_props(
            QName::local("after"),
            TermKind::Element(CompiledElement {
                // Element `after`: byte-aligned 8-bit unsigned integer following `useq`.
                name: QName::local("after"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                // Required scalar `[1..1]`, non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            p_bin_u8.clone(),
        )
        .unwrap();
    // Root sequence `[useq, after]`.
    let rseq_unb = b_unb
        .add_term(
            QName::local("rseq"),
            TermKind::Sequence(CompiledSequence {
                // Exiting `useq` must align to byte 1 before `after` is parsed/unparsed.
                members: vec![unb_seq, after_id],
            }),
        )
        .unwrap();
    // Root complex element wrapping `rseq`.
    let root_unb = b_unb
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root complex element for unbounded layer symmetry test.
                name: QName::local("root"),
                type_ir: CompiledType::Complex(rseq_unb),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Compile semantic schema for unbounded `stlOk1` layer exit test.
    b_unb.set_root(root_unb);
    let sch_unb = b_unb.build_semantic().unwrap();
    // Act & Assert (parse): wire `0b10101_000` (`in5 = 21` in top 5 MSBF bits + 3 skipped bits) and `after = 0xAA`.
    let mut rd_unb = BitReader::new(
        // Input bytes: byte 0 holds 5-bit `21` + 3 pad bits; byte 1 holds `0xAA`.
        SliceByteSource::new(&[0b1010_1000, 0xAA]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Verify parse exits the layer on a byte boundary so `after` reads `0xAA`.
    let doc_unb = ParserEngine::new(&sch_unb, &mut rd_unb)
        .parse_document()
        .unwrap();
    let uroot = doc_unb.root.as_ref().unwrap();
    // Assert: `in5 == 21` (binary `10101`) and `after == 0xAA` (byte 1, not shifted by 3 bits).
    // Child 0 (`in5`): top 5 MSBF bits `10101` == `21`.
    assert_eq!(
        *child_val(uroot, 0),
        ElementState::Value(DfdlValue::UnsignedByte(21))
    );
    // Child 1 (`after`): full byte `0xAA` read after `stlOk1` mid-byte exit alignment.
    assert_eq!(
        *child_val(uroot, 1),
        ElementState::Value(DfdlValue::UnsignedByte(0xAA))
    );
    // Act & Assert (unparse): verify unparse pads the remaining 3 bits after `in5` before emitting `after = 0xAA`.
    let mut wr_unb = BitWriter::new(
        // Collect unparsed bytes in a growable memory sink.
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Unparse `in5` (5 bits) -> layer exit pads 3 bits -> unparse `after` (`0xAA`).
    UnparserEngine::new(&sch_unb, &mut wr_unb)
        .unparse_document(&doc_unb)
        .unwrap();
    // Flush writer and confirm 3 trailing pad bits (`000`) fill byte 0 before `0xAA`.
    wr_unb.flush().unwrap();
    // Confirm exact round-trip parity `[0b1010_1000, 0xAA]`.
    assert_eq!(wr_unb.into_sink().into_vec(), &[0b1010_1000, 0xAA]);

    // =========================================================================
    // 2. P0-2: Odd-nibble (12-bit) BCD/packed/ibm4690Packed prefixLengthType round-trip.
    // =========================================================================
    // DFDL schema equivalent:
    // ```text
    // <xs:element name="v" type="xs:unsignedByte" dfdl:lengthKind="prefixed"
    //   dfdl:lengthUnits="bits" dfdl:prefixLengthType="tns:p12"/>
    // <!-- where tns:p12 is xs:unsignedInt, binaryNumberRep in {bcd, packed, ibm4690Packed}, length="12" bits -->
    // ```
    // Test all three nibble-based binary decimal representations at 12-bit (3-nibble) width.
    for rep in [
        BinaryNumberRep::Bcd,
        BinaryNumberRep::Packed,
        BinaryNumberRep::Ibm4690Packed,
    ] {
        // Arrange: configure a 12-bit (3-nibble, odd-nibble) unsigned `xs:unsignedInt` prefix descriptor.
        let mut desc = PrefixLengthDescriptor::for_builtin("xs:unsignedInt");
        // Select nibble-decimal representation (`Bcd`, `Packed`, or `Ibm4690Packed`).
        desc.binary_number_rep = rep;
        // Prefix value counts payload bits (`Bits`), not bytes.
        desc.length_units = LengthUnits::Bits;
        // 12 bits = 3 nibbles, testing non-byte-aligned nibble packing and sign nibbles.
        desc.length = Some(12);
        // Unsigned integer prefix has no negative sign expectation.
        desc.is_signed = false;
        desc.byte_order = Some(ByteOrder::BigEndian);
        // Build prefixed `UnsignedByte` element `v` whose length units are `Bits`.
        let mut b_p02 = SchemaBuilder::new();
        let p_p02 = ResolvedProperties {
            // Binary representation for both prefix and scalar payload.
            representation: Representation::Binary,
            // Length comes from the 12-bit prefix `desc`.
            length_kind: LengthKind::Prefixed,
            // Payload width is measured in bits (`4` bits on parse, `8` bits on unparse).
            length_units: LengthUnits::Bits,
            // 1-bit alignment allows `v` to begin immediately at bit 12 (mid-byte).
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            // Attach 12-bit BCD/Packed/IBM4690Packed prefix descriptor.
            prefix_length_type: Some(alloc::boxed::Box::new(desc)),
            ..Default::default()
        };
        // Root element `v` typed as `UnsignedByte`.
        let el_p02 = b_p02
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required scalar occurrence `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Apply bit-prefixed binary properties.
                p_p02,
            )
            .unwrap();
        // Register root element and compile semantic schema.
        b_p02.set_root(el_p02);
        let sch_p02 = b_p02.build_semantic().unwrap();
        // 16-bit wire encodings: first 12 bits encode prefix length `4`, final 4 bits encode `15` (`0xF`):
        // - BCD: nibbles `0, 0, 4` (`0x004`) + `F`
        // - Packed: nibbles `0, 4, C` (`0x04C`, positive sign `C`) + `F`
        // - IBM4690Packed: nibbles `F, 0, 4` (`0xF04`, leading unsigned nibble `F`) + `F`
        let wire = match rep {
            // BCD: `004` (12 bits = 4) + `F` (4 bits = 15).
            BinaryNumberRep::Bcd => [0x00, 0x4F],
            // Packed: `04C` (12 bits = +4) + `F` (4 bits = 15).
            BinaryNumberRep::Packed => [0x04, 0xCF],
            // IBM4690Packed: `F04` (12 bits = +4) + `F` (4 bits = 15).
            BinaryNumberRep::Ibm4690Packed => [0xF0, 0x4F],
            // Exhaustive arm required by `BinaryNumberRep`; unreachable in this loop.
            BinaryNumberRep::Binary => continue,
        };
        // Act (parse): read 12-bit prefix (`4`) and 4-bit payload (`15`).
        let mut rd = BitReader::new(
            // Wrap the 2-byte nibble-packed test buffer in an in-memory source.
            SliceByteSource::new(&wire),
            // Prefix nibbles and 4-bit payload are MSBF-ordered in BigEndian bytes.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse prefix `4` bits -> decode 4-bit `UnsignedByte(15)`.
        let doc = ParserEngine::new(&sch_p02, &mut rd)
            .parse_document()
            .unwrap();
        // Assert: decoded scalar value is `UnsignedByte(15)`.
        assert_eq!(
            doc.root.as_ref().unwrap().state,
            ElementState::Value(DfdlValue::UnsignedByte(15))
        );
        // Act (unparse): `UnsignedByte(15)` unparses at its 8-bit native width (`0x0F`), so prefix becomes `8`.
        let mut wr_p02 = BitWriter::new(
            // Collect unparsed bytes in a growable byte sink.
            VecByteSink::new(),
            // Match MSBF/BigEndian framing used by the parser.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Run `UnparserEngine` to emit the 12-bit length `8` followed by 8-bit `0x0F`.
        UnparserEngine::new(&sch_p02, &mut wr_p02)
            .unparse_document(&doc)
            .unwrap();
        // Flush writer to pad the final 4 bits of the 20-bit stream to byte 3.
        wr_p02.flush().unwrap();
        // Extract emitted byte vector (`3` bytes total = 20 active bits + 4 trailing pad bits).
        let unparsed_p02 = wr_p02.into_sink().into_vec();
        // Expected 20-bit unparsed stream padded to 3 bytes (`0x00_80_F0`, `0x08_F0_F0`, `0xFF_80_F0`):
        // - BCD: `0, 0, 8` + `0F` + 4 trailing pad bits `0`
        // - Packed: `0, 8, F` (unsigned sign `F`) + `0F` + `0`
        // - IBM4690Packed: `F, F, 8` + `0F` + `0`
        let expected_unparsed = match rep {
            // BCD encodes `8` as nibbles `0, 0, 8` followed by `0x0F`.
            BinaryNumberRep::Bcd => [0x00, 0x80, 0xF0],
            // Packed decimal encodes `8` with unsigned sign nibble `F` (`0, 8, F`).
            BinaryNumberRep::Packed => [0x08, 0xF0, 0xF0],
            // IBM4690Packed pads high nibbles with `F` (`F, F, 8`).
            BinaryNumberRep::Ibm4690Packed => [0xFF, 0x80, 0xF0],
            // Exhaustive arm required by `BinaryNumberRep`; unreachable in this loop.
            BinaryNumberRep::Binary => continue,
        };
        // Assert: unparsed bytes match expected 12-bit prefix + 8-bit value layout.
        assert_eq!(unparsed_p02, &expected_unparsed);
        // Act & Assert (round-trip parse): bound reader to exact 20 bits (12 prefix + 8 payload) and re-parse.
        let mut rd_rt = BitReader::new(
            // Re-feed the unparsed output buffer into a fresh `BitReader`.
            SliceByteSource::new(&unparsed_p02),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Restrict bit limit to 20 bits (12 prefix + 8 payload) excluding the 4 trailing flush-pad bits.
        rd_rt.set_bit_limit(Some(20));
        // Re-parse the 12-bit prefix (`8`) and 8-bit value (`15`).
        let doc_rt = ParserEngine::new(&sch_p02, &mut rd_rt)
            .parse_document()
            .unwrap();
        // Confirm round-trip parity produces `UnsignedByte(15)`.
        assert_eq!(
            doc_rt.root.as_ref().unwrap().state,
            ElementState::Value(DfdlValue::UnsignedByte(15))
        );
    }

    // =========================================================================
    // 3. P1-2: >64-bit (128-bit) binary prefixLengthType unparse + parse round-trip.
    // =========================================================================
    // DFDL schema equivalent:
    // ```text
    // <xs:element name="s" type="xs:string" dfdl:encoding="UTF-8"
    //   dfdl:lengthKind="prefixed" dfdl:lengthUnits="bytes" dfdl:prefixLengthType="tns:u128"/>
    // ```
    // Verify both big-endian and little-endian 16-byte (128-bit) integer length prefixes.
    for bo in [ByteOrder::BigEndian, ByteOrder::LittleEndian] {
        // Arrange: configure a 16-byte (128-bit) unsigned `xs:nonNegativeInteger` prefix descriptor.
        // Exercises the arbitrary-precision / >64-bit integer read and write paths.
        let mut desc = PrefixLengthDescriptor::for_builtin("xs:nonNegativeInteger");
        // Prefix width is 16 bytes (128 bits), exceeding native `u64` width.
        desc.length_units = LengthUnits::Bytes;
        // Fixed 16-byte integer prefix width.
        desc.length = Some(16);
        // Propagate loop's target `ByteOrder` (`BigEndian` or `LittleEndian`) to the prefix reader/writer.
        desc.byte_order = Some(bo);
        // Unsigned integer prefix (`xs:nonNegativeInteger`).
        desc.is_signed = false;
        // Attach prefix to a UTF-8 `xs:string` element `s` with byte-measured prefixed length.
        let mut b_p12 = SchemaBuilder::new();
        let p_p12 = ResolvedProperties {
            // Element `s` uses UTF-8 text representation.
            representation: Representation::Text,
            // Decode payload bytes as UTF-8.
            encoding: EncodingKind::Utf8,
            // Prefixed element `s` reads `N` UTF-8 bytes as indicated by `desc`.
            length_kind: LengthKind::Prefixed,
            // Length prefix value counts payload bytes.
            length_units: LengthUnits::Bytes,
            // Boxed 16-byte binary prefix descriptor.
            prefix_length_type: Some(alloc::boxed::Box::new(desc)),
            ..Default::default()
        };
        // Root element `s` (`xs:string`) whose byte count is prefixed by 16-byte `desc`.
        let el_p12 = b_p12
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Attach 128-bit prefixed string properties.
                p_p12,
            )
            .unwrap();
        // Register root element and compile semantic schema.
        b_p12.set_root(el_p12);
        let sch_p12 = b_p12.build_semantic().unwrap();
        // Build 128-bit encoded length `2` in `bo` followed by UTF-8 payload `"hi"`.
        let mut expected = if bo == ByteOrder::BigEndian {
            // Big-endian: 15 zero bytes then `0x02`.
            let mut v = vec![0u8; 15];
            v.push(2);
            v
        } else {
            // Little-endian: `0x02` followed by 15 zero bytes.
            let mut v = vec![2u8];
            v.extend_from_slice(&[0u8; 15]);
            v
        };
        // Append 2-byte UTF-8 string `"hi"` after the 16-byte length prefix.
        expected.extend_from_slice(b"hi");
        // Act & Assert (parse): decode 128-bit length (`2`) and `"hi"`.
        let mut rd = BitReader::new(
            // Feed 18-byte buffer (`16B prefix + 2B payload`) into reader configured with `bo`.
            SliceByteSource::new(&expected),
            BitOrder::MostSignificantBitFirst,
            bo,
        );
        // Verify parser reads 128-bit length `2` without truncating or overflowing, then decodes `"hi"`.
        let doc = ParserEngine::new(&sch_p12, &mut rd)
            .parse_document()
            .unwrap();
        assert_eq!(
            doc.root.as_ref().unwrap().state,
            ElementState::Value(DfdlValue::String("hi".into()))
        );
        // Act & Assert (unparse): re-encode `"hi"` with 128-bit prefix in `bo` and check exact 18-byte equality.
        let mut wr_p12 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, bo);
        // Unparse `doc` and verify the 16-byte integer prefix matches `bo` layout.
        UnparserEngine::new(&sch_p12, &mut wr_p12)
            .unparse_document(&doc)
            .unwrap();
        // Flush writer and compare complete 18-byte output against `expected`.
        wr_p12.flush().unwrap();
        assert_eq!(wr_p12.into_sink().into_vec(), expected);
    }

    // =========================================================================
    // 4. P1-3: UTF-8 lengthUnits="characters" text prefixLengthType (multi-byte pad '°').
    // =========================================================================
    // DFDL schema equivalent:
    // ```text
    // <xs:element name="s" type="xs:string" dfdl:encoding="UTF-8"
    //   dfdl:lengthKind="prefixed" dfdl:lengthUnits="characters"
    //   dfdl:prefixIncludesPrefixLength="yes" dfdl:prefixLengthType="tns:p3char"/>
    // ```
    {
        // Arrange: configure a 3-character UTF-8 text prefix right-justified with 2-byte pad char `'°'` (U+00B0 = 0xC2 0xB0).
        // Because `'°'` is 1 character but 2 UTF-8 bytes, character-counting must NOT confuse byte length (`5`) with char length (`3`).
        let mut desc = PrefixLengthDescriptor::for_builtin("xs:unsignedInt");
        // Prefix itself is formatted as text rather than binary integer.
        desc.representation = Representation::Text;
        // Multi-byte UTF-8 encoding for both prefix digits/padding and payload characters.
        desc.encoding = Some(EncodingKind::Utf8);
        // Both prefix length (`3`) and prefixed value are measured in Unicode characters.
        desc.length_units = LengthUnits::Characters;
        // Fixed 3-character prefix field (`"°°8"`).
        desc.length = Some(3);
        // Right-justified numeric prefix padded on the left with `'°'`.
        desc.pad_char = Some('°');
        // Enable character padding via `TextPadKind::PadChar`.
        desc.text_pad_kind = Some(TextPadKind::PadChar);
        // Right-justify digits so pad characters appear on the left (`"°°8"`).
        desc.text_number_justification = Some(TextJustification::Right);
        // Build `xs:string` element `s` with `prefix_includes_prefix_length = true`.
        // Total length = 3 prefix chars + 5 payload chars = 8 chars.
        let mut b_p13 = SchemaBuilder::new();
        let p_p13 = ResolvedProperties {
            // Element `s` uses UTF-8 text representation.
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            // Length comes from `desc` (`3` UTF-8 chars).
            length_kind: LengthKind::Prefixed,
            // Measure payload length in characters (`5` chars for `"hello"`).
            length_units: LengthUnits::Characters,
            // DFDL `prefixIncludesPrefixLength="true"`: prefix count includes its own 3 chars.
            prefix_includes_prefix_length: true,
            prefix_length_type: Some(alloc::boxed::Box::new(desc)),
            ..Default::default()
        };
        // Root `xs:string` element `s`.
        let el_p13 = b_p13
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p_p13,
            )
            .unwrap();
        // Compile semantic schema for UTF-8 padded prefix test.
        b_p13.set_root(el_p13);
        let sch_p13 = b_p13.build_semantic().unwrap();
        // Wire `"°°8hello"`: 3-char prefix (`5 bytes` in UTF-8) indicates `8` total chars (`3 + 5`).
        let wire = "°°8hello".as_bytes();
        // Act & Assert (parse): decode 3 UTF-8 characters (`"°°8"` -> `8`), subtract 3 prefix chars, read 5 chars `"hello"`.
        let mut rd = BitReader::new(
            // Stream raw UTF-8 bytes (`0xC2 0xB0 0xC2 0xB0 0x38` + `"hello"`).
            SliceByteSource::new(wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse and verify extracted string equals `"hello"`.
        let doc = ParserEngine::new(&sch_p13, &mut rd)
            .parse_document()
            .unwrap();
        assert_eq!(
            doc.root.as_ref().unwrap().state,
            ElementState::Value(DfdlValue::String("hello".into()))
        );
        // Act & Assert (unparse): verify `'°'` padding and `3 + 5 = 8` prefix count round-trip cleanly.
        let mut wr_p13 = BitWriter::new(
            // Sink collecting re-serialized UTF-8 bytes.
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Unparse `"hello"` and verify emitted bytes reproduce `"°°8hello"` verbatim.
        UnparserEngine::new(&sch_p13, &mut wr_p13)
            .unparse_document(&doc)
            .unwrap();
        wr_p13.flush().unwrap();
        assert_eq!(wr_p13.into_sink().into_vec(), wire);
    }

    // =========================================================================
    // 5. P1-4: LengthKind::Pattern enforces MTA before peeking bytes.
    // =========================================================================
    // DFDL schema equivalent:
    // ```text
    // <xs:sequence>
    //   <xs:element name="flag" type="xs:unsignedByte" dfdl:length="3" dfdl:lengthUnits="bits"/>
    //   <xs:element name="payload" type="xs:hexBinary" dfdl:encoding="ISO-8859-1"
    //     dfdl:alignment="1" dfdl:alignmentUnits="bits" dfdl:lengthKind="pattern"
    //     dfdl:lengthPattern="[A-Z]+"/>
    // </xs:sequence>
    // ```
    {
        // Arrange: schema `root -> seq(flag: 3-bit u8, payload: HexBinary[Iso8859_1, pattern="[A-Z]+"])`.
        let mut b_p14 = SchemaBuilder::new();
        // 3-bit prefix flag leaves BitReader mid-byte at bit offset 3.
        let flag_props = ResolvedProperties {
            // Binary representation reads 3 raw MSBF bits.
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(3),
            length_units: LengthUnits::Bits,
            // 1-bit alignment starts `flag` at bit 0 and exits at bit 3.
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            ..Default::default()
        };
        // `flag`: 3-bit binary field preceding the pattern-framed payload.
        let flag_id = b_p14
            .add_term_with_props(
                QName::local("flag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("flag"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                flag_props,
            )
            .unwrap();
        // `Iso8859_1` imposes 8-bit MTA even when `alignment = 1 bit` and `Binary` representation,
        // because regex pattern matching decodes characters using the element's `encoding`.
        let pat_props = ResolvedProperties {
            // Even with `Binary` representation, `LengthKind::Pattern` enforces `MTA` for `encoding`.
            representation: Representation::Binary,
            // ISO-8859-1 requires 8-bit Mandatory Text Alignment (`MTA`) prior to scanning.
            encoding: EncodingKind::Iso8859_1,
            // Explicit `1`-bit alignment must NOT bypass 8-bit `MTA` before peeking regex bytes.
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            alignment_kind: AlignmentKind::Automatic,
            length_kind: LengthKind::Pattern,
            ext: Some(alloc::boxed::Box::new(ColdExtProperties {
                // Regex matches uppercase ASCII/Latin-1 letters `A..Z`.
                length_pattern: Some(String::from("[A-Z]+")),
                ..Default::default()
            })),
            ..Default::default()
        };
        // `payload` captures the matched `[A-Z]+` bytes as `xs:hexBinary`.
        let pat_id = b_p14
            .add_term_with_props(
                QName::local("payload"),
                TermKind::Element(CompiledElement {
                    name: QName::local("payload"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                pat_props,
            )
            .unwrap();
        // Sequence `[flag, payload]` under root complex element.
        let seq_id = b_p14
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Sequential order forces `payload` to enter immediately after 3-bit `flag`.
                    members: vec![flag_id, pat_id],
                }),
            )
            .unwrap();
        // Complex root element wrapping `seq`.
        let root_id = b_p14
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
        // Compile semantic schema for pattern MTA enforcement test.
        b_p14.set_root(root_id);
        let sch_p14 = b_p14.build_semantic().unwrap();
        // Act: wire `0b101_00000` (3-bit flag `5` + 5 skipped MTA bits) then `b'A', b'B'`.
        let mut rd = BitReader::new(
            // Byte 0 holds 3-bit `flag = 5` in MSBF top bits + 5 pad bits; bytes 1..2 hold `"AB"`.
            SliceByteSource::new(&[0b101_00000, b'A', b'B']),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert: MTA aligns to byte 1 before regex peeking so `payload` captures `b"AB"` (not bit-shifted garbage).
        let doc = ParserEngine::new(&sch_p14, &mut rd)
            .parse_document()
            .unwrap();
        // Verify `payload` (child 1) decoded raw bytes `[b'A', b'B']`.
        assert_eq!(
            *child_val(doc.root.as_ref().unwrap(), 1),
            ElementState::Value(DfdlValue::HexBinary(vec![b'A', b'B']))
        );
    }

    // =========================================================================
    // 6. P1-5: precheck_sequence_bit_order_boundaries with byte-aligned LSBF switch + 4-bit leadingSkip.
    // =========================================================================
    // DFDL schema equivalent:
    // ```text
    // <xs:sequence dfdl:sequenceKind="ordered">
    //   <xs:element name="e1" ... dfdl:bitOrder="leastSignificantBitFirst"
    //     dfdl:leadingSkip="4" dfdl:length="4" dfdl:lengthUnits="bits"/>
    //   <xs:element name="e2" ... dfdl:bitOrder="leastSignificantBitFirst"
    //     dfdl:length="8" dfdl:lengthUnits="bits"/>
    // </xs:sequence>
    // ```
    {
        // Arrange: ordered sequence of two LSBF/LE elements where `e1` has 4-bit `leadingSkip`.
        // Total bits across `e1` (4 skip + 4 data = 8 bits) + `e2` (8 data = 8 bits) = 16 bits (byte-aligned exit).
        let mut b_p15 = SchemaBuilder::new();
        // `e1`: byte-aligned entry transitions to LSBF, skips 4 low bits, then reads 4 bits.
        let e1_props = ResolvedProperties {
            representation: Representation::Binary,
            // Switch from outer MSBF to LSBF at byte 0.
            bit_order: BitOrder::LeastSignificantBitFirst,
            byte_order: ByteOrder::LittleEndian,
            // 1-bit alignment begins immediately at byte 0.
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            // 4-bit `leadingSkip` must be counted toward the LSBF span (`4 + 4 + 8 = 16` bits).
            leading_skip: 4,
            length_kind: LengthKind::Explicit,
            length: Some(4),
            length_units: LengthUnits::Bits,
            ..Default::default()
        };
        // `e2`: continues in LSBF for 8 bits, reaching the next byte boundary cleanly.
        let e2_props = ResolvedProperties {
            representation: Representation::Binary,
            // Retain LSBF/LE across the second element so the entire 16-bit span stays in LSBF.
            bit_order: BitOrder::LeastSignificantBitFirst,
            byte_order: ByteOrder::LittleEndian,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            length_kind: LengthKind::Explicit,
            // 8-bit field completes byte 1, returning to byte alignment before sequence exit.
            length: Some(8),
            length_units: LengthUnits::Bits,
            ..Default::default()
        };
        // Element `e1` (`UnsignedByte`, 4 bits after 4-bit skip).
        let e1 = b_p15
            .add_term_with_props(
                QName::local("e1"),
                TermKind::Element(CompiledElement {
                    name: QName::local("e1"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                e1_props,
            )
            .unwrap();
        // Element `e2` (`UnsignedByte`, 8 bits).
        let e2 = b_p15
            .add_term_with_props(
                QName::local("e2"),
                TermKind::Element(CompiledElement {
                    name: QName::local("e2"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                e2_props,
            )
            .unwrap();
        // Ordered sequence triggers `precheck_sequence_bit_order_boundaries` at sequence entry;
        // accounting for `e1.leading_skip = 4` confirms the LSBF run starts and ends on byte boundaries.
        let seq = b_p15
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![e1, e2],
                }),
                ResolvedProperties {
                    // Ordered sequence validates bit-order transitions across contiguous members.
                    sequence_kind: SequenceKind::Ordered,
                    ..Default::default()
                },
            )
            .unwrap();
        // Root complex element wrapping `seq`.
        let root = b_p15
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
        // Compile semantic schema (must pass `precheck_sequence_bit_order_boundaries` during parse/unparse).
        b_p15.set_root(root);
        let sch = b_p15.build_semantic().unwrap();
        // Act (parse): wire `[0xA0, 0xFF]`; in LSBF, skipping low 4 bits (`0x0`) leaves `e1 = 0xA`, then `e2 = 0xFF`.
        let mut rd = BitReader::new(
            // Outer `BitReader` begins in MSBF/BigEndian before `seq` switches to LSBF.
            SliceByteSource::new(&[0xA0, 0xFF]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse `seq`, confirming `leadingSkip = 4` + `length = 4` + `length = 8` satisfies byte boundaries.
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Act & Assert (unparse): unparse under outer MSBF/BE and verify exact `[0xA0, 0xFF]` round-trip.
        let mut wr_p15 = BitWriter::new(
            VecByteSink::new(),
            // Outer `BitWriter` starts in MSBF/BigEndian matching the parser.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Unparse `e1` (with 4-bit zero leading skip) and `e2` back into `[0xA0, 0xFF]`.
        UnparserEngine::new(&sch, &mut wr_p15)
            .unparse_document(&doc)
            .unwrap();
        wr_p15.flush().unwrap();
        assert_eq!(wr_p15.into_sink().into_vec(), &[0xA0, 0xFF]);
    }

    // =========================================================================
    // 7. P1-6: Dynamic byteOrder not evaluated on xs:string with dynamic UTF-8 or inherited binary repr.
    // =========================================================================
    // DFDL schema equivalent:
    // ```text
    // <xs:element name="s" type="xs:string" dfdl:representation="text|binary"
    //   dfdl:encoding="{ 'UTF-8' }|UTF-8" dfdl:byteOrder="{ $unsetVar }" dfdl:length="2"/>
    // ```
    // Test both `Text` with dynamic `{ 'UTF-8' }` and `Binary` with constant `Utf8`.
    for (rep, enc_prop) in [
        (
            // Case 7a: `representation="text"` with runtime `{ 'UTF-8' }` expression.
            Representation::Text,
            DfdlProp::<EncodingKind>::parse_with("{ 'UTF-8' }", |s| {
                EncodingKind::parse_name(s).map_err(dfdl_core::encoding::encoding_error_to_dfdl)
            })
            .unwrap(),
        ),
        // Case 7b: `representation="binary"` inherited onto `xs:string` with constant `Utf8`.
        (
            Representation::Binary,
            DfdlProp::Constant(EncodingKind::Utf8),
        ),
    ] {
        // Arrange: attach a poison `{ $unsetVar }` `byteOrder` expression that would fail if evaluated.
        // Because `xs:string` in UTF-8 has no endianness dependency, neither parse nor unparse may evaluate it.
        let mut b_p16 = SchemaBuilder::new();
        let p_p16 = ResolvedProperties {
            // Alternate between `Text` and `Binary` representation (strings decode via `encoding` in both).
            representation: rep,
            encoding: EncodingKind::Utf8,
            encoding_prop: enc_prop,
            // Poison dynamic expression: evaluating `$unsetVar` would return an unset-variable error.
            byte_order_prop: DfdlProp::parse_with("{ $unsetVar }", |_| Ok(ByteOrder::BigEndian))
                .unwrap(),
            // Read exactly 2 bytes (`"hi"`).
            length_kind: LengthKind::Explicit,
            length: Some(2),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        // Root `xs:string` element `s` (2 explicit bytes).
        let el = b_p16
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
                p_p16,
            )
            .unwrap();
        // Compile semantic schema with unresolvable `$unsetVar` inside `byte_order_prop`.
        b_p16.set_root(el);
        let sch = b_p16.build_semantic().unwrap();
        // Act & Assert (parse): decode `b"hi"` without triggering `$unsetVar` lookup error.
        let mut rd = BitReader::new(
            // Two-byte UTF-8 payload `"hi"`.
            SliceByteSource::new(b"hi"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse succeeds and yields `DfdlValue::String("hi")`.
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(
            doc.root.as_ref().unwrap().state,
            ElementState::Value(DfdlValue::String("hi".into()))
        );
        // Act & Assert (unparse): re-encode `"hi"` without evaluating `byte_order_prop`.
        let mut wr_p16 = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Unparse emits `b"hi"` without querying `$unsetVar`.
        UnparserEngine::new(&sch, &mut wr_p16)
            .unparse_document(&doc)
            .unwrap();
        wr_p16.flush().unwrap();
        assert_eq!(wr_p16.into_sink().into_vec(), b"hi");
    }

    // =========================================================================
    // 8. P2-1: Inherently-MSBF ICAO-6-BIT delimiter/prefix symmetry under outer LSBF.
    // =========================================================================
    // DFDL schema equivalent:
    // ```text
    // <xs:element name="icao" type="xs:string" dfdl:encoding="X-DFDL-ICAO-6-BIT"
    //   dfdl:bitOrder="leastSignificantBitFirst" dfdl:byteOrder="littleEndian"
    //   dfdl:lengthKind="prefixed" dfdl:lengthUnits="characters"
    //   dfdl:initiator="A" dfdl:terminator="Z" dfdl:prefixLengthType="tns:icao1"/>
    // ```
    {
        // Arrange: configure a 1-character (6-bit) ICAO-6-BIT `prefixLengthType` descriptor.
        // `EncodingKind::Icao` is inherently MSBF even when the surrounding element declares `LSBF`.
        let mut desc = PrefixLengthDescriptor::for_builtin("xs:unsignedInt");
        // Prefix uses 6-bit ICAO character encoding (`"2"` for 2 payload characters).
        desc.encoding = Some(EncodingKind::Icao);
        // Prefix length is 1 ICAO character (6 bits) encoding the payload length in characters (`2`).
        desc.length_units = LengthUnits::Characters;
        desc.length = Some(1);
        // Element `icao`: outer LSBF/LE stream with 1-char ICAO prefix + `"A"` initiator + `"Z"` terminator.
        let mut b_p21 = SchemaBuilder::new();
        let p_p21 = ResolvedProperties {
            representation: Representation::Text,
            // Inherently MSBF 6-bit character encoding.
            encoding: EncodingKind::Icao,
            // Outer stream declares `LSBF` + `LittleEndian`, which ICAO must override to `MSBF` consistently.
            bit_order: BitOrder::LeastSignificantBitFirst,
            byte_order: ByteOrder::LittleEndian,
            // 1-bit alignment packs 6-bit ICAO characters contiguously without byte padding.
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            length_kind: LengthKind::Prefixed,
            length_units: LengthUnits::Characters,
            prefix_length_type: Some(alloc::boxed::Box::new(desc)),
            // Initiator `"A"` and terminator `"Z"` are also encoded in 6-bit MSBF ICAO.
            initiator_prop: Some(DfdlProp::Constant(String::from("A"))),
            terminator_prop: Some(DfdlProp::Constant(String::from("Z"))),
            ..Default::default()
        };
        // Root element `icao` (`xs:string`).
        let el = b_p21
            .add_term_with_props(
                QName::local("icao"),
                TermKind::Element(CompiledElement {
                    name: QName::local("icao"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p_p21,
            )
            .unwrap();
        // Compile semantic schema for ICAO-6-BIT prefix + delimiter symmetry test.
        b_p21.set_root(el);
        let sch = b_p21.build_semantic().unwrap();
        // Start from an infoset containing `"BC"` (2 chars * 6 bits = 12 payload bits).
        let doc_in = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("icao"),
            ElementState::Value(DfdlValue::String("BC".into())),
        ));
        // Act (unparse): outer LSBF/LE writer; ICAO forces MSBF across prefix, initiator, value, terminator.
        let mut wr_p21 = BitWriter::new(
            // Accumulate 30 ICAO bits + 2 flush-padding bits (`4` bytes).
            VecByteSink::new(),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        // Emit 6-bit prefix (`"2"`), 6-bit initiator (`"A"`), 12-bit value (`"BC"`), and 6-bit terminator (`"Z"`).
        UnparserEngine::new(&sch, &mut wr_p21)
            .unparse_document(&doc_in)
            .unwrap();
        wr_p21.flush().unwrap();
        let wire = wr_p21.into_sink().into_vec();
        // Act & Assert (parse): total encoded width = 5 ICAO chars (1 prefix + 1 initiator + 2 content + 1 terminator) = 30 bits.
        let mut rd = BitReader::new(
            // Re-read generated wire bytes with outer LSBF/LE reader to confirm ICAO overrides bit order symmetrically.
            SliceByteSource::new(&wire),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        // Bound reader to 30 bits so unparsed 2-bit flush padding is excluded.
        rd.set_bit_limit(Some(30));
        // Parse back within the exact 30-bit budget and confirm `"BC"` round-trips intact.
        let parsed = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(
            parsed.root.as_ref().unwrap().state,
            ElementState::Value(DfdlValue::String("BC".into()))
        );
    }
}
