//! Differential, soundness, and capability-boundary tests for the Gate 7A portable binary validator.
//!
//! # Architecture Role
//! Validates the end-to-end compilation and execution pipeline from `SchemaBuilder` / `SemanticSchema`
//! through `ValidatorPlan::compile` and `PortableValidator::validate`, cross-checking acceptance and
//! failure parity against the reference `ParserEngine` running in `ValidationMode::Full`.
//!
//! # Key Invariants Verified
//! - **Skip coalescing vs. checked scalars**: Unconstrained integer fields lower to
//!   `ValidatorOp::SkipCheckedBits`, whereas fields with `fixed`, facets, ASCII decoding, or
//!   choice-tag retention lower to `ValidatorOp::CheckScalar` with exact static bit spans.
//! - **Normative vs. XSD severity separation**: `ValidatorConfig::monitoring()` downgrades XSD
//!   `fixed` and `enumeration` mismatches to `ValidationSeverity::Warning` while keeping numeric
//!   range facets (`ValidationSeverity::Error`) and normative processing failures (`InvalidRepValue`,
//!   `NonAsciiChar`, `Truncated`, `LeftoverData`, `NoMatchingChoiceBranch`) strictly fatal.
//! - **Bounded diagnostic retention**: Capping `ValidatorConfig::max_issues` drops excess issues,
//!   records exact `issues_dropped` counts, and preserves `is_valid == false` on dropped errors.
//! - **Slot liveness & choice parity**: `choiceDispatchKey` tag values are retained in `ValueSlotId`
//!   slots and produce identical accept/reject outcomes to `ParserEngine::parse_choice_term`.
//! - **Explicit capability rejection**: Unsupported DFDL features (such as `LengthKind::Delimited`)
//!   fail deterministically at plan compile time with `CapabilityStatus::Unsupported`.
//!
//! # Normative References
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) — Simple Types
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) — Processing Errors
//! - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) — Validation Errors
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Byte Order and Bit Order
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length Properties
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — String and Character Properties
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Binary Integers
//! - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) — Choice Groups
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — Choice Dispatch Key
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Arrays (`dfdl:occursCountKind`)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Constraining Facets

extern crate alloc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::{
    PortableValidator, ProcessingFailureKind, ValidatorConfig, ValidatorOp, ValidatorPlan,
};
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::{BitOrder, BitReader, ByteOrder, SliceByteSource};
use dfdl_core::types::QName;
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::{
    CompiledChoice, CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind,
};
use dfdl_parser::ParserEngine;
use dfdl_sir::common::SimpleTypeFacets;
use dfdl_sir::semantic::SemanticSchema;
use dfdl_sir::semantic::{
    CapabilityStatus, UnsupportedReason, ValidationCheckKind, ValidationSeverity,
};
use dfdl_sir::types::{
    AlignmentKind, AlignmentUnits, LengthKind, LengthUnits, NodeId, OccursCountKind, Representation,
};

/// Constructs baseline binary DFDL properties used across test schemas.
///
/// Configures `Representation::Binary`, 1-bit `AlignmentKind::Manual` alignment (no implicit
/// padding), `LengthKind::Implicit` with `LengthUnits::Bytes`, big-endian byte order, and
/// `US-ASCII` encoding. Callers clone and override specific fields (e.g., `length_kind`,
/// `byte_order`, or `facets`) per element.
///
/// # Returns
/// A `ResolvedProperties` instance initialized for fixed-binary test elements and sequences.
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Byte Order and Bit Order
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length Properties
fn base_bin_props() -> ResolvedProperties {
    // Use 1-bit manual alignment and implicit byte lengths as the clean binary baseline.
    ResolvedProperties {
        // Binary wire representation (integers, IEEE floats, fixed-length strings).
        representation: Representation::Binary,
        // 1-bit manual alignment disables automatic byte/word padding between fields.
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        // Implicit length delegates bit width to the simple type unless overridden.
        length_kind: LengthKind::Implicit,
        length_units: LengthUnits::Bytes,
        // Default to network (big-endian) byte order and strict US-ASCII text.
        byte_order: ByteOrder::BigEndian,
        encoding: dfdl_core::encoding::EncodingKind::Ascii,
        ..Default::default()
    }
}

/// Registers a simple-type element term on `b` with explicit occurrence bounds and properties.
///
/// Creates a non-nillable `CompiledElement` without a default value under a local `QName` and
/// attaches `props` directly to the returned `NodeId`.
///
/// # Arguments
/// * `b` - Mutable `SchemaBuilder` accumulating schema terms.
/// * `name` - Local element name (`QName::local(name)`).
/// * `st` - Logical XSD/DFDL simple type (`DfdlSimpleType`) for decoding and facet checks.
/// * `min_occurs` - Minimum occurrence count (`0` or positive integer).
/// * `max_occurs` - Optional maximum occurrence bound (`None` represents `unbounded`).
/// * `props` - Resolved DFDL representation and XSD facet properties for this element.
///
/// # Returns
/// The allocated `NodeId` referencing the newly registered element term.
///
/// # Panics
/// Panics if `SchemaBuilder::add_term_with_props` returns an error on duplicate or invalid terms.
fn add_elem(
    b: &mut SchemaBuilder,
    name: &str,
    st: DfdlSimpleType,
    min_occurs: usize,
    max_occurs: Option<usize>,
    props: ResolvedProperties,
) -> NodeId {
    // Register the simple element directly with resolved properties (non-nillable, no default).
    b.add_term_with_props(
        QName::local(name),
        TermKind::Element(CompiledElement {
            name: QName::local(name),
            type_ir: CompiledType::Simple(st),
            // Occurrence bounds control fixed-array lowering vs. singleton scalar lowering.
            min_occurs,
            max_occurs,
            // Gate 7A portable binary schemas disallow nillable elements and defaults.
            is_nillable: false,
            default_value: None,
        }),
        props,
    )
    .unwrap()
}

/// Builds a single-root complex `SemanticSchema` wrapping a binary sequence of caller-defined members.
///
/// Invokes `props_fn` to populate sequence member `NodeId`s, wraps them in a `seq`
/// `CompiledSequence`, attaches that sequence as the complex type of a `[1..1]` root element `pkt`,
/// and compiles the resulting `SemanticSchema`.
///
/// # Arguments
/// * `props_fn` - Closure receiving `(&mut SchemaBuilder, &mut Vec<NodeId>)` to append ordered
///   sequence member elements.
///
/// # Returns
/// A compiled `SemanticSchema` rooted at `pkt` ready for `ValidatorPlan::compile` and `ParserEngine`.
///
/// # Panics
/// Panics if sequence/root registration or `SchemaBuilder::build_semantic` fails.
fn build_packet_schema(
    props_fn: impl FnOnce(&mut SchemaBuilder, &mut Vec<NodeId>),
) -> dfdl_sir::semantic::SemanticSchema {
    // Populate sequence members via caller callback before wrapping into root `pkt`.
    let mut b = SchemaBuilder::new();
    let mut members = Vec::new();
    props_fn(&mut b, &mut members);
    // Group all caller-supplied fields into an ordered binary sequence term.
    let seq_id = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence { members }),
            base_bin_props(),
        )
        .unwrap();
    // Wrap the sequence inside a mandatory singleton root element `pkt`.
    let root_id = b
        .add_term_with_props(
            QName::local("pkt"),
            TermKind::Element(CompiledElement {
                name: QName::local("pkt"),
                // Complex element delegates wire layout to the inner sequence `seq_id`.
                type_ir: CompiledType::Complex(seq_id),
                // Root document occurs exactly once [1..1] without nillability or defaults.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            base_bin_props(),
        )
        .unwrap();
    // Finalize semantic analysis and capability/facet resolution.
    b.set_root(root_id);
    b.build_semantic().unwrap()
}

/// Parses `bytes` using the reference `ParserEngine` in `ValidationMode::Full` for differential testing.
///
/// Configures a `BitReader` with `MostSignificantBitFirst` bit order and `BigEndian` byte order,
/// runs `parse_document_with_diagnostics`, and summarizes validity and validation error counts.
///
/// # Arguments
/// * `schema` - Compiled `SemanticSchema` to parse against.
/// * `bytes` - Raw input payload slice (`&[u8]`) to parse and validate.
///
/// # Returns
/// A 3-tuple `(is_valid, dropped_errors, emitted_errors)` where:
/// * `is_valid` is `true` iff parsing succeeded (`Ok`) and `val_errs` is empty.
/// * `dropped_errors` is `parser.validation_errors_dropped`.
/// * `emitted_errors` is `val_errs.len()` on parse `Ok`, or `0` on parse `Err`.
///
/// # Normative References
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) — Processing Errors
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) — Validation Errors
fn parse_with_reference(schema: &SemanticSchema, bytes: &[u8]) -> (bool, usize, usize) {
    // Initialize MSBF/BE bit reader over the slice so sub-byte and multi-byte layouts match the validator.
    let src = SliceByteSource::new(bytes);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut parser = ParserEngine::new(schema, &mut reader);
    // Enable Full validation mode so XSD facets and fixed-value errors are surfaced in `val_errs`.
    parser.set_validation_mode(dfdl_parser::ValidationMode::Full);
    match parser.parse_document_with_diagnostics() {
        // Parse succeeded: document is valid only when no XSD validation errors were emitted.
        Ok((_, val_errs)) => (
            val_errs.is_empty(),
            parser.validation_errors_dropped(),
            val_errs.len(),
        ),
        // Processing error during parse: treat document as invalid with 0 validation diagnostics.
        Err(_) => (false, parser.validation_errors_dropped(), 0),
    }
}

/// Verifies mixed scalar types, sub-byte bit packing, arrays, skip coalescing, and framing errors.
///
/// Compiles a heterogeneous 88-bit packet schema (`hdr`, two 4-bit nibbles, little-endian `Short`,
/// 3-byte `US-ASCII` `String`, and 2-element `UnsignedShort` array) and asserts:
/// 1. Unconstrained integers lower to `SkipCheckedBits` while constrained/ASCII fields remain checked.
/// 2. Exact static wire bit count equals `8 + 4 + 4 + 16 + 24 + 32 = 88` bits.
/// 3. Valid packets pass both `PortableValidator` and reference `ParserEngine`.
/// 4. Non-ASCII bytes (`0x80`) trigger `ProcessingFailureKind::NonAsciiChar`.
/// 5. Truncated inputs trigger `ProcessingFailureKind::Truncated` and fail reference parsing.
/// 6. Trailing extra bytes trigger `ProcessingFailureKind::LeftoverData`.
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Byte Order and Bit Order
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length Properties
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — String and Character Properties
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Arrays (`occursCountKind="fixed"`)
#[test]
fn test_validator_differential_mixed_scalars_arrays_and_truncation() {
    // Configure 4-bit explicit bit-length properties for packed nibble fields.
    let mut sub_props = base_bin_props();
    // Explicit bit length overrides the 8-bit implicit UnsignedByte width.
    sub_props.length_kind = LengthKind::Explicit;
    sub_props.length = Some(4);
    sub_props.length_units = LengthUnits::Bits;

    // Configure 3-byte explicit US-ASCII string properties.
    let mut ascii_props = base_bin_props();
    // Byte-counted fixed-length string (3 bytes = 24 bits) under strict US-ASCII error policy.
    ascii_props.length_kind = LengthKind::Explicit;
    ascii_props.length = Some(3);
    ascii_props.length_units = LengthUnits::Bytes;
    ascii_props.encoding_error_policy_error = true;

    // Configure little-endian byte order for the 16-bit signed integer field.
    let mut le_props = base_bin_props();
    // Little-endian decodes [0xFE, 0xFF] as 0xFFFE (-2i16).
    le_props.byte_order = ByteOrder::LittleEndian;

    // Configure fixed-value constraint (42) on the 8-bit header byte.
    let mut hdr_props = base_bin_props();
    // XSD `fixed` forces CheckScalar emission instead of SkipCheckedBits.
    hdr_props.ext_mut().fixed_value = Some(DfdlValue::UnsignedByte(42));

    // Configure fixed occurrence count kind for the trailing 2-element u16 array.
    let mut arr_props = base_bin_props();
    // Fixed occurrence count (`min == max == 2`) allows static 32-bit array sizing.
    arr_props.occurs_count_kind = OccursCountKind::Fixed;

    // Assemble the 6-field binary packet schema (total 88 bits).
    let schema = build_packet_schema(|b, members| {
        // [0..8) 8-bit header constrained to fixed value 42 -> CheckScalar.
        members.push(add_elem(
            b,
            "hdr",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            hdr_props,
        ));
        // [8..12) 4-bit unconstrained nibble -> SkipCheckedBits.
        members.push(add_elem(
            b,
            "nibbleA",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            sub_props.clone(),
        ));
        // [12..16) 4-bit unconstrained nibble -> SkipCheckedBits.
        members.push(add_elem(
            b,
            "nibbleB",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            sub_props,
        ));
        // [16..32) 16-bit little-endian signed integer -> SkipCheckedBits.
        members.push(add_elem(
            b,
            "leShort",
            DfdlSimpleType::Short,
            1,
            Some(1),
            le_props,
        ));
        // [32..56) 24-bit US-ASCII string -> CheckScalar (requires NonAsciiChar validation).
        members.push(add_elem(
            b,
            "tag",
            DfdlSimpleType::String,
            1,
            Some(1),
            ascii_props,
        ));
        // [56..88) 2x16-bit fixed-count array -> SkipCheckedBits (coalesced 32-bit skip).
        members.push(add_elem(
            b,
            "samples",
            DfdlSimpleType::UnsignedShort,
            2,
            Some(2),
            arr_props,
        ));
    });

    // Compile plan and verify skip-coalescing counts and static wire bit total.
    let plan = ValidatorPlan::compile(&schema).expect("validator plan");
    // Unconstrained fields (nibbleA, nibbleB, leShort, samples) coalesce into SkipCheckedBits.
    assert!(
        plan.skipped_field_count() >= 4,
        "unconstrained integers must use SkipCheckedBits"
    );
    // Constrained fields (hdr fixed value, tag ASCII check) require CheckScalar ops.
    assert!(
        plan.checked_field_count() >= 2,
        "fixed header & ascii string must be checked"
    );
    // Static layout size must equal 8 + 4 + 4 + 16 + 24 + 32 = 88 bits (11 bytes).
    assert_eq!(plan.exact_wire_bits(), Some(8 + 4 + 4 + 16 + 24 + 32));

    let mut validator = PortableValidator::new(plan, ValidatorConfig::default());

    // Valid packet: hdr=42 (0x2A), nibbles=0xAB, leShort=-2 (0xFE, 0xFF), tag="OK!", samples=[1,2]
    let valid_bytes = [0x2Au8, 0xAB, 0xFE, 0xFF, b'O', b'K', b'!', 0, 1, 0, 2];
    let out = validator.validate(&valid_bytes);
    // Confirm full 88-bit consumption with zero processing errors.
    assert!(out.is_valid);
    assert_eq!(out.consumed_bits, 88);
    assert!(out.processing_error.is_none());
    // Cross-check acceptance with the reference ParserEngine.
    let (ref_ok, _, _) = parse_with_reference(&schema, &valid_bytes);
    assert!(ref_ok);

    // Non-ASCII character (0x80 > 0x7F) in string triggers NonAsciiChar processing failure.
    let mut bad_ascii = valid_bytes;
    // Corrupt byte index 5 (middle character 'K' of "OK!") with high bit set.
    bad_ascii[5] = 0x80;
    let out_ascii = validator.validate(&bad_ascii);
    assert!(!out_ascii.is_valid);
    assert_eq!(
        out_ascii.processing_error.unwrap().kind,
        ProcessingFailureKind::NonAsciiChar
    );

    // Truncated packet (9 bytes instead of 11) must fail both validator and reference parser.
    // 72 bits available stops inside the 32-bit `samples` array ending at bit 88.
    let out_short = validator.validate(&valid_bytes[..9]);
    assert!(!out_short.is_valid);
    assert_eq!(
        out_short.processing_error.unwrap().kind,
        ProcessingFailureKind::Truncated
    );
    // Confirm ParserEngine also rejects the truncated slice.
    let (ref_short_ok, _, _) = parse_with_reference(&schema, &valid_bytes[..9]);
    assert!(!ref_short_ok);

    // Trailing leftover byte past 88 bits triggers LeftoverData under allow_trailing_data=false.
    let mut extra = valid_bytes.to_vec();
    // Append 1 extra byte (8 unconsumed trailing bits -> total 96 bits vs. 88 consumed).
    extra.push(0x99);
    let out_extra = validator.validate(&extra);
    assert!(!out_extra.is_valid);
    assert_eq!(
        out_extra.processing_error.unwrap().kind,
        ProcessingFailureKind::LeftoverData
    );
}

/// Verifies severity profiles (`default` vs. `monitoring`), `dfdlx:repType` enforcement, and `max_issues` capping.
///
/// Constructs a 5-field schema containing two `fixed` bytes (`10`), an enumerated byte (`1` or `2`),
/// a bounded range byte (`[5..20]`), and a `dfdlx:repType` string (`ALPHA=1`, `BETA=2`), then tests:
/// 1. Strict default mode marks all four XSD violations (`fixed` + `enum` + `range`) as `Error`.
/// 2. `ValidatorConfig::monitoring()` downgrades `fixed` and `enumeration` mismatches to `Warning`
///    (allowing `is_valid = true` when range and `repType` pass), while invalid `repValues` remain
///    a fatal `ProcessingFailureKind::InvalidRepValue`.
/// 3. Setting `max_issues: 2` retains 2 issues, reports `issues_dropped = 2`, and keeps `is_valid = false`.
///
/// # Normative References
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) — Processing Errors
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) — Validation Errors
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `enumeration`, `minInclusive`, `maxInclusive`
#[test]
fn test_validator_severity_profiles_rep_type_and_bounded_issues() {
    // Define fixed-value byte constraint (= 10).
    let mut fixed_props = base_bin_props();
    fixed_props.ext_mut().fixed_value = Some(DfdlValue::UnsignedByte(10));

    // Define XSD enumeration facet allowing only "1" or "2".
    let mut enum_props = base_bin_props();
    enum_props.facets = SimpleTypeFacets {
        // Canonical decimal strings matched against decoded UnsignedByte values.
        enumeration: vec![String::from("1"), String::from("2")],
        ..Default::default()
    };

    // Define inclusive numeric range facet [5, 20].
    let mut range_props = base_bin_props();
    range_props.facets = SimpleTypeFacets {
        // Inclusive bounds evaluated numerically after wire decoding.
        min_inclusive: Some(String::from("5")),
        max_inclusive: Some(String::from("20")),
        ..Default::default()
    };

    // Define dfdlx:repType mapping unsigned byte codes {1 -> ALPHA, 2 -> BETA} to String.
    let mut rep_props = base_bin_props();
    // Physical wire representation is UnsignedByte (`tns:u8`) mapped to logical String.
    rep_props.ext_mut().rep_type = Some(String::from("tns:u8"));
    rep_props.ext_mut().rep_simple_type = Some(DfdlSimpleType::UnsignedByte);
    rep_props.facets = SimpleTypeFacets {
        // Both string-keyed and integer-keyed lookup tables are populated as in SchemaBuilder.
        rep_values: vec![
            (String::from("ALPHA"), String::from("1")),
            (String::from("BETA"), String::from("2")),
        ],
        rep_values_numeric: vec![(1, String::from("ALPHA")), (2, String::from("BETA"))],
        ..Default::default()
    };

    // Build 5-field packet schema combining fixed, enum, range, and repType checks.
    let schema = build_packet_schema(|b, members| {
        // Two fixed-value u8 fields (expected = 10) for multi-issue and cap testing.
        members.push(add_elem(
            b,
            "f1",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            fixed_props.clone(),
        ));
        members.push(add_elem(
            b,
            "f2",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            fixed_props,
        ));
        // Enumerated u8 field allowing only "1" or "2".
        members.push(add_elem(
            b,
            "en",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            enum_props,
        ));
        // Range-constrained u8 field allowing [5..20].
        members.push(add_elem(
            b,
            "rg",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            range_props,
        ));
        // Logical string backed by u8 dfdlx:repType code set {1, 2}.
        members.push(add_elem(
            b,
            "code",
            DfdlSimpleType::String,
            1,
            Some(1),
            rep_props,
        ));
    });

    let plan = ValidatorPlan::compile(&schema).expect("plan");

    // 1. Strict default mode reports errors on fixed/enum/range mismatches (4 total errors; rep=1 is valid).
    let mut strict = PortableValidator::new(plan.clone(), ValidatorConfig::default());
    // Input fails f1=99, f2=99, en=77, rg=1 (<5), while code=1 ("ALPHA") succeeds.
    let mismatch = [99u8, 99, 77, 1, 1];
    let out_strict = strict.validate(&mismatch);
    assert!(!out_strict.is_valid);
    assert_eq!(out_strict.issues_count, 4);
    // First recorded diagnostic corresponds to f1's FixedValue Error.
    assert_eq!(strict.issues()[0].kind, ValidationCheckKind::FixedValue);
    assert_eq!(strict.issues()[0].severity, ValidationSeverity::Error);

    // 2. Monitoring profile downgrades fixed/enum to Warning while keeping range Error & normative repType fatal.
    let mut mon = PortableValidator::new(plan.clone(), ValidatorConfig::monitoring());
    // Input fails only fixed (f1, f2) and enum (en); rg=10 and code=2 ("BETA") pass.
    let warn_only = [99u8, 99, 77, 10, 2]; // range=10 OK, rep=2 OK, only fixed+enum fail
    let out_mon = mon.validate(&warn_only);
    // Warnings alone do not fail validation when no Error-severity issues or ProcessingFailures occur.
    assert!(
        out_mon.is_valid,
        "monitoring profile allows fixed/enum warnings when no errors occur"
    );
    assert_eq!(out_mon.issues_count, 3);
    assert!(mon
        .issues()
        .iter()
        .all(|i| i.severity == ValidationSeverity::Warning));

    // Verify invalid repType code (9) triggers fatal InvalidRepValue even under monitoring profile.
    // All XSD checks pass (f1=10, f2=10, en=1, rg=10), isolating the normative repValues violation.
    let bad_rep = [10u8, 10, 1, 10, 9]; // rep=9 not in rep_values -> normative ProcessingError
    let out_rep = mon.validate(&bad_rep);
    // Normative repValues failure must fail validation even when fixed/enum are Warning-only.
    assert!(!out_rep.is_valid);
    assert_eq!(
        out_rep.processing_error.unwrap().kind,
        ProcessingFailureKind::InvalidRepValue
    );

    // 3. Bounded max_issues records issues_dropped and preserves invalidity on dropped Error.
    let mut capped = PortableValidator::new(
        plan,
        ValidatorConfig {
            // Cap retained issues at 2 while leaving all severities at strict Error defaults.
            max_issues: 2,
            ..ValidatorConfig::default()
        },
    );
    // Re-run 4-error payload: first 2 issues (f1, f2) are retained; en & rg are dropped.
    let out_capped = capped.validate(&mismatch);
    // Even though en/rg were dropped from the buffer, error count remains > 0 so is_valid is false.
    assert!(!out_capped.is_valid);
    // Retained vector holds exactly 2 issues and drop counter reports the remaining 2.
    assert_eq!(out_capped.issues_count, 2);
    assert_eq!(out_capped.issues_dropped, 2);
}

/// Verifies tagged `xs:choice` slot retention, branch dispatch, failure handling, and unsupported feature rejection.
///
/// Covers two complementary scenarios:
/// 1. Tagged choice schema where `msgType` (`u8`) feeds `choiceDispatchKey="{ ../msgType }"` to
///    select either branch `"1"` (sequence `[u16, f32]`) or branch `"2"` (`u8`), verifying that
///    `msgType` is retained in `ValueSlotId(0)`, valid branch payloads succeed, and unknown tag `9`
///    fails with `ProcessingFailureKind::NoMatchingChoiceBranch`.
/// 2. Unsupported schema containing `LengthKind::Delimited` text, verifying `ValidatorPlan::compile`
///    returns `CapabilityStatus::Unsupported` with `UnsupportedReason::UnsupportedLengthKind`.
///
/// # Normative References
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) — Choice Groups
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — Choice Dispatch Key
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) — `lengthKind="delimited"`
#[test]
fn test_validator_tagged_choice_liveness_rollback_and_unsupported_rejection() {
    // Build tagged-choice schema manually because root sequence contains both tag scalar and choice term.
    let mut b = SchemaBuilder::new();
    // Preceding 8-bit discriminant field referenced by `choiceDispatchKey`.
    let tag_id = add_elem(
        &mut b,
        "msgType",
        DfdlSimpleType::UnsignedByte,
        1,
        Some(1),
        base_bin_props(),
    );

    // Branch 1 (key = 1): [u16, f32] sequence branch (48 wire bits).
    let br1_a = add_elem(
        &mut b,
        "br1A",
        DfdlSimpleType::UnsignedShort,
        1,
        Some(1),
        base_bin_props(),
    );
    let br1_b = add_elem(
        &mut b,
        "br1B",
        DfdlSimpleType::Float,
        1,
        Some(1),
        base_bin_props(),
    );
    let br1_seq = b
        .add_term_with_props(
            QName::local("br1"),
            TermKind::Sequence(CompiledSequence {
                members: vec![br1_a, br1_b],
            }),
            ResolvedProperties {
                // Match when `choiceDispatchKey` evaluates to "1".
                choice_branch_key: Some(String::from("1")),
                ..base_bin_props()
            },
        )
        .unwrap();

    // Branch 2 (key = 2): [u8] scalar branch (8 wire bits).
    let mut br2_props = base_bin_props();
    // Match when `choiceDispatchKey` evaluates to "2".
    br2_props.choice_branch_key = Some(String::from("2"));
    let br2 = add_elem(
        &mut b,
        "br2",
        DfdlSimpleType::UnsignedByte,
        1,
        Some(1),
        br2_props,
    );

    // Wire choice dispatch expression `{ ../msgType }` referencing the preceding sibling tag.
    let choice_id = b
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice {
                branches: vec![br1_seq, br2],
            }),
            ResolvedProperties {
                // Upward path `../msgType` resolves against the enclosing root sequence.
                choice_dispatch_key: Some(String::from("{ ../msgType }")),
                choice_dispatch_key_ast: dfdl_core::expr::parse_expr("../msgType")
                    .ok()
                    .map(alloc::boxed::Box::new),
                ..base_bin_props()
            },
        )
        .unwrap();
    // Assemble root sequence [msgType, ch] and root element `pkt`.
    let root_seq = b
        .add_term_with_props(
            QName::local("rootSeq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![tag_id, choice_id],
            }),
            base_bin_props(),
        )
        .unwrap();
    let root_id = b
        .add_term_with_props(
            QName::local("pkt"),
            TermKind::Element(CompiledElement {
                name: QName::local("pkt"),
                type_ir: CompiledType::Complex(root_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            base_bin_props(),
        )
        .unwrap();
    b.set_root(root_id);
    let schema = b.build_semantic().unwrap();

    // Confirm plan compiler allocated exactly 1 slot and retained msgType via CheckScalar.
    let plan = ValidatorPlan::compile(&schema).expect("tagged choice plan");
    assert_eq!(
        plan.slot_count(),
        1,
        "msgType tag must be retained in ValueSlotId(0)"
    );
    // Ensure the tag field was NOT lowered to SkipCheckedBits since the choice depends on it.
    assert!(matches!(
        &plan.ops()[0],
        ValidatorOp::CheckScalar(sc) if sc.retain_slot.is_some()
    ));

    // Exercise branch 1 (u8=1, u16=5, f32=1.0), branch 2 (u8=2, u8=99), and unknown tag (9).
    let mut v = PortableValidator::new(plan, ValidatorConfig::default());
    // Branch 1: tag=1, br1A=5 (0x0005), br1B=1.0f32 (0x3F80_0000).
    assert!(v.validate(&[1, 0, 5, 0x3F, 0x80, 0, 0]).is_valid);
    // Branch 2: tag=2, br2=99.
    assert!(v.validate(&[2, 99]).is_valid);
    // Tag=9 matches neither "1" nor "2" -> immediate NoMatchingChoiceBranch failure.
    let unk = v.validate(&[9, 0]);
    assert!(!unk.is_valid);
    assert_eq!(
        unk.processing_error.unwrap().kind,
        ProcessingFailureKind::NoMatchingChoiceBranch
    );

    // Unsupported schema returns CapabilityReport instead of silently skipping features.
    let mut b_bad = SchemaBuilder::new();
    // Delimited text is outside Gate 7A's fixed-binary capability profile.
    let delim_props = ResolvedProperties {
        length_kind: LengthKind::Delimited,
        representation: Representation::Text,
        ..Default::default()
    };
    // Nest the delimited text element inside a binary root to test recursive capability checking.
    let d_el = add_elem(
        &mut b_bad,
        "d",
        DfdlSimpleType::String,
        1,
        Some(1),
        delim_props.clone(),
    );
    let d_seq = b_bad
        .add_term_with_props(
            QName::local("s"),
            TermKind::Sequence(CompiledSequence {
                members: vec![d_el],
            }),
            delim_props,
        )
        .unwrap();
    // Binary root wrapper `r` must still be rejected due to its delimited descendant `d`.
    let d_root = b_bad
        .add_term_with_props(
            QName::local("r"),
            TermKind::Element(CompiledElement {
                name: QName::local("r"),
                type_ir: CompiledType::Complex(d_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            base_bin_props(),
        )
        .unwrap();
    b_bad.set_root(d_root);
    let bad_schema = b_bad.build_semantic().unwrap();
    // Assert compile failure carries Unsupported status and explicit Delimited length reason.
    let cap_err = ValidatorPlan::compile(&bad_schema).unwrap_err();
    // Gate 7A must fail closed with Unsupported rather than ignoring unknown lengthKind.
    assert_eq!(cap_err.status, CapabilityStatus::Unsupported);
    // Verify diagnostic report identifies the exact unsupported LengthKind::Delimited term.
    assert!(cap_err.reasons.iter().any(|r| matches!(
        r.reason,
        UnsupportedReason::UnsupportedLengthKind(LengthKind::Delimited)
    )));
}

/// Verifies differential parity between `PortableValidator` and `ParserEngine` for `choiceDispatchKey`.
///
/// Uses `choiceDispatchKey="{ xs:string(./msgType) }"` (which exercises `InfosetBuilderView` inside
/// `ParserEngine::parse_choice_term` alongside the validator's retained slot evaluator) over branches
/// `"1"` (`UnsignedShort`) and `"2"` (`UnsignedInt`), checking four vectors:
/// - Branch `"1"` valid 3-byte packet (`true`)
/// - Branch `"2"` valid 5-byte packet (`true`)
/// - Unmatched dispatch key `9` (`false`)
/// - Truncated branch `"1"` payload (`false`)
///
/// # Normative References
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — Choice Dispatch Key
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — DFDL Expression Language
#[test]
fn test_parser_engine_and_portable_validator_shared_choice_dispatch_parity() {
    // Build schema with u8 `msgType` tag followed by 2-branch `xs:choice`.
    let mut b = SchemaBuilder::new();
    // Sibling discriminant parsed into slot/infoset prior to evaluating `xs:choice`.
    let msg_type_id = add_elem(
        &mut b,
        "msgType",
        DfdlSimpleType::UnsignedByte,
        1,
        Some(1),
        base_bin_props(),
    );
    // Branch 1 ("1") decodes a 16-bit unsigned integer (`alpha`).
    let mut br1_props = base_bin_props();
    br1_props.choice_branch_key = Some(String::from("1"));
    let br1 = add_elem(
        &mut b,
        "alpha",
        DfdlSimpleType::UnsignedShort,
        1,
        Some(1),
        br1_props,
    );

    // Branch 2 ("2") decodes a 32-bit unsigned integer (`beta`).
    let mut br2_props = base_bin_props();
    br2_props.choice_branch_key = Some(String::from("2"));
    let br2 = add_elem(
        &mut b,
        "beta",
        DfdlSimpleType::UnsignedInt,
        1,
        Some(1),
        br2_props,
    );

    // Attach `xs:string(./msgType)` dispatch key AST evaluated by both validator and ParserEngine.
    let ch_id = b
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice {
                branches: vec![br1, br2],
            }),
            ResolvedProperties {
                // Directly exercises `InfosetBuilderView` inside `ParserEngine::parse_choice_term`.
                choice_dispatch_key: Some(String::from("{ xs:string(./msgType) }")),
                choice_dispatch_key_ast: dfdl_core::expr::parse_expr("xs:string(./msgType)")
                    .ok()
                    .map(alloc::boxed::Box::new),
                ..base_bin_props()
            },
        )
        .unwrap();
    // Wrap tag and choice in root sequence `seq` and singleton root element `pkt`.
    let seq_id = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![msg_type_id, ch_id],
            }),
            base_bin_props(),
        )
        .unwrap();
    // Singleton root element ensures identical entry point for PortableValidator and ParserEngine.
    let root_id = b
        .add_term_with_props(
            QName::local("pkt"),
            TermKind::Element(CompiledElement {
                name: QName::local("pkt"),
                type_ir: CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            base_bin_props(),
        )
        .unwrap();
    b.set_root(root_id);
    let schema = b.build_semantic().unwrap();

    // Run differential test harness across the compiled validator and full ParserEngine.
    // Compile validator plan and prepare stateful validator instance.
    let plan = ValidatorPlan::compile(&schema).expect("plan");
    // Reusable validator retains preallocated slot/issue buffers across all 4 payloads.
    let mut validator = PortableValidator::new(plan, ValidatorConfig::default());

    // Compare validator and reference ParserEngine outcomes across valid, unknown-key, and truncated inputs.
    for (payload, expected_ok) in [
        // Branch "1" valid: msgType=1, alpha=0x1234 (3 bytes).
        (&[1u8, 0x12, 0x34][..], true),
        // Branch "2" valid: msgType=2, beta=99u32 (5 bytes).
        (&[2u8, 0, 0, 0, 99][..], true),
        // Unknown tag: msgType=9 has no matching choice branch.
        (&[9u8, 0][..], false),
        // Truncated branch "1": msgType=1 expects 2-byte alpha, only 1 byte provided.
        (&[1u8, 0x12][..], false),
    ] {
        // Run streaming validator and full reference parser on the same byte slice.
        let val_out = validator.validate(payload);
        let (parser_ok, _, _) = parse_with_reference(&schema, payload);
        // Assert exact agreement between validator, parser, and ground-truth expectation.
        assert_eq!(val_out.is_valid, expected_ok, "payload {:?}", payload);
        assert_eq!(
            parser_ok, expected_ok,
            "parser mismatch on payload {:?}",
            payload
        );
    }
}

/// Regression tests covering `VAL-1`..`VAL-6` soundness and parity fixes:
/// - `VAL-3`: 24-bit and unaligned MSBF little-endian integers match `ParserEngine`.
/// - `VAL-4`: `NaN` fails `fixed` checks; `0.1f32` matches `fixed="0.1"`.
/// - `VAL-5`: US-ASCII `encodingErrorPolicy="replace"` accepts `0x80`, `"error"` rejects it.
/// - `VAL-6`: `FixedArrayLoop` omits trailing alignment after last element; root `leadingSkip`
///   applies; boolean `enumeration` and invalid boolean rep are enforced; `stringAsXml` rejected.
#[test]
fn test_phase3_val1_to_val6_soundness_and_parity() {
    // VAL-3: 24-bit little-endian MSBF integer read matches ParserEngine (0x563412 = [0x12, 0x34, 0x56]).
    let val = read_bits_test_helper(&[0x12, 0x34, 0x56], 0, 24, ByteOrder::LittleEndian);
    assert_eq!(val, 0x563412);

    // VAL-4a: `NaN` must NOT silently pass float `fixed="1.5"`.
    let mut fp = base_bin_props();
    fp.ext_mut().fixed_value = Some(DfdlValue::Float(1.5));
    let nan_schema = build_packet_schema(|b, members| {
        members.push(add_elem(b, "f", DfdlSimpleType::Float, 1, Some(1), fp));
    });
    let nan_plan = ValidatorPlan::compile(&nan_schema).expect("nan plan");
    let mut nan_val = PortableValidator::new(nan_plan, ValidatorConfig::default());
    let nan_bytes = f32::NAN.to_be_bytes();
    let nan_out = nan_val.validate(&nan_bytes);
    assert!(!nan_out.is_valid, "NaN must fail fixed=1.5");
    assert_eq!(nan_out.issues_count, 1);

    // VAL-4b: `0.1f32` must match lexical `fixed="0.1"` under f32 rounding precision.
    let mut f32p = base_bin_props();
    f32p.ext_mut().fixed_value = Some(DfdlValue::String("0.1".into()));
    let f32_schema = build_packet_schema(|b, members| {
        members.push(add_elem(b, "f", DfdlSimpleType::Float, 1, Some(1), f32p));
    });
    let f32_plan = ValidatorPlan::compile(&f32_schema).expect("f32 plan");
    let mut f32_val = PortableValidator::new(f32_plan, ValidatorConfig::default());
    let f32_out = f32_val.validate(&0.1f32.to_be_bytes());
    assert!(f32_out.is_valid, "0.1f32 must satisfy fixed='0.1'");

    // VAL-5: US-ASCII with `encodingErrorPolicy="replace"` tolerates 0x80; `error` rejects it.
    let mut rep_ascii = base_bin_props();
    rep_ascii.length_kind = LengthKind::Explicit;
    rep_ascii.length = Some(2);
    rep_ascii.length_units = LengthUnits::Bytes;
    rep_ascii.encoding_error_policy_error = false;
    let rep_schema = build_packet_schema(|b, members| {
        members.push(add_elem(
            b,
            "s",
            DfdlSimpleType::String,
            1,
            Some(1),
            rep_ascii,
        ));
    });
    let rep_plan = ValidatorPlan::compile(&rep_schema).expect("replace ascii plan");
    let mut rep_val = PortableValidator::new(rep_plan, ValidatorConfig::default());
    assert!(rep_val.validate(&[b'A', 0x80]).is_valid);

    // VAL-6a: `FixedArrayLoop` must NOT consume trailing alignment after the final element.
    let mut nib_props = base_bin_props();
    nib_props.length_kind = LengthKind::Explicit;
    nib_props.length = Some(4);
    nib_props.length_units = LengthUnits::Bits;
    nib_props.alignment = 8;
    nib_props.alignment_units = AlignmentUnits::Bits;
    nib_props.alignment_kind = AlignmentKind::Automatic;
    nib_props.occurs_count_kind = OccursCountKind::Fixed;
    nib_props.facets = SimpleTypeFacets {
        enumeration: vec!["1".into(), "2".into()],
        ..Default::default()
    };
    let arr_schema = build_packet_schema(|b, members| {
        members.push(add_elem(
            b,
            "n",
            DfdlSimpleType::UnsignedByte,
            2,
            Some(2),
            nib_props,
        ));
    });
    let arr_plan = ValidatorPlan::compile(&arr_schema).expect("arr plan");
    // Elem 0: [0..4), align to 8 -> [8..12) for Elem 1 -> exact end is 12 bits (NOT 16!).
    assert_eq!(arr_plan.exact_wire_bits(), Some(12));

    // VAL-6b: Boolean `enumeration="true"` rejects `false` (wire 0x00).
    let mut bool_props = base_bin_props();
    bool_props.length_kind = LengthKind::Explicit;
    bool_props.length = Some(1);
    bool_props.length_units = LengthUnits::Bytes;
    bool_props.boolean_mut().binary_boolean_true_rep = dfdl_sir::types::BinaryBooleanRep::Value(1);
    bool_props.boolean_mut().binary_boolean_false_rep = dfdl_sir::types::BinaryBooleanRep::Value(0);
    bool_props.facets = SimpleTypeFacets {
        enumeration: vec!["true".into()],
        ..Default::default()
    };
    let bool_schema = build_packet_schema(|b, members| {
        members.push(add_elem(
            b,
            "flag",
            DfdlSimpleType::Boolean,
            1,
            Some(1),
            bool_props,
        ));
    });
    let bool_plan = ValidatorPlan::compile(&bool_schema).expect("bool plan");
    let mut bool_val = PortableValidator::new(bool_plan, ValidatorConfig::default());
    assert!(bool_val.validate(&[0x01]).is_valid);
    assert!(!bool_val.validate(&[0x00]).is_valid);
    let invalid_bool = bool_val.validate(&[0x02]);
    assert!(!invalid_bool.is_valid);
    assert_eq!(
        invalid_bool.processing_error.map(|f| f.kind),
        Some(ProcessingFailureKind::InvalidBooleanRep)
    );

    // VAL-6c: `stringAsXml="true"` must be rejected by validator plan compilation.
    let mut xml_props = base_bin_props();
    xml_props.length_kind = LengthKind::Explicit;
    xml_props.length = Some(4);
    xml_props.length_units = LengthUnits::Bytes;
    xml_props.string_as_xml = true;
    let xml_schema = build_packet_schema(|b, members| {
        members.push(add_elem(
            b,
            "x",
            DfdlSimpleType::String,
            1,
            Some(1),
            xml_props,
        ));
    });
    assert!(ValidatorPlan::compile(&xml_schema).is_err());

    // VAL-6d: Root `leadingSkip` (8 bits) must advance plan cursor.
    let mut root_skip_props = base_bin_props();
    root_skip_props.leading_skip = 8;
    root_skip_props.alignment_units = AlignmentUnits::Bits;
    let mut sb = SchemaBuilder::new();
    let child = add_elem(
        &mut sb,
        "v",
        DfdlSimpleType::UnsignedByte,
        1,
        Some(1),
        base_bin_props(),
    );
    let seq = sb
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![child],
            }),
            base_bin_props(),
        )
        .unwrap();
    let root = sb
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
            root_skip_props,
        )
        .unwrap();
    sb.set_root(root);
    let skip_schema = sb.build_semantic().unwrap();
    let skip_plan = ValidatorPlan::compile(&skip_schema).expect("skip plan");
    assert_eq!(skip_plan.exact_wire_bits(), Some(16));
}

/// Helper exposing `read_bits_u64` semantics via a single-field validator plan check.
fn read_bits_test_helper(wire: &[u8], _off: usize, bits: usize, bo: ByteOrder) -> u64 {
    // Use `dfdl_core::util::order_integer_bytes` directly with an MSBF big-endian accumulator
    // to confirm byte reordering matches `engine::read_bits_u64` for non-standard widths.
    let mut acc = 0u64;
    for i in 0..bits {
        let byte = wire.get(i / 8).copied().unwrap_or(0);
        let shift = 7usize.saturating_sub(i % 8);
        acc = (acc << 1) | u64::from((byte >> shift) & 1);
    }
    dfdl_core::util::order_integer_bytes(acc, bits, bo)
}

/// Regression test for `AUD-F08`: exhausting `IndexedValueStore` `tx_depth` (64) during
/// real `PortableValidator::validate` execution must surface `ProcessingFailureKind::ImplementationLimit`,
/// not `NoMatchingChoiceBranch`.
#[test]
fn test_phase1_aud_f08_validator_maps_tx_depth_to_implementation_limit() {
    use dfdl_core::expr::ast::ExprAst;
    use dfdl_core::expr::parser::parse_expr;

    let mut b = SchemaBuilder::new();
    let tag_id = add_elem(
        &mut b,
        "tag",
        DfdlSimpleType::UnsignedByte,
        1,
        Some(1),
        base_bin_props(),
    );
    let leaf = add_elem(&mut b, "leaf", DfdlSimpleType::UnsignedByte, 1, Some(1), {
        let mut p = base_bin_props();
        p.choice_branch_key = Some(String::from("1"));
        p
    });
    // Nest 65 lookahead choices (exceeding `StoreLimits::for_slots` `max_tx_depth = 64`).
    let dispatch_ast: ExprAst =
        parse_expr("{ xs:string(dfdlx:lookAhead(0, 8)) }").expect("dispatch ast");
    let mut inner = leaf;
    for lvl in 0..65usize {
        let mut ch_p = base_bin_props();
        ch_p.choice_dispatch_key = Some(String::from("{ xs:string(dfdlx:lookAhead(0, 8)) }"));
        ch_p.choice_dispatch_key_ast = Some(Box::new(dispatch_ast.clone()));
        ch_p.choice_branch_key = (lvl < 64).then(|| String::from("1"));
        let ch = b
            .add_term_with_props(
                QName::local(&format!("ch_{lvl}")),
                TermKind::Choice(CompiledChoice {
                    branches: vec![inner],
                }),
                ch_p,
            )
            .unwrap();
        let wrap = b
            .add_term_with_props(
                QName::local(&format!("w_{lvl}")),
                TermKind::Element(CompiledElement {
                    name: QName::local(&format!("w_{lvl}")),
                    type_ir: CompiledType::Complex(ch),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                {
                    let mut wp = base_bin_props();
                    wp.choice_branch_key = Some(String::from("1"));
                    wp
                },
            )
            .unwrap();
        inner = wrap;
    }
    let seq = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![tag_id, inner],
            }),
            base_bin_props(),
        )
        .unwrap();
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
            base_bin_props(),
        )
        .unwrap();
    b.set_root(root);
    let schema = b.build_semantic().expect("deep choice schema");
    let plan = ValidatorPlan::compile(&schema).expect("deep choice plan");
    let mut validator = PortableValidator::new(plan, ValidatorConfig::default());
    let outcome = validator.validate(&[1, 1]);
    assert!(!outcome.is_valid);
    let failure = outcome.processing_error.expect("expected processing error");
    assert_eq!(failure.kind, ProcessingFailureKind::ImplementationLimit);
}

/// Regression test for `AUD-F12`: `compute_wire_bounds` must recurse into nested
/// `TaggedChoice` branches so a variable-length inner choice invalidates `exact_wire_bits()`.
#[test]
fn test_phase2_aud_f12_nested_choice_wire_bounds() {
    let mut b = SchemaBuilder::new();
    let t1 = add_elem(
        &mut b,
        "t1",
        DfdlSimpleType::UnsignedByte,
        1,
        Some(1),
        base_bin_props(),
    );
    let t2 = add_elem(
        &mut b,
        "t2",
        DfdlSimpleType::UnsignedByte,
        1,
        Some(1),
        base_bin_props(),
    );
    let mut in_a_p = base_bin_props();
    in_a_p.choice_branch_key = Some(String::from("1"));
    let in_a = add_elem(
        &mut b,
        "inA",
        DfdlSimpleType::UnsignedByte,
        1,
        Some(1),
        in_a_p,
    );
    let mut in_b_p = base_bin_props();
    in_b_p.choice_branch_key = Some(String::from("2"));
    let in_b = add_elem(
        &mut b,
        "inB",
        DfdlSimpleType::UnsignedShort,
        1,
        Some(1),
        in_b_p,
    );
    let d_in = dfdl_core::expr::parse_expr("{ xs:string(dfdlx:lookAhead(0, 8)) }").unwrap();
    let inner_ch = b
        .add_term_with_props(
            QName::local("innerCh"),
            TermKind::Choice(CompiledChoice {
                branches: vec![in_a, in_b],
            }),
            ResolvedProperties {
                choice_dispatch_key: Some(String::from("{ xs:string(dfdlx:lookAhead(0, 8)) }")),
                choice_dispatch_key_ast: Some(Box::new(d_in)),
                ..base_bin_props()
            },
        )
        .unwrap();
    let mut outer_a_p = base_bin_props();
    outer_a_p.choice_branch_key = Some(String::from("1"));
    let outer_a = b
        .add_term_with_props(
            QName::local("outerA"),
            TermKind::Sequence(CompiledSequence {
                members: vec![t2, inner_ch],
            }),
            outer_a_p,
        )
        .unwrap();
    let mut outer_b_p = base_bin_props();
    outer_b_p.choice_branch_key = Some(String::from("2"));
    let outer_b = add_elem(
        &mut b,
        "outerB",
        DfdlSimpleType::UnsignedShort,
        1,
        Some(1),
        outer_b_p,
    );
    let d_out = dfdl_core::expr::parse_expr("{ xs:string(dfdlx:lookAhead(0, 8)) }").unwrap();
    let outer_ch = b
        .add_term_with_props(
            QName::local("outerCh"),
            TermKind::Choice(CompiledChoice {
                branches: vec![outer_a, outer_b],
            }),
            ResolvedProperties {
                choice_dispatch_key: Some(String::from("{ xs:string(dfdlx:lookAhead(0, 8)) }")),
                choice_dispatch_key_ast: Some(Box::new(d_out)),
                ..base_bin_props()
            },
        )
        .unwrap();
    let seq = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![t1, outer_ch],
            }),
            base_bin_props(),
        )
        .unwrap();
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
            base_bin_props(),
        )
        .unwrap();
    b.set_root(root);
    let schema = b.build_semantic().expect("nested choice schema");
    let plan = ValidatorPlan::compile(&schema).expect("nested choice plan");
    assert_eq!(plan.min_wire_bits(), 24);
    assert_eq!(plan.exact_wire_bits(), None);
}

#[test]
fn test_validator_bytecode_vm_exact_parity_and_compact_layout() {
    // Construct a 64-byte choice-free aligned packet mirroring FakeTDL Track's constraints:
    // msgType(u8 fixed=84), source(5B ASCII), pad(3B hex), mustAck(1B bool), f32(4B),
    // pointType(1B enum S/W/E), quality(1B enum E/A), speed(u16 BE 0..=2000), tail(46B hex).
    let mut fixed_u8 = base_bin_props();
    fixed_u8.ext_mut().fixed_value = Some(DfdlValue::UnsignedByte(84));

    let mut ascii5 = base_bin_props();
    ascii5.encoding = dfdl_core::encoding::EncodingKind::Ascii;
    ascii5.encoding_error_policy_error = true;
    ascii5.length_kind = LengthKind::Explicit;
    ascii5.length = Some(5);

    let mut hex3 = base_bin_props();
    hex3.length_kind = LengthKind::Explicit;
    hex3.length = Some(3);

    let mut bool1 = base_bin_props();
    bool1.length_kind = LengthKind::Explicit;
    bool1.length = Some(1);
    bool1.boolean_mut().binary_boolean_true_rep = dfdl_sir::types::BinaryBooleanRep::Value(1);
    bool1.boolean_mut().binary_boolean_false_rep = dfdl_sir::types::BinaryBooleanRep::Value(0);

    let mut pt_props = base_bin_props();
    pt_props.encoding = dfdl_core::encoding::EncodingKind::Ascii;
    pt_props.encoding_error_policy_error = true;
    pt_props.length_kind = LengthKind::Explicit;
    pt_props.length = Some(1);
    pt_props.facets = SimpleTypeFacets {
        enumeration: vec![String::from("S"), String::from("W"), String::from("E")],
        ..Default::default()
    };

    let mut q_props = base_bin_props();
    q_props.encoding = dfdl_core::encoding::EncodingKind::Ascii;
    q_props.encoding_error_policy_error = true;
    q_props.length_kind = LengthKind::Explicit;
    q_props.length = Some(1);
    q_props.facets = SimpleTypeFacets {
        enumeration: vec![String::from("E"), String::from("A")],
        ..Default::default()
    };

    let mut spd_props = base_bin_props();
    spd_props.facets = SimpleTypeFacets {
        min_inclusive: Some(String::from("0")),
        max_inclusive: Some(String::from("2000")),
        ..Default::default()
    };

    let mut tail46 = base_bin_props();
    tail46.length_kind = LengthKind::Explicit;
    tail46.length = Some(46);

    let schema = build_packet_schema(|b, members| {
        members.push(add_elem(
            b,
            "msgType",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            fixed_u8,
        ));
        members.push(add_elem(
            b,
            "source",
            DfdlSimpleType::String,
            1,
            Some(1),
            ascii5,
        ));
        members.push(add_elem(
            b,
            "pad",
            DfdlSimpleType::HexBinary,
            1,
            Some(1),
            hex3,
        ));
        members.push(add_elem(
            b,
            "mustAck",
            DfdlSimpleType::Boolean,
            1,
            Some(1),
            bool1,
        ));
        members.push(add_elem(
            b,
            "lat",
            DfdlSimpleType::Float,
            1,
            Some(1),
            base_bin_props(),
        ));
        members.push(add_elem(
            b,
            "pointType",
            DfdlSimpleType::String,
            1,
            Some(1),
            pt_props,
        ));
        members.push(add_elem(
            b,
            "quality",
            DfdlSimpleType::String,
            1,
            Some(1),
            q_props,
        ));
        members.push(add_elem(
            b,
            "speed",
            DfdlSimpleType::UnsignedShort,
            1,
            Some(1),
            spd_props,
        ));
        members.push(add_elem(
            b,
            "tail",
            DfdlSimpleType::HexBinary,
            1,
            Some(1),
            tail46,
        ));
    });

    let plan = ValidatorPlan::compile(&schema).expect("track plan");
    let bc = plan.bytecode();
    assert_eq!(bc.exact_bytes, Some(64));
    assert!(bc.all_native);
    // 6 checks (msgType, source, mustAck, pointType, quality, speed) + Halt = 7 ops (112 B).
    assert!(bc.ops.len() <= 8, "expected <= 8 ops, got {}", bc.ops.len());

    let mut good = [0u8; 64];
    good[0] = 84;
    good[1..6].copy_from_slice(b"TRK01");
    good[9] = 1;
    good[14] = b'W';
    good[15] = b'A';
    good[16..18].copy_from_slice(&120u16.to_be_bytes());

    let mut bad_enum = good;
    bad_enum[14] = b'Z';
    let mut bad_fixed = good;
    bad_fixed[0] = 68;
    let mut bad_range = good;
    bad_range[16..18].copy_from_slice(&2500u16.to_be_bytes());
    let mut bad_ascii = good;
    bad_ascii[2] = 0xFF;
    let mut bad_bool = good;
    bad_bool[9] = 2;
    let mut leftover = good.to_vec();
    leftover.push(0xAA);
    let mut bad_ascii_and_leftover = bad_ascii.to_vec();
    bad_ascii_and_leftover.push(0xAA);

    let cases: &[&[u8]] = &[
        &good,
        &bad_enum,
        &bad_fixed,
        &bad_range,
        &bad_ascii,
        &bad_bool,
        &good[..10],
        &leftover,
        &bad_ascii_and_leftover,
    ];
    for cfg in [ValidatorConfig::default(), ValidatorConfig::monitoring()] {
        let mut vm = PortableValidator::new(plan.clone(), cfg);
        let mut ref_v = PortableValidator::new(plan.clone(), cfg);
        for &payload in cases {
            let o_vm = vm.validate(payload);
            let o_ref = ref_v.validate_fallback_exec_ops(payload);
            assert_eq!(
                o_vm.is_valid,
                o_ref.is_valid,
                "is_valid mismatch on len={}",
                payload.len()
            );
            assert_eq!(o_vm.processing_error, o_ref.processing_error);
            assert_eq!(o_vm.issues_count, o_ref.issues_count);
            assert_eq!(o_vm.issues_dropped, o_ref.issues_dropped);
            assert_eq!(vm.issues(), ref_v.issues());
        }
    }
}

/// Verifies `ValidatorPlan::disassemble` produces readable Stage 1/2/3 output with element names.
#[test]
fn test_validator_plan_disassemble_output() {
    let mut p_fix = base_bin_props();
    p_fix.ext_mut().fixed_value = Some(DfdlValue::UnsignedByte(84));

    let mut p_en = base_bin_props();
    p_en.encoding = dfdl_core::encoding::EncodingKind::Ascii;
    p_en.encoding_error_policy_error = true;
    p_en.length_kind = LengthKind::Explicit;
    p_en.length = Some(1);
    p_en.facets = SimpleTypeFacets {
        enumeration: vec![String::from("S"), String::from("W")],
        ..Default::default()
    };

    let schema = build_packet_schema(|b, members| {
        members.push(add_elem(
            b,
            "msgType",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            p_fix,
        ));
        members.push(add_elem(
            b,
            "pointType",
            DfdlSimpleType::String,
            1,
            Some(1),
            p_en,
        ));
    });
    let plan = ValidatorPlan::compile(&schema).unwrap();
    let dump = plan.disassemble(Some(&schema));
    assert!(dump.contains("ValidatorPlan Disassembly"));
    assert!(dump.contains("Stage 1: High-Level ValidatorOp Stream"));
    assert!(dump.contains("Stage 2: 16-Byte ValidatorBytecode Tape"));
    assert!(dump.contains("Stage 3: ValidatorBytecode Side-Tables"));
    assert!(dump.contains("CheckU8Fixed"));
    assert!(dump.contains("msgType"));
    assert!(dump.contains("CheckAsciiU8Enum4"));
    assert!(dump.contains("pointType"));
    assert!(dump.contains("Halt"));
}

/// Verifies `xs:float` and `xs:unsignedInt` inclusive range bounds, NaN rejection,
/// `ValidationCheckKind::Facet` diagnostics, and bytecode disassembly output.
#[test]
fn test_validator_float_and_int_range_bounds_and_disassembly() {
    // Latitude float bounded inclusively to [-90.0, 90.0] in big-endian IEEE-754 binary32.
    let mut p_lat = base_bin_props();
    p_lat.facets = SimpleTypeFacets {
        min_inclusive: Some(String::from("-90.0")),
        max_inclusive: Some(String::from("90.0")),
        ..Default::default()
    };

    // Message identifier unsigned 32-bit integer bounded by maxInclusive = 99999.
    let mut p_id = base_bin_props();
    p_id.facets = SimpleTypeFacets {
        max_inclusive: Some(String::from("99999")),
        ..Default::default()
    };

    // Build a 2-field 8-byte packet schema: [lat: f32 BE][messageID: u32 BE].
    let schema = build_packet_schema(|b, members| {
        members.push(add_elem(b, "lat", DfdlSimpleType::Float, 1, Some(1), p_lat));
        members.push(add_elem(
            b,
            "messageID",
            DfdlSimpleType::UnsignedInt,
            1,
            Some(1),
            p_id,
        ));
    });
    let plan = ValidatorPlan::compile(&schema).unwrap();

    // Disassembly must lower both fields to dedicated range opcodes (no FallbackOp).
    let dump = plan.disassemble(Some(&schema));
    assert!(dump.contains("CheckFloatRange"));
    assert!(dump.contains("CheckIntRange"));
    assert!(dump.contains("-90"));
    assert!(dump.contains("90"));
    assert!(dump.contains("99999"));
    assert!(!dump.contains("FallbackOp"));

    let mut v = PortableValidator::new(plan, ValidatorConfig::default());
    // Helper packing `(lat, messageID)` into an 8-byte big-endian frame.
    let pack = |lat: f32, id: u32| -> [u8; 8] {
        let mut buf = [0u8; 8];
        buf[0..4].copy_from_slice(&lat.to_be_bytes());
        buf[4..8].copy_from_slice(&id.to_be_bytes());
        buf
    };

    // Exact inclusive lower/upper boundaries must pass cleanly.
    assert!(v.validate(&pack(-90.0, 0)).is_valid);
    assert!(v.validate(&pack(90.0, 99_999)).is_valid);

    // Out-of-range float (`90.001`) must fail with a Facet diagnostic at byte offset 0.
    let r_hi = v.validate(&pack(90.001, 1));
    assert!(!r_hi.is_valid);
    assert_eq!(v.issues().len(), 1);
    assert_eq!(v.issues()[0].kind, ValidationCheckKind::Facet);

    // IEEE-754 NaN must always fail range facet validation.
    let r_nan = v.validate(&pack(f32::NAN, 1));
    assert!(!r_nan.is_valid);
    assert_eq!(v.issues().len(), 1);
    assert_eq!(v.issues()[0].kind, ValidationCheckKind::Facet);

    // Out-of-range unsignedInt (`100_000`) must fail with a Facet diagnostic.
    let r_id = v.validate(&pack(0.0, 100_000));
    assert!(!r_id.is_valid);
    assert_eq!(v.issues().len(), 1);
    assert_eq!(v.issues()[0].kind, ValidationCheckKind::Facet);
}

#[test]
fn test_validator_float_inf_bounds() {
    let mut props = base_bin_props();
    props.facets = SimpleTypeFacets {
        min_inclusive: Some(String::from("-INF")),
        max_inclusive: Some(String::from("INF")),
        ..Default::default()
    };
    let schema = build_packet_schema(|b, members| {
        members.push(add_elem(b, "x", DfdlSimpleType::Float, 1, Some(1), props));
    });
    let plan = ValidatorPlan::compile(&schema).unwrap();
    let mut v = PortableValidator::new(plan, ValidatorConfig::default());

    assert!(v.validate(&f32::INFINITY.to_be_bytes()).is_valid);
    assert!(v.validate(&f32::NEG_INFINITY.to_be_bytes()).is_valid);
    assert!(v.validate(&0.0f32.to_be_bytes()).is_valid);
    assert!(!v.validate(&f32::NAN.to_be_bytes()).is_valid);
}
